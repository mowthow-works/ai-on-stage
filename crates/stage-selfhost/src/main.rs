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
        2..=7 => {}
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
    if version < 7 {
        tx.execute_batch(include_str!("007.sql"))?;
        tx.pragma_update(None, "user_version", 7)?;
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
        db.pragma_update(None, "user_version", 8).unwrap();
        assert!(migrate(&mut db).is_err());
    }

    #[test]
    fn thread_scene_persists_sanitized_and_enforces_creator_or_manager() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        let venue_id: String = db
            .query_row("SELECT id FROM venues", [], |r| r.get(0))
            .unwrap();
        db.execute("INSERT INTO events(venue_id,id,active) VALUES (?, 'ev1', 1)", [&venue_id])
            .unwrap();
        db.execute_batch(&format!(
            "INSERT INTO participants VALUES ('{venue_id}','creator'),('{venue_id}','viewer');
             INSERT INTO credentials(venue_id,participant_id,kind,digest,last_use) VALUES
               ('{venue_id}','creator','human',X'01',unixepoch()),
               ('{venue_id}','viewer','human',X'02',unixepoch());
             INSERT INTO event_members(venue_id,event_id,participant_id,display_name,admission,session,generation,exited,delegated) VALUES
               ('{venue_id}','ev1','creator','Creator','full','s1',1,0,0),
               ('{venue_id}','ev1','viewer','Viewer','full','s2',1,0,0);
             INSERT INTO threads(venue_id,id,topic,memo,creator,moderator) VALUES
               ('{venue_id}','t1','Topic','','creator','creator');"
        ))
        .unwrap();
        let venue = admission::Venue::load(&db, &venue_id).unwrap();

        // Non-creator viewer cannot overwrite thread initial scene.
        let mut req = admission::Request {
            action: "set_thread_scene".into(),
            thread_id: "t1".into(),
            scene: Some(serde_json::json!({
                "background_kind": "preset",
                "background_id": "preset_warm_lounge",
                "blur_override": "strong"
            })),
            ..Default::default()
        };
        assert!(matches!(
            venue.relay(Some("viewer"), false, true, &req),
            Err(admission::Error::Forbidden)
        ));

        // Device-local media is rejected on the server.
        let bad_req = admission::Request {
            action: "set_thread_scene".into(),
            thread_id: "t1".into(),
            expected_scene_revision: Some(0),
            scene: Some(serde_json::json!({
                "background_kind": "user",
                "background_id": "web_img_123"
            })),
            ..Default::default()
        };
        assert!(matches!(
            venue.relay(Some("creator"), false, true, &bad_req),
            Err(admission::Error::Invalid)
        ));

        // Missing expected_scene_revision is rejected as Invalid.
        assert!(matches!(
            venue.relay(Some("creator"), false, true, &req),
            Err(admission::Error::Invalid)
        ));

        // Unknown preset background ID is rejected.
        let unknown_preset = admission::Request {
            action: "set_thread_scene".into(),
            thread_id: "t1".into(),
            expected_scene_revision: Some(0),
            scene: Some(serde_json::json!({
                "background_kind": "preset",
                "background_id": "preset_nonexistent"
            })),
            ..Default::default()
        };
        assert!(matches!(
            venue.relay(Some("creator"), false, true, &unknown_preset),
            Err(admission::Error::Invalid)
        ));

        // Creator can persist a sanitized preset scene with optimistic locking.
        req.expected_scene_revision = Some(0);
        let res = venue.relay(Some("creator"), false, true, &req).unwrap();
        assert_eq!(res["scene_revision"], 1);
        assert_eq!(res["scene"]["background_id"], "preset_warm_lounge");
        assert_eq!(res["scene"]["blur_override"], "strong");
        assert!(res["scene"].get("log_layout").is_none());

        // Stale expected_scene_revision returns Conflict.
        let stale = venue.relay(Some("creator"), false, true, &req);
        assert!(matches!(stale, Err(admission::Error::Conflict)));

        // list_threads omits scene body while read_thread includes it.
        let list = venue
            .relay(
                Some("viewer"),
                false,
                true,
                &admission::Request {
                    action: "list_threads".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(list["threads"][0].get("scene").is_none());
        assert_eq!(list["threads"][0]["scene_revision"], 1);
        let read = venue
            .relay(
                Some("viewer"),
                false,
                true,
                &admission::Request {
                    action: "read_thread".into(),
                    thread_id: "t1".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(read["scene"]["background_id"], "preset_warm_lounge");

        // Same payload with matching revision does not bump scene_revision unnecessarily.
        req.expected_scene_revision = Some(1);
        let same = venue.relay(Some("creator"), false, true, &req).unwrap();
        assert_eq!(same["scene_revision"], 1);

        // Manager can reset to default (null).
        req.scene = None;
        req.expected_scene_revision = Some(1);
        let cleared = venue.relay(None, true, false, &req).unwrap();
        assert_eq!(cleared["scene_revision"], 2);
        assert!(cleared["scene"].is_null());

        // Archived thread rejects scene updates.
        db.execute("UPDATE threads SET archived=1 WHERE id='t1'", [])
            .unwrap();
        assert!(matches!(
            venue.relay(Some("creator"), false, true, &req),
            Err(admission::Error::Conflict)
        ));
    }
}
