mod admission;
mod api;
mod events;
mod history;
mod mcp;
mod media;
mod relay;
use rusqlite::{Connection, TransactionBehavior};
use std::{env, path::PathBuf};
use uuid::Uuid;

fn migrate(db: &mut Connection) -> rusqlite::Result<()> {
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version == 0 {
        tx.execute_batch(include_str!("001.sql"))?;
        tx.execute(
            "INSERT INTO venues(id) VALUES (?)",
            [Uuid::new_v4().to_string()],
        )?;
    }
    match version {
        0 | 1 => {
            tx.execute_batch(include_str!("002.sql"))?;
            tx.pragma_update(None, "user_version", 2)?;
        }
        2..=6 => {}
        _ => return Err(rusqlite::Error::InvalidQuery),
    }
    if version < 3 {
        tx.execute_batch(include_str!("003.sql"))?;
        tx.pragma_update(None, "user_version", 3)?;
    }
    if version < 4 {
        tx.execute_batch(include_str!("004.sql"))?;
        tx.pragma_update(None, "user_version", 4)?;
    }
    if version < 5 {
        tx.execute_batch(include_str!("005.sql"))?;
        tx.pragma_update(None, "user_version", 5)?;
    }
    if version < 6 {
        tx.execute_batch(include_str!("006.sql"))?;
        tx.pragma_update(None, "user_version", 6)?;
    }
    tx.commit()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let password = env::var("AI_ON_STAGE_ADMIN_PASSWORD")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .ok_or("AI_ON_STAGE_ADMIN_PASSWORD is required")?;
    let dir = PathBuf::from(env::var_os("STAGE_DATA").unwrap_or_else(|| "/data".into()));
    std::fs::create_dir_all(&dir)?;
    let mut db = Connection::open(dir.join("stage.sqlite3"))?;
    migrate(&mut db)?;
    let bind = env::var("STAGE_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let app = api::router(db, password)?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_preserves_venue_and_rejects_cross_venue_membership() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        let id = |db: &Connection| {
            db.query_row("SELECT id FROM venues", [], |r| r.get::<_, String>(0))
                .unwrap()
        };
        let first = id(&db);
        migrate(&mut db).unwrap();
        assert_eq!(first, id(&db));
        assert_eq!(
            db.query_row("SELECT count(*) FROM venues", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        db.execute("INSERT INTO events(venue_id,id) VALUES (?, 'e')", [&first])
            .unwrap();
        db.execute_batch(
            "INSERT INTO venues VALUES ('other');
            INSERT INTO participants VALUES ('other','p');",
        )
        .unwrap();
        let sql =
            "INSERT INTO event_members(venue_id,event_id,participant_id) VALUES (?, 'e', 'p')";
        assert_eq!(
            db.execute(sql, [&first]).unwrap_err().sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
        db.execute("INSERT INTO participants VALUES (?, 'p')", [&first])
            .unwrap();
        db.execute(sql, [&first]).unwrap();
    }

    #[test]
    fn upgrades_v1_without_changing_venue_or_invite_on_restart() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("001.sql")).unwrap();
        db.execute_batch("INSERT INTO venues VALUES ('existing'); PRAGMA user_version=1;")
            .unwrap();
        migrate(&mut db).unwrap();
        let invite = admission::Venue::load(&db, "existing")
            .unwrap()
            .invite()
            .unwrap();
        migrate(&mut db).unwrap();
        let venue = admission::Venue::load(&db, "existing").unwrap();
        assert_eq!(venue.invite().unwrap(), invite);
        assert_eq!(venue.ttl, 30 * 86400);
        assert!(venue.event.is_none());
    }

    #[test]
    fn refuses_newer_schema() {
        let mut db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "user_version", 7).unwrap();
        assert!(migrate(&mut db).is_err());
    }
}
