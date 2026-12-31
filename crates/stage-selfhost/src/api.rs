use crate::{admission::*, mcp};
use axum::{
    extract::{DefaultBodyLimit, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

struct App {
    db: Mutex<Connection>,
    id: String,
    password: [u8; 32],
}
pub fn router(db: Connection, password: String) -> rusqlite::Result<Router> {
    let id = db.query_row("SELECT id FROM venues", [], |r| r.get(0))?;
    db.execute_batch(
        "CREATE TEMP TABLE admins(digest BLOB PRIMARY KEY,expires INTEGER NOT NULL);
        UPDATE event_members SET session=NULL,seen=NULL WHERE session IS NOT NULL",
    )?;
    let state = Arc::new(App {
        db: Mutex::new(db),
        id,
        password: hash(&password),
    });
    Ok(Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/venue/{invite}", get(waiting_room))
        .route("/admin", post(admin))
        .route("/api", post(human))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .route("/mcp", post(ai))
        .with_state(state))
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        use Error::*;
        let code = match self {
            Invalid => StatusCode::BAD_REQUEST,
            Unauthorized => StatusCode::UNAUTHORIZED,
            Forbidden => StatusCode::FORBIDDEN,
            Conflict | Closed | Stale => StatusCode::CONFLICT,
            Database => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (code, Json(json!({"error":format!("{self:?}")}))).into_response()
    }
}
fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|s| s.split(';'))
        .filter_map(|s| s.trim().split_once('='))
        .find(|(n, _)| *n == name)
        .map(|(_, v)| v.to_owned())
}
fn reply(data: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response()
}
fn with_cookie(data: Value, name: &str, value: &str, ttl: i64) -> Result<Response> {
    let mut response = reply(data);
    let s = format!("{name}={value}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age={ttl}");
    response
        .headers_mut()
        .insert(header::SET_COOKIE, s.parse().map_err(|_| Error::Invalid)?);
    Ok(response)
}

// Authentication, authorization and the operation see the same generation.
async fn run(
    app: Arc<App>,
    f: impl FnOnce(&Venue, &App) -> Result<Response> + Send + 'static,
) -> Result<Response> {
    tokio::task::spawn_blocking(move || {
        let mut db = app.db.lock().map_err(|_| Error::Database)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let v = Venue::load(&tx, &app.id)?;
        let res = f(&v, &app)?;
        tx.commit()?;
        Ok(res)
    })
    .await
    .map_err(|_| Error::Database)?
}

const ADMIN: &str = "__Host-stage-admin";
const HUMAN: &str = "__Host-stage";
async fn waiting_room(State(app): State<Arc<App>>, Path(invite): Path<String>) -> Result<Response> {
    run(app, move |v, _| {
        if v.invite()? != invite {
            return Err(Error::Forbidden);
        }
        Ok(reply(json!({"open":v.event.is_some(),
            "history_notice":"投稿履歴は後から承認された参加者も閲覧できます。"})))
    })
    .await
}
async fn admin(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(r): Json<Request>,
) -> Result<Response> {
    run(app, move |v, app| {
        if r.action == "login" {
            if hash(&r.password) != app.password {
                return Err(Error::Unauthorized);
            }
            let t = secret();
            v.db.execute("DELETE FROM admins WHERE expires<=?", [v.now])?;
            v.db.execute(
                "INSERT INTO admins VALUES (?,?)",
                rusqlite::params![hash(&t), v.now + 28800],
            )?;
            return with_cookie(
                json!({"invite":v.invite()?,"event_id":v.event}),
                ADMIN,
                &t,
                28800,
            );
        }
        let d = hash(&cookie(&h, ADMIN).ok_or(Error::Unauthorized)?);
        if !v.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM admins WHERE digest=? AND expires>?)",
            rusqlite::params![d, v.now],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::Unauthorized);
        }
        if r.action == "logout" {
            v.db.execute("DELETE FROM admins WHERE digest=?", [d])?;
            return with_cookie(json!({}), ADMIN, "", 0);
        }
        Ok(reply(v.owner(&r)?))
    })
    .await
}

async fn human(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(r): Json<Request>,
) -> Result<Response> {
    run(app, move |v, _| {
        let mut t = cookie(&h, HUMAN).unwrap_or_default();
        let identity = v.identify(&t, "human");
        if r.action == "apply" && r.invite != v.invite()? {
            return Err(Error::Forbidden);
        }
        let p = match identity {
            Err(Error::Unauthorized) if r.action == "apply" => {
                t = secret();
                v.create("human", &t)?
            }
            other => other?,
        };
        if r.action == "logout" {
            v.logout(&p, &r)?;
            return with_cookie(json!({}), HUMAN, "", 0);
        }
        let result = v.participant(&p, &r)?;
        v.touch(&p)?;
        with_cookie(result, HUMAN, &t, v.ttl)
    })
    .await
}

async fn ai(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response> {
    let t = h
        .get(header::AUTHORIZATION)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or(Error::Unauthorized)?
        .to_owned();
    let id = body["id"].clone();
    let result = run(app, move |v, _| {
        let p = v.identify(&t, "ai")?;
        let output = mcp::dispatch(v, &p, &body)?;
        v.touch(&p)?;
        Ok(output
            .map(reply)
            .unwrap_or_else(|| StatusCode::ACCEPTED.into_response()))
    })
    .await;
    // Tool failures roll back and do not count as successful activity.
    match result {
        Err(Error::Invalid) => Ok(reply(
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"Invalid parameters"}}),
        )),
        Err(e @ (Error::Stale | Error::Forbidden | Error::Conflict | Error::Closed)) => {
            Ok(reply(json!({
                "jsonrpc":"2.0","id":id,"result":{"isError":true,"content":[{"type":"text","text":format!("{e:?}")}]}
            })))
        }
        other => other,
    }
}
