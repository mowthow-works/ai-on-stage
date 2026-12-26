mod board;
use anyhow::Result;
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode as Status},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

struct App {
    db: Mutex<Connection>,
    admin: String,
}
fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

#[tokio::main]
async fn main() -> Result<()> {
    let dir = PathBuf::from(std::env::var("STAGE_DATA")?);
    anyhow::ensure!(dir.is_absolute(), "STAGE_DATA must be absolute");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    anyhow::ensure!(
        dir.metadata()?.permissions().mode() & 0o077 == 0,
        "private directory required (0700)"
    );
    let port = std::env::var("STAGE_PORT")
        .unwrap_or("18871".into())
        .parse::<u16>()?;
    let socket = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let host = socket.local_addr()?.to_string();
    let db = Connection::open(dir.join("stage.sqlite3"))?;
    db.execute_batch(include_str!("schema.sql"))?;
    let admin = secret();
    let tmp = dir.join(Uuid::new_v4().to_string());
    fs::write(&tmp, &admin)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    fs::rename(tmp, dir.join("admin.token"))?;
    println!("http://{host}/");
    let app = Router::new()
        .route("/", get(|| async { Html(include_str!("admin.html")) }))
        .route(
            "/admin.js",
            get(|| async {
                (
                    [("content-type", "text/javascript")],
                    include_str!("admin.js"),
                )
            }),
        )
        .route("/api", post(admin_api))
        .route("/mcp", post(mcp))
        .layer(DefaultBodyLimit::max(65536))
        .layer(axum::middleware::from_fn_with_state(host.clone(), guard))
        .with_state(Arc::new(App {
            db: Mutex::new(db),
            admin,
        }));
    axum::serve(socket, app).await?;
    Ok(())
}

async fn guard(
    State(host): State<String>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let h = req.headers();
    let ui = req.uri().path() == "/api";
    if req.uri().query().is_some()
        || h.get("host").is_none_or(|v| v != host.as_str())
        || ((ui || h.contains_key("origin"))
            && h.get("origin")
                .is_none_or(|v| v != format!("http://{host}").as_str()))
        || (ui && h.get("x-stage-csrf").is_none_or(|v| v != "1"))
    {
        return Status::FORBIDDEN.into_response();
    }
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert("cache-control", "no-store".parse().unwrap());
    headers.insert("content-security-policy","default-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'".parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    res
}
type Shared = Arc<App>;
async fn admin_api(State(app): State<Shared>, h: HeaderMap, b: Bytes) -> Response {
    handle(app, h, b, true).await
}
async fn mcp(State(app): State<Shared>, h: HeaderMap, b: Bytes) -> Response {
    handle(app, h, b, false).await
}

async fn handle(app: Shared, h: HeaderMap, b: Bytes, admin: bool) -> Response {
    let Some(token) = h
        .get("authorization")
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::to_owned)
    else {
        return unauthorized();
    };
    let result = tokio::task::spawn_blocking(move || -> Result<Response> {
        let mut db = app
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("db unavailable"))?;
        // Authorize only after acquiring the write lock, including when queued behind a revocation.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut slot = String::new();
        if admin {
            if token != app.admin {
                return Ok(unauthorized());
            }
        } else {
            let Some(id) = tx
                .query_row(
                    "SELECT slot FROM members WHERE digest=? AND expires>unixepoch()",
                    [Sha256::digest(token.as_bytes()).to_vec()],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            else {
                return Ok(unauthorized());
            };
            slot = id;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&b) else {
            return Ok(Status::BAD_REQUEST.into_response());
        };
        let res = if admin {
            manage(&tx, &v)?
        } else {
            board::rpc(&tx, &slot, v)?
        };
        if res.status().is_success() {
            tx.commit()?;
        }
        Ok(res)
    })
    .await;
    match result {
        Ok(Ok(r)) => r,
        _ => Status::INTERNAL_SERVER_ERROR.into_response(),
    }
}
fn unauthorized() -> Response {
    (Status::UNAUTHORIZED, [("www-authenticate", "Bearer")]).into_response()
}

fn manage(tx: &Transaction, v: &Value) -> Result<Response> {
    let mut issued = None;
    let action = v["action"].as_str().unwrap_or("");
    if action != "list" {
        let slot = v["slot"].as_str().unwrap_or("");
        let rev = v["revision"].as_i64().unwrap_or(-1);
        let changed=match action{
 "issue"=>{
 let key=secret();
 let n=tx.execute("UPDATE members SET digest=?3,expires=unixepoch()+900,sid=NULL,name=NULL,approved=0,revision=revision+1 WHERE slot=?1 AND revision=?2",params![slot,rev,Sha256::digest(key.as_bytes()).to_vec()])?;
 issued=Some(key);
 n
 },
 "stop"=>tx.execute("UPDATE members SET digest=NULL,expires=0,sid=NULL,name=NULL,approved=0,revision=revision+1 WHERE slot=? AND revision=?",params![slot,rev])?,
 "approve"|"revoke"=>tx.execute("UPDATE members SET approved=?3, revision=revision+1 WHERE slot=?1 AND revision=?2 AND sid IS NOT NULL AND expires>unixepoch()",params![slot,rev,action=="approve"])?,
 _=>return Ok(Status::BAD_REQUEST.into_response())
 };
        if changed != 1 {
            return Ok(Status::CONFLICT.into_response());
        }
        event(tx, slot, action, None)?;
    }
    let mut stmt = tx.prepare(
        "SELECT slot,name,revision,approved,expires,expires>unixepoch() FROM members ORDER BY slot",
    )?;
    let rows=stmt.query_map([],|r|Ok(json!({"slot":r.get::<_,String>(0)?,"name":r.get::<_,Option<String>>(1)?,"revision":r.get::<_,i64>(2)?,"approved":r.get::<_,bool>(3)?,"expires":r.get::<_,i64>(4)?,"active":r.get::<_,bool>(5)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Json(json!({"members":rows,"token":issued})).into_response())
}
fn event(db: &Connection, slot: &str, kind: &str, post: Option<i64>) -> Result<i64> {
    db.execute(
        "INSERT INTO events(slot,kind,res_no) VALUES(?,?,?)",
        params![slot, kind, post],
    )?;
    Ok(db.last_insert_rowid())
}
