use crate::{
    admission::*,
    events::{self, Delivery, Subscription},
    mcp,
};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::{
    extract::{DefaultBodyLimit, Path, RawQuery, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::{stream, StreamExt};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::{convert::Infallible, time::Duration};

struct App {
    index: Option<String>,
    stage_page: Option<String>,
    feed: tokio::sync::watch::Sender<i64>,
    changes: tokio::sync::watch::Sender<()>,
    db: Mutex<Connection>,
    id: String,
    password: [u8; 32],
}
pub fn router(db: Connection, password: String) -> rusqlite::Result<Router> {
    let id: String = db.query_row("SELECT id FROM venues", [], |r| r.get(0))?;
    crate::relay::stop_all(&db, &id, "server_restart")?;
    db.execute("DELETE FROM playback WHERE pending IS NOT NULL", [])?;
    db.execute("DELETE FROM recording_leases", [])?;
    db.execute_batch(
        "CREATE TEMP TABLE admins(digest BLOB PRIMARY KEY,expires INTEGER NOT NULL);
        UPDATE event_members SET session=NULL,seen=NULL WHERE session IS NOT NULL;
        CREATE TEMP TABLE wake_waiters(id INTEGER PRIMARY KEY);
        CREATE TEMP TRIGGER wake_on_nomination AFTER INSERT ON turns
        BEGIN INSERT OR IGNORE INTO wake_waiters VALUES(1); END;
        CREATE TEMP TRIGGER wake_on_access AFTER UPDATE OF admission,exited ON event_members
        WHEN NEW.admission<>OLD.admission OR NEW.exited<>OLD.exited
        BEGIN INSERT OR IGNORE INTO wake_waiters VALUES(1); END;
        CREATE TEMP TRIGGER wake_on_credential AFTER UPDATE OF digest ON credentials
        BEGIN INSERT OR IGNORE INTO wake_waiters VALUES(1); END;",
    )?;
    let web = std::path::PathBuf::from(
        std::env::var_os("STAGE_WEB").unwrap_or_else(|| "dist-web".into()),
    );
    let state = Arc::new(App {
        index: std::fs::read_to_string(web.join("web/index.html")).ok(),
        stage_page: std::fs::read_to_string(web.join("index.html")).ok(),
        feed: tokio::sync::watch::channel(events::head(&db, &id)?).0,
        changes: tokio::sync::watch::channel(()).0,
        db: Mutex::new(db),
        id,
        password: hash(&password),
    });
    let weak = Arc::downgrade(&state);
    tokio::spawn(async move {
        let mut tick = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let Some(app) = weak.upgrade() else { break };
            tick = (tick + 1) % 10;
            if run(app, move |v, _| {
                if tick == 0 {
                    v.expire_credentials(v.ttl)?;
                    events::maintain(v.db, v.id)?;
                    v.db.execute("DELETE FROM playback WHERE expires<=unixepoch()", [])?;
                }
                v.promote()?;
                Ok(())
            })
            .await
            .is_err()
                && tick == 0
            {
                audit("maintenance", 500);
            }
        }
    });
    Ok(Router::new()
        .route("/snapshot", post(snapshot))
        .route("/events", post(events_stream))
        .route("/media/{id}", post(media))
        .route("/health", get(health))
        .route("/venue/{invite}", get(waiting_room))
        .route("/admin", get(admin_page).post(admin))
        .nest_service(
            "/assets",
            tower_http::services::ServeDir::new(web.join("assets")),
        )
        .nest_service(
            "/avatars",
            tower_http::services::ServeDir::new(web.join("avatars")),
        )
        .nest_service(
            "/backgrounds",
            tower_http::services::ServeDir::new(web.join("backgrounds")),
        )
        .route("/api", post(human))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .route(
            "/mcp",
            post(ai).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .layer(axum::middleware::from_fn(log_failures))
        .with_state(state))
}

fn audit(operation: &str, status: u16) {
    println!(
        "{}",
        json!({"time_ms":crate::media::now_ms(),"operation":operation,"status":status})
    );
}

// Never log the raw URI (it can contain the invitation), headers or body.
async fn log_failures(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let endpoint = match req.uri().path() {
        "/admin" => "admin",
        "/api" => "api",
        "/mcp" => "mcp",
        "/health" => "health",
        "/events" => "events",
        "/snapshot" => "snapshot",
        _ => "other",
    };
    let response = next.run(req).await;
    if response.status().is_server_error()
        || (endpoint == "admin" && response.status().is_client_error())
    {
        audit(endpoint, response.status().as_u16());
    }
    response
}

async fn health(State(app): State<Arc<App>>) -> Response {
    let check = tokio::task::spawn_blocking(move || {
        let db = app.db.lock().map_err(|_| ())?;
        db.query_row(
            "SELECT 1 FROM admission_settings WHERE venue_id=?",
            [&app.id],
            |_| Ok(()),
        )
        .map_err(|_| ())
    });
    if matches!(
        tokio::time::timeout(Duration::from_secs(2), check).await,
        Ok(Ok(Ok(())))
    ) {
        reply(json!({"status":"ok"}))
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            reply(json!({"status":"unavailable"})),
        )
            .into_response()
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        use Error::*;
        let code = match self {
            Invalid => StatusCode::BAD_REQUEST,
            Unauthorized => StatusCode::UNAUTHORIZED,
            Forbidden => StatusCode::FORBIDDEN,
            Tool(_, _) | Conflict | Closed | Stale => StatusCode::CONFLICT,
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
async fn run<T: Send + 'static>(
    app: Arc<App>,
    f: impl FnOnce(&Venue, &App) -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(move || {
        let mut db = app.db.lock().map_err(|_| Error::Database)?;
        crate::relay::expire(&db, &app.id)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let v = Venue::load(&tx, &app.id)?;
        let res = f(&v, &app)?;
        let wake = tx.execute("DELETE FROM wake_waiters", [])? != 0;
        let high = events::head(&tx, &app.id)?;
        tx.commit()?;
        app.feed.send_if_modified(|old| {
            if high == *old {
                return false;
            }
            *old = high;
            true
        });
        if wake {
            app.changes.send_replace(());
        }
        Ok(res)
    })
    .await
    .map_err(|_| Error::Database)?
}

const ADMIN: &str = "__Host-stage-admin";
const HUMAN: &str = "__Host-stage";

fn subscription(h: &HeaderMap, req: Request) -> Result<Subscription> {
    let admin = h.get("x-stage-role").is_some_and(|s| s == "admin");
    let token = cookie(h, if admin { ADMIN } else { HUMAN }).ok_or(Error::Unauthorized)?;
    Ok(Subscription { token, req, admin })
}
async fn media(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(r): Json<Request>,
) -> Result<Response> {
    let sub = Arc::new(subscription(&h, r)?);
    let check = sub.clone();
    let key = id.clone();
    let (mime, first) = run(app.clone(), move |v, _| check.media(v, &key, 0)).await?;
    let chunks = stream::try_unfold(
        (app, sub, id, 0, Some(first)),
        |(app, sub, id, offset, first)| async move {
            let bytes = if let Some(first) = first {
                first
            } else {
                let check = sub.clone();
                let key = id.clone();
                run(app.clone(), move |v, _| check.media(v, &key, offset))
                    .await
                    .map_err(|_| std::io::Error::other("media unavailable"))?
                    .1
            };
            if bytes.is_empty() {
                return Ok::<_, std::io::Error>(None);
            }
            let next = offset + bytes.len() as i64;
            let done = (bytes.len() < 65536).then(Vec::new);
            Ok(Some((
                axum::body::Bytes::from(bytes),
                (app, sub, id, next, done),
            )))
        },
    );
    Ok((
        [
            (header::CONTENT_TYPE, mime.as_str()),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        axum::body::Body::from_stream(chunks),
    )
        .into_response())
}

async fn snapshot(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(r): Json<Request>,
) -> Result<Response> {
    let sub = subscription(&h, r)?;
    run(app, move |v, _| {
        let data = sub.connect(v, true)?;
        if sub.admin {
            Ok(reply(data))
        } else {
            with_cookie(data, HUMAN, &sub.token, v.ttl)
        }
    })
    .await
}

async fn events_stream(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(r): Json<Request>,
) -> Result<Response> {
    let cursor = match h.get("last-event-id") {
        Some(value) => value
            .to_str()
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .ok_or(Error::Invalid)?,
        None => r.venue_seq.ok_or(Error::Invalid)?,
    };
    let sub = Arc::new(subscription(&h, r)?);
    let check = sub.clone();
    let mut rx = app.feed.subscribe();
    let ttl = run(app.clone(), move |v, _| {
        check.connect(v, false)?;
        Ok(v.ttl)
    })
    .await?;
    let token = (!sub.admin).then(|| sub.token.clone());
    rx.borrow_and_update();
    // No queue of pre-authorized bytes: every pull, including replay, rechecks access.
    let source = stream::unfold(Some((app, sub, rx, cursor)), |state| async move {
        let (app, sub, mut rx, cursor) = state?;
        loop {
            rx.borrow_and_update();
            let check = sub.clone();
            let next = run(app.clone(), move |v, _| check.next(v, cursor)).await;
            let (event, more) = match next {
                Ok(Delivery::Wait) => {
                    let _ = tokio::time::timeout(Duration::from_secs(10), rx.changed()).await;
                    continue;
                }
                Ok(Delivery::Change(seq, payload)) => (
                    Event::default()
                        .event("change")
                        .id(seq.to_string())
                        .data(payload.to_string()),
                    Some((app, sub, rx, seq)),
                ),
                Ok(Delivery::Reset) => (Event::default().event("reset").data("snapshot"), None),
                Err(Error::Database) => (Event::default().event("retry").data("database"), None),
                Err(_) => (Event::default().event("end").data("access_changed"), None),
            };
            return Some((Ok::<_, Infallible>(event), more));
        }
    });
    // Flush the stream immediately even if the next change is minutes away.
    // A comment carries no cursor and is ignored by EventSource-compatible readers.
    let connected =
        stream::once(async { Ok::<_, Infallible>(Event::default().comment("connected")) });
    let mut response = Sse::new(connected.chain(source))
        .keep_alive(KeepAlive::default())
        .into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", "no".parse().unwrap());
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        "no-store, no-transform".parse().unwrap(),
    );
    if let Some(t) = token {
        let cookie = with_cookie(Value::Null, HUMAN, &t, ttl)?;
        response.headers_mut().insert(
            header::SET_COOKIE,
            cookie.headers()[header::SET_COOKIE].clone(),
        );
    }
    Ok(response)
}
fn page(html: &Option<String>) -> Response {
    let Some(html) = html.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    ([(header::CACHE_CONTROL,"no-store"),(header::REFERRER_POLICY,"no-referrer"),
      (header::CONTENT_SECURITY_POLICY,"default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob:; media-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; object-src 'none'; form-action 'self'")],
      axum::response::Html(html.clone())).into_response()
}
async fn admin_page(State(app): State<Arc<App>>) -> Response {
    page(&app.index)
}
async fn waiting_room(
    State(app): State<Arc<App>>,
    Path(invite): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response> {
    run(app, move |v, app| {
        if v.invite()? != invite {
            return Err(Error::Forbidden);
        }
        if headers
            .get(header::ACCEPT)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|v| v.contains("text/html"))
        {
            return Ok(page(if query.as_deref() == Some("view=stage") {
                &app.stage_page
            } else {
                &app.index
            }));
        }
        Ok(reply(json!({"open":v.event.is_some(),
            "history_notice":crate::admission::NOTICE})))
    })
    .await
}
async fn admin(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(r): Json<Request>,
) -> Result<Response> {
    let action = r.action.clone();
    let response = run(app, move |v, app| {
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
    .await?;
    if matches!(
        action.as_str(),
        "login"
            | "logout"
            | "open"
            | "close"
            | "delegate"
            | "undelegate"
            | "issue_ai"
            | "reissue_ai"
            | "disable_ai"
            | "delete_venue"
            | "delete_thread"
            | "delete_post"
            | "full"
            | "observer"
            | "reject"
            | "revoke"
            | "rotate_invite"
    ) {
        audit(&action, response.status().as_u16());
    }
    Ok(response)
}

#[derive(Clone)]
struct Idle;
// Subscribe before checking SQLite. Each wake-up revalidates the session.
async fn poll(
    app: Arc<App>,
    seconds: u64,
    f: impl Fn(&Venue, &App) -> Result<Response> + Send + Sync + 'static,
) -> Result<Response> {
    let mut changes = app.changes.subscribe();
    let end = tokio::time::Instant::now() + std::time::Duration::from_secs(seconds.clamp(1, 45));
    let f = Arc::new(f);
    loop {
        changes.borrow_and_update();
        let check = f.clone();
        let res = run(app.clone(), move |v, a| check(v, a)).await?;
        if res.extensions().get::<Idle>().is_none() || tokio::time::Instant::now() >= end {
            return Ok(res);
        }
        let _ = tokio::time::timeout_at(end, changes.changed()).await;
    }
}
async fn human(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(r): Json<Request>,
) -> Result<Response> {
    poll(app, r.wait_seconds.unwrap_or(20), move |v, _| {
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
        let idle = r.action == "wait_for_turn" && result["status"] == "idle";
        let mut res = with_cookie(result, HUMAN, &t, v.ttl)?;
        if idle {
            res.extensions_mut().insert(Idle);
        }
        Ok(res)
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
    let seconds = body["params"]["arguments"]["wait_seconds"]
        .as_u64()
        .unwrap_or(20);
    let result = poll(app, seconds, move |v, _| {
        let p = v.identify(&t, "ai")?;
        let output = mcp::dispatch(v, &p, &body)?;
        v.touch(&p)?;
        let idle = output
            .as_ref()
            .is_some_and(|o| o["result"]["structuredContent"]["status"] == "idle");
        let mut res = output
            .map(reply)
            .unwrap_or_else(|| StatusCode::ACCEPTED.into_response());
        if idle {
            res.extensions_mut().insert(Idle);
        }
        Ok(res)
    })
    .await;
    // Tool failures roll back and do not count as successful activity.
    match result {
        Err(Error::Invalid) => Ok(reply(
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"Invalid parameters"}}),
        )),
        Err(Error::Tool(text, code)) => Ok(reply(json!({
            "jsonrpc":"2.0","id":id,"result":{"isError":true,"content":[{"type":"text","text":text}],
            "structuredContent":{"code":code}}
        }))),
        Err(e @ (Error::Stale | Error::Forbidden | Error::Conflict | Error::Closed)) => {
            let code = match e {
                Error::Stale => "SESSION_NOT_FOUND",
                Error::Forbidden => "FORBIDDEN",
                Error::Closed => "VENUE_CLOSED",
                _ => "CONFLICT",
            };
            Ok(reply(json!({
                "jsonrpc":"2.0","id":id,"result":{"structuredContent":{"code":code},"isError":true,"content":[{"type":"text","text":format!("{e:?}")}]}
            })))
        }
        other => other,
    }
}
