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
        2..=11 => {}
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
    if version < 8 {
        tx.execute_batch(include_str!("008.sql"))?;
        tx.pragma_update(None, "user_version", 8)?;
    }
    if version < 9 {
        tx.execute_batch(include_str!("009.sql"))?;
        tx.pragma_update(None, "user_version", 9)?;
    }
    if version < 10 {
        tx.execute_batch(include_str!("010.sql"))?;
        tx.pragma_update(None, "user_version", 10)?;
    }
    if version < 11 {
        tx.execute_batch(include_str!("011.sql"))?;
        tx.pragma_update(None, "user_version", 11)?;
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
        db.pragma_update(None, "user_version", 12).unwrap();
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

    #[test]
    fn recording_leases_enforce_control_aggregate_state_and_auto_cleanup() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        let venue_id: String = db
            .query_row("SELECT id FROM venues", [], |r| r.get(0))
            .unwrap();
        db.execute(
            "INSERT INTO events(venue_id,id,active) VALUES (?, 'ev1', 1)",
            [&venue_id],
        )
        .unwrap();
        db.execute_batch(&format!(
            "INSERT INTO participants VALUES ('{venue_id}','creator'),('{venue_id}','delegate'),('{venue_id}','viewer');
             INSERT INTO credentials(venue_id,participant_id,kind,digest,last_use) VALUES
               ('{venue_id}','creator','human',X'01',unixepoch()),
               ('{venue_id}','delegate','human',X'02',unixepoch()),
               ('{venue_id}','viewer','human',X'03',unixepoch());
             INSERT INTO event_members(venue_id,event_id,participant_id,display_name,admission,session,generation,exited,delegated) VALUES
               ('{venue_id}','ev1','creator','Creator','full','s1',1,0,1),
               ('{venue_id}','ev1','delegate','Delegate','full','s2',1,0,1),
               ('{venue_id}','ev1','viewer','Viewer','full','s3',1,0,0);
             INSERT INTO threads(venue_id,id,topic,memo,creator,moderator) VALUES
               ('{venue_id}','t1','Topic','','creator','creator');"
        ))
        .unwrap();
        let venue = admission::Venue::load(&db, &venue_id).unwrap();

        // Viewer without control cannot start recording.
        let mut req = admission::Request {
            action: "start_recording".into(),
            thread_id: "t1".into(),
            recording_id: "rec-v".into(),
            session_id: "s3".into(),
            generation: 1,
            ..Default::default()
        };
        assert!(matches!(
            venue.relay(Some("viewer"), false, true, &req),
            Err(admission::Error::Forbidden)
        ));

        // Creator and delegated manager both start recording -> aggregate stays active when one stops.
        req.recording_id = "rec-c".into();
        req.session_id = "s1".into();
        assert_eq!(
            venue.relay(Some("creator"), true, true, &req).unwrap()["recording_active"],
            true
        );
        // Idempotent retry with same recording_id succeeds.
        assert_eq!(
            venue.relay(Some("creator"), true, true, &req).unwrap()["recording_active"],
            true
        );

        req.recording_id = "rec-d".into();
        req.session_id = "s2".into();
        assert_eq!(
            venue.relay(Some("delegate"), true, true, &req).unwrap()["recording_active"],
            true
        );

        // Revoking delegation removes delegate's lease (not creator), while creator keeps theirs!
        db.execute(
            "UPDATE event_members SET delegated=0 WHERE participant_id IN ('creator','delegate')",
            [],
        )
        .unwrap();
        let remaining: Vec<String> = db
            .prepare("SELECT recording_id FROM recording_leases")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(remaining, vec!["rec-c".to_string()]);

        // Heartbeat with wrong session fails Stale; right session succeeds.
        let mut hb = admission::Request {
            action: "heartbeat_recording".into(),
            thread_id: "t1".into(),
            recording_id: "rec-c".into(),
            session_id: "wrong".into(),
            generation: 1,
            ..Default::default()
        };
        assert!(matches!(
            venue.relay(Some("creator"), false, true, &hb),
            Err(admission::Error::Stale)
        ));
        hb.session_id = "s1".into();
        assert_eq!(
            venue.relay(Some("creator"), false, true, &hb).unwrap()["recording_active"],
            true
        );

        // Stop recording clears aggregate and heartbeat cannot resurrect it.
        let stop = admission::Request {
            action: "stop_recording".into(),
            thread_id: "t1".into(),
            recording_id: "rec-c".into(),
            ..Default::default()
        };
        assert_eq!(
            venue.relay(Some("creator"), false, true, &stop).unwrap()["recording_active"],
            false
        );
        assert!(matches!(
            venue.relay(Some("creator"), false, true, &hb),
            Err(admission::Error::Stale)
        ));

        // Closing thread clears active lease immediately.
        req.recording_id = "rec-c2".into();
        req.session_id = "s1".into();
        venue.relay(Some("creator"), false, true, &req).unwrap();
        db.execute("UPDATE threads SET state='closed' WHERE id='t1'", [])
            .unwrap();
        let count: i64 = db
            .query_row("SELECT count(*) FROM recording_leases", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn relay_controls_support_start_immediately_pass_turn_and_close_thread() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        let venue_id: String = db
            .query_row("SELECT id FROM venues", [], |r| r.get(0))
            .unwrap();
        db.execute(
            "INSERT INTO events(venue_id,id,active) VALUES (?, 'ev1', 1)",
            [&venue_id],
        )
        .unwrap();
        db.execute_batch(&format!(
            "INSERT INTO participants VALUES ('{venue_id}','alice'),('{venue_id}','bob'),('{venue_id}','obs');
             INSERT INTO credentials(venue_id,participant_id,kind,digest,last_use) VALUES
               ('{venue_id}','alice','human',X'01',unixepoch()),
               ('{venue_id}','bob','human',X'02',unixepoch()),
               ('{venue_id}','obs','human',X'03',unixepoch());
             INSERT INTO event_members(venue_id,event_id,participant_id,display_name,admission,session,generation,exited,delegated) VALUES
               ('{venue_id}','ev1','alice','Alice','full','s1',1,0,0),
               ('{venue_id}','ev1','bob','Bob','full','s2',1,0,0),
               ('{venue_id}','ev1','obs','Obs','observer','s3',1,0,1);"
        ))
        .unwrap();
        let venue = admission::Venue::load(&db, &venue_id).unwrap();

        // Create thread with start_immediately=true -> running with alice's initial turn.
        let created = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "create_thread".into(),
                    topic: "進行テスト".into(),
                    moderator_id: "alice".into(),
                    start_immediately: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let tid = created["thread_id"].as_str().unwrap().to_owned();
        assert_eq!(created["state"], "running");

        // Bob joins stage.
        venue
            .relay(
                Some("bob"),
                false,
                true,
                &admission::Request {
                    action: "join_thread".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            )
            .unwrap();

        // Human my_turn is read-only and readable without delivered=1.
        let alice_turn = venue.my_turn("alice", &tid).unwrap();
        let t1_id = alice_turn["turn_id"].as_str().unwrap().to_owned();
        assert_eq!(alice_turn["is_moderator"], true);
        assert_eq!(alice_turn["delivered"], false);

        // Alice passes to Bob -> round & res_no unchanged, turn moves to Bob.
        let passed = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "pass_turn".into(),
                    thread_id: tid.clone(),
                    turn_id: t1_id.clone(),
                    next_speaker: Some("bob".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(passed["round"], 1);
        assert_eq!(passed["latest_res_no"], 0);

        // Stale turn_id is rejected as Stale.
        assert!(matches!(
            venue.relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "pass_turn".into(),
                    thread_id: tid.clone(),
                    turn_id: t1_id.clone(),
                    next_speaker: Some("bob".into()),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Stale)
        ));

        // Bob passes back -> consecutive_passes reaches cast_count (2) -> safely stops.
        let bob_turn = venue.my_turn("bob", &tid).unwrap();
        let t2_id = bob_turn["turn_id"].as_str().unwrap().to_owned();
        let stopped = venue
            .relay(
                Some("bob"),
                false,
                true,
                &admission::Request {
                    action: "pass_turn".into(),
                    thread_id: tid.clone(),
                    turn_id: t2_id.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(stopped["state"], "stopped");
        assert_eq!(stopped["stop_reason"], "consecutive_pass_limit");

        // Stale turn_id on stopped thread is rejected as Stale even for control.
        assert!(matches!(
            venue.relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "close_thread".into(),
                    thread_id: tid.clone(),
                    turn_id: t2_id,
                    ..Default::default()
                },
            ),
            Err(admission::Error::Stale)
        ));

        // Delegated observer (manager=true, full=false) can close stopped thread without turn_id; reason is cleared.
        let closed = venue
            .relay(
                Some("obs"),
                true,
                false,
                &admission::Request {
                    action: "close_thread".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(closed["state"], "closed");
        assert!(closed["stop_reason"].is_null());
        assert_eq!(closed["latest_res_no"], 0);
    }

    #[test]
    fn thread_settings_enforce_max_rounds_wait_for_speech_and_relay_prompt() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        let venue_id: String = db
            .query_row("SELECT id FROM venues", [], |r| r.get(0))
            .unwrap();
        db.execute(
            "INSERT INTO events(venue_id,id,active) VALUES (?, 'ev1', 1)",
            [&venue_id],
        )
        .unwrap();
        db.execute_batch(&format!(
            "INSERT INTO participants VALUES ('{venue_id}','alice'),('{venue_id}','bob');
             INSERT INTO credentials(venue_id,participant_id,kind,digest,last_use) VALUES
               ('{venue_id}','alice','human',X'01',unixepoch()),
               ('{venue_id}','bob','human',X'02',unixepoch());
             INSERT INTO event_members(venue_id,event_id,participant_id,display_name,admission,session,generation,exited,delegated) VALUES
               ('{venue_id}','ev1','alice','Alice','full','s1',1,0,0),
               ('{venue_id}','ev1','bob','Bob','full','s2',1,0,0);"
        ))
        .unwrap();
        let venue = admission::Venue::load(&db, &venue_id).unwrap();

        // Reject > 1000 Unicode chars in relay_prompt and out-of-range max_rounds.
        assert!(matches!(
            venue.relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "create_thread".into(),
                    topic: "設定テスト".into(),
                    max_rounds: Some(51),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Invalid)
        ));
        assert!(matches!(
            venue.relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "create_thread".into(),
                    topic: "設定テスト".into(),
                    relay_prompt: Some("あ".repeat(1001)),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Invalid)
        ));

        // Create with max_rounds=1, wait_for_speech=false, custom relay_prompt.
        let created = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "create_thread".into(),
                    topic: "上限テスト".into(),
                    moderator_id: "alice".into(),
                    max_rounds: Some(1),
                    wait_for_speech: Some(false),
                    relay_prompt: Some("1文で簡潔に\n敬語で話す".into()),
                    start_immediately: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let tid = created["thread_id"].as_str().unwrap().to_owned();
        assert_eq!(created["max_rounds"], 1);
        assert_eq!(created["wait_for_speech"], false);

        venue
            .relay(
                Some("bob"),
                false,
                true,
                &admission::Request {
                    action: "join_thread".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            )
            .unwrap();

        // take_turn includes JSON-escaped relay_prompt.
        let turn = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "wait_for_turn".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(turn["prompt"]
            .as_str()
            .unwrap()
            .contains("会話ルール（話題・進行・文体の指定）: \"1文で簡潔に\\n敬語で話す\""));
        let turn_id = turn["turn_id"].as_str().unwrap().to_owned();

        // Plain post does not count toward relay limit.
        venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "post".into(),
                    thread_id: tid.clone(),
                    body: "通常投稿".into(),
                    ..Default::default()
                },
            )
            .unwrap();

        // Relay answer with attached WAV reaches max_rounds=1 -> stops with max_rounds_reached,
        // issues no next turn, AND preserves final WAV in active_playback.
        let mut wav = vec![0u8; 44 + 1600];
        wav[0..4].copy_from_slice(b"RIFF");
        wav[4..8].copy_from_slice(&(36u32 + 1600).to_le_bytes());
        wav[8..12].copy_from_slice(b"WAVE");
        wav[12..16].copy_from_slice(b"fmt ");
        wav[16..20].copy_from_slice(&16u32.to_le_bytes());
        wav[20..22].copy_from_slice(&1u16.to_le_bytes());
        wav[22..24].copy_from_slice(&1u16.to_le_bytes());
        wav[24..28].copy_from_slice(&8000u32.to_le_bytes());
        wav[28..32].copy_from_slice(&16000u32.to_le_bytes());
        wav[32..34].copy_from_slice(&2u16.to_le_bytes());
        wav[34..36].copy_from_slice(&16u16.to_le_bytes());
        wav[36..40].copy_from_slice(b"data");
        wav[40..44].copy_from_slice(&1600u32.to_le_bytes());
        let encode_b64 = |bytes: &[u8]| -> String {
            const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for chunk in bytes.chunks(3) {
                let b0 = chunk[0] as u32;
                let b1 = *chunk.get(1).unwrap_or(&0) as u32;
                let b2 = *chunk.get(2).unwrap_or(&0) as u32;
                let n = (b0 << 16) | (b1 << 8) | b2;
                out.push(T[((n >> 18) & 63) as usize] as char);
                out.push(T[((n >> 12) & 63) as usize] as char);
                out.push(if chunk.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
                out.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
            }
            out
        };
        let wav_b64 = encode_b64(&wav);

        let posted = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "post".into(),
                    thread_id: tid.clone(),
                    turn_id,
                    next_speaker: Some("bob".into()),
                    body: "1回目の返答".into(),
                    audio_segments: Some(vec![stage_core::pushed_audio::PushedAudioSegment {
                        emotion: "neutral".into(),
                        text: "1回目の返答".into(),
                        wav_base64: wav_b64,
                    }]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(posted["audio_id"].as_str().is_some());
        let active_wavs: i64 = db
            .query_row(
                "SELECT count(*) FROM active_playback WHERE thread_id=?",
                [&tid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(active_wavs, 1);
        let read = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "read_thread".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(read["state"], "stopped");
        assert_eq!(read["stop_reason"], "max_rounds_reached");
        assert_eq!(read["max_speaker_turns"], 1);
        assert_eq!(read["min_max_rounds_to_resume"], 2);
        assert_eq!(read["relay_prompt"], "1文で簡潔に\n敬語で話す");

        // Resume fails while max_rounds <= max_speaker_turns.
        assert!(matches!(
            venue.relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "resume_relay".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Conflict)
        ));

        // Non-control cannot update settings; control raises max_rounds=2 -> resume succeeds.
        assert!(matches!(
            venue.relay(
                Some("bob"),
                false,
                true,
                &admission::Request {
                    action: "update_thread_settings".into(),
                    thread_id: tid.clone(),
                    max_rounds: Some(2),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Forbidden)
        ));
        let updated = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "update_thread_settings".into(),
                    thread_id: tid.clone(),
                    max_rounds: Some(2),
                    wait_for_speech: Some(true),
                    relay_prompt: Some("".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated["max_rounds"], 2);
        assert_eq!(updated["wait_for_speech"], true);
        assert_eq!(updated["relay_prompt"], "");

        let resumed = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "resume_relay".into(),
                    thread_id: tid,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(resumed["state"], "running");

        // Regression: wait_for_speech=true (ON) defers the final answer while a prior WAV is active,
        // and promote() publishes the post, links its WAV, stops with max_rounds_reached without issuing
        // a next turn, and keeps the final WAV downloadable after stop.
        let tok_alice = "tok-alice-93";
        db.execute(
            "UPDATE credentials SET digest=? WHERE venue_id=? AND participant_id='alice'",
            rusqlite::params![admission::hash(tok_alice), &venue_id],
        )
        .unwrap();
        let created_on = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "create_thread".into(),
                    topic: "ON保留昇格テスト".into(),
                    moderator_id: "alice".into(),
                    start_immediately: true,
                    max_rounds: Some(1),
                    wait_for_speech: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        let tid_on = created_on["thread_id"].as_str().unwrap().to_string();
        venue
            .relay(
                Some("bob"),
                false,
                true,
                &admission::Request {
                    action: "join_thread".into(),
                    thread_id: tid_on.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        let turn_on = venue
            .my_turn("alice", &tid_on)
            .unwrap()["turn_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Build a 1000ms prior WAV (8000 Hz * 2 bytes = 16000 bytes) so queue_audio defers alice's turn.
        let mut prior_wav = vec![0u8; 44 + 16000];
        prior_wav[0..4].copy_from_slice(b"RIFF");
        prior_wav[4..8].copy_from_slice(&(36u32 + 16000).to_le_bytes());
        prior_wav[8..12].copy_from_slice(b"WAVE");
        prior_wav[12..16].copy_from_slice(b"fmt ");
        prior_wav[16..20].copy_from_slice(&16u32.to_le_bytes());
        prior_wav[20..22].copy_from_slice(&1u16.to_le_bytes());
        prior_wav[22..24].copy_from_slice(&1u16.to_le_bytes());
        prior_wav[24..28].copy_from_slice(&8000u32.to_le_bytes());
        prior_wav[28..32].copy_from_slice(&16000u32.to_le_bytes());
        prior_wav[32..34].copy_from_slice(&2u16.to_le_bytes());
        prior_wav[34..36].copy_from_slice(&16u16.to_le_bytes());
        prior_wav[36..40].copy_from_slice(b"data");
        prior_wav[40..44].copy_from_slice(&16000u32.to_le_bytes());
        let prior_wav_b64 = encode_b64(&prior_wav);

        venue
            .relay(
                Some("bob"),
                false,
                true,
                &admission::Request {
                    action: "post".into(),
                    thread_id: tid_on.clone(),
                    body: "先行音声".into(),
                    audio_segments: Some(vec![stage_core::pushed_audio::PushedAudioSegment {
                        emotion: "neutral".into(),
                        text: "先行音声".into(),
                        wav_base64: prior_wav_b64,
                    }]),
                    ..Default::default()
                },
            )
            .unwrap();

        let pending_res = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "post".into(),
                    thread_id: tid_on.clone(),
                    turn_id: turn_on,
                    next_speaker: Some("bob".into()),
                    body: "保留後の最終返答".into(),
                    audio_segments: Some(vec![stage_core::pushed_audio::PushedAudioSegment {
                        emotion: "neutral".into(),
                        text: "保留後の最終返答".into(),
                        wav_base64: encode_b64(&wav),
                    }]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(pending_res["pending"], true);
        let deferred_audio_id = pending_res["audio_id"].as_str().unwrap().to_string();

        // Advance start_ms so promote() fires immediately.
        db.execute(
            "UPDATE playback SET start_ms=? WHERE id=?",
            rusqlite::params![media::now_ms(), &deferred_audio_id],
        )
        .unwrap();
        venue.promote().unwrap();

        let read_on = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "read_thread".into(),
                    thread_id: tid_on.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(read_on["state"], "stopped");
        assert_eq!(read_on["stop_reason"], "max_rounds_reached");
        let posts_on = read_on["posts"].as_array().unwrap();
        let final_post = posts_on
            .iter()
            .find(|p| p["body"] == "保留後の最終返答")
            .expect("promoted final post should exist");
        let final_post_id = final_post["post_id"].as_str().unwrap();

        // No next turn should be created after reaching max_rounds.
        let turn_count: i64 = db
            .query_row(
                "SELECT count(*) FROM turns WHERE venue_id=? AND thread_id=?",
                rusqlite::params![&venue_id, &tid_on],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(turn_count, 0);

        // Promoted WAV is linked to the final post and still downloadable after stop.
        let (linked_post, still_pending): (Option<String>, Option<String>) = db
            .query_row(
                "SELECT post_id, pending FROM playback WHERE id=?",
                [&deferred_audio_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(linked_post.as_deref(), Some(final_post_id));
        assert!(still_pending.is_none());

        let sub = events::Subscription {
            token: tok_alice.into(),
            req: admission::Request {
                event_id: "ev1".into(),
                session_id: "s1".into(),
                generation: 1,
                thread_id: tid_on.clone(),
                ..Default::default()
            },
            admin: false,
        };
        let (mime, fetched_bytes) = sub.media(&venue, &deferred_audio_id, 0).unwrap();
        assert_eq!(mime, "application/octet-stream");
        assert_eq!(fetched_bytes.len(), wav.len());
    }

    #[test]
    fn participant_cast_controls_and_mcp_boundaries() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        let venue_id: String = db
            .query_row("SELECT id FROM venues", [], |r| r.get(0))
            .unwrap();
        db.execute(
            "INSERT INTO events(venue_id,id,active) VALUES (?, 'ev1', 1)",
            [&venue_id],
        )
        .unwrap();
        db.execute_batch(&format!(
            "INSERT INTO participants VALUES
               ('{venue_id}','alice'),('{venue_id}','bob'),('{venue_id}','obs'),('{venue_id}','lefty');
             INSERT INTO credentials(venue_id,participant_id,kind,digest,last_use) VALUES
               ('{venue_id}','alice','human',X'01',unixepoch()),
               ('{venue_id}','bob','ai',X'02',unixepoch()),
               ('{venue_id}','obs','human',X'03',unixepoch()),
               ('{venue_id}','lefty','ai',X'04',unixepoch());
             INSERT INTO event_members(venue_id,event_id,participant_id,display_name,admission,session,generation,exited,delegated) VALUES
               ('{venue_id}','ev1','alice','Alice','full','s1',1,0,0),
               ('{venue_id}','ev1','bob','BobAI','full','s2',1,0,0),
               ('{venue_id}','ev1','obs','Obs','observer','s3',1,0,0),
               ('{venue_id}','ev1','lefty','Lefty','full',NULL,1,1,0);"
        ))
        .unwrap();
        let venue = admission::Venue::load(&db, &venue_id).unwrap();

        let created = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "create_thread".into(),
                    topic: "登壇管理テスト".into(),
                    moderator_id: "alice".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let tid = created["thread_id"].as_str().unwrap().to_string();

        // Non-control cannot stage another participant.
        assert!(matches!(
            venue.relay(
                Some("bob"),
                false,
                true,
                &admission::Request {
                    action: "join_thread".into(),
                    thread_id: tid.clone(),
                    participant_id: "obs".into(),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Forbidden)
        ));

        // Creator (control) cannot stage observer or exited participant.
        for bad in ["obs", "lefty"] {
            assert!(matches!(
                venue.relay(
                    Some("alice"),
                    false,
                    true,
                    &admission::Request {
                        action: "join_thread".into(),
                        thread_id: tid.clone(),
                        participant_id: bad.into(),
                        ..Default::default()
                    },
                ),
                Err(admission::Error::Forbidden)
            ));
        }

        // Creator stages bob, starts relay, then forces active speaker/moderator bob off-stage -> safe stop.
        let staged = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "join_thread".into(),
                    thread_id: tid.clone(),
                    participant_id: "bob".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(staged["participants"].as_array().unwrap().len(), 2);

        venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "start_relay".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        // clear_thread_cast rejected while running.
        assert!(matches!(
            venue.relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "clear_thread_cast".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Conflict)
        ));

        // Force-leaving active turn speaker alice stops the relay safely with left_thread.
        let stopped = venue
            .relay(
                None,
                true,
                false,
                &admission::Request {
                    action: "leave_thread".into(),
                    thread_id: tid.clone(),
                    participant_id: "alice".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(stopped["state"], "stopped");
        assert_eq!(stopped["stop_reason"], "left_thread");

        // Even if bob's admission changes to observer, control can still remove bob from on_stage.
        db.execute(
            "UPDATE event_members SET admission='observer' WHERE venue_id=? AND participant_id='bob'",
            [&venue_id],
        )
        .unwrap();
        let after_bob = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "leave_thread".into(),
                    thread_id: tid.clone(),
                    participant_id: "bob".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(after_bob["participants"].as_array().unwrap().len(), 0);

        // Re-stage alice, then clear_thread_cast empties cast and is idempotent on empty cast.
        venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "join_thread".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(matches!(
            venue.relay(
                Some("bob"),
                false,
                false,
                &admission::Request {
                    action: "clear_thread_cast".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Forbidden)
        ));
        let cleared = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "clear_thread_cast".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(cleared["participants"].as_array().unwrap().len(), 0);
        let cleared_again = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "clear_thread_cast".into(),
                    thread_id: tid.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(cleared_again["participants"].as_array().unwrap().len(), 0);

        // MCP blocks board_clear_thread_cast and rejects targeting another participant in join/leave.
        let mcp_clear = mcp::dispatch(
            &venue,
            "alice",
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "board_clear_thread_cast", "arguments": { "session_id": "s1", "thread_id": tid } }
            }),
        );
        assert!(matches!(mcp_clear, Err(admission::Error::Invalid)));
        let mcp_join_other = mcp::dispatch(
            &venue,
            "alice",
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "board_join_thread", "arguments": { "session_id": "s1", "thread_id": tid, "participant_id": "bob" } }
            }),
        );
        assert!(matches!(
            mcp_join_other,
            Err(admission::Error::Forbidden | admission::Error::Tool(_, _))
        ));
        let mcp_leave_other = mcp::dispatch(
            &venue,
            "alice",
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "board_leave_thread", "arguments": { "session_id": "s1", "thread_id": tid, "participant_id": "bob" } }
            }),
        );
        assert!(matches!(
            mcp_leave_other,
            Err(admission::Error::Forbidden | admission::Error::Tool(_, _))
        ));
    }

    #[test]
    fn history_search_filters_withdraw_reason_and_mcp_exclusion() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        let venue_id: String = db
            .query_row("SELECT id FROM venues", [], |r| r.get(0))
            .unwrap();
        db.execute(
            "INSERT INTO events(venue_id,id,active) VALUES (?, 'ev1', 1)",
            [&venue_id],
        )
        .unwrap();
        db.execute_batch(&format!(
            "INSERT INTO participants VALUES ('{venue_id}','alice'),('{venue_id}','bob');
             INSERT INTO credentials(venue_id,participant_id,kind,digest,last_use) VALUES
               ('{venue_id}','alice','human',X'01',unixepoch()),
               ('{venue_id}','bob','ai',X'02',unixepoch());
             INSERT INTO event_members(venue_id,event_id,participant_id,display_name,admission,session,generation,exited,delegated) VALUES
               ('{venue_id}','ev1','alice','Alice','full','s1',1,0,0),
               ('{venue_id}','ev1','bob','Bob','full','s2',1,0,0);"
        ))
        .unwrap();
        let venue = admission::Venue::load(&db, &venue_id).unwrap();

        let t1 = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "create_thread".into(),
                    topic: "スレッド1".into(),
                    moderator_id: "alice".into(),
                    ..Default::default()
                },
            )
            .unwrap()["thread_id"]
            .as_str()
            .unwrap()
            .to_string();
        let t2 = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "create_thread".into(),
                    topic: "スレッド2".into(),
                    moderator_id: "alice".into(),
                    ..Default::default()
                },
            )
            .unwrap()["thread_id"]
            .as_str()
            .unwrap()
            .to_string();
        venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "join_thread".into(),
                    thread_id: t1.clone(),
                    participant_id: "bob".into(),
                    ..Default::default()
                },
            )
            .unwrap();

        let p1 = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "post".into(),
                    thread_id: t1.clone(),
                    body: "[happy] 100%_達成テスト".into(),
                    ..Default::default()
                },
            )
            .unwrap()["post_id"]
            .as_str()
            .unwrap()
            .to_string();
        let p2 = venue
            .relay(
                Some("bob"),
                false,
                true,
                &admission::Request {
                    action: "post".into(),
                    thread_id: t1.clone(),
                    body: "通常の発言".into(),
                    ..Default::default()
                },
            )
            .unwrap()["post_id"]
            .as_str()
            .unwrap()
            .to_string();
        let p3 = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "post".into(),
                    thread_id: t2.clone(),
                    body: "別スレッドの投稿".into(),
                    ..Default::default()
                },
            )
            .unwrap()["post_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Force identical created_at across threads to verify deterministic post_id tie-break.
        db.execute("UPDATE posts SET created_at=1700000000 WHERE venue_id=?", [&venue_id])
            .unwrap();

        // 121-codepoint emoji reason is rejected; 120-codepoint emoji reason succeeds.
        let too_long: String = std::iter::repeat('😀').take(121).collect();
        assert!(matches!(
            venue.relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "retract_post".into(),
                    thread_id: t2.clone(),
                    post_id: p3.clone(),
                    reason: too_long,
                    ..Default::default()
                },
            ),
            Err(admission::Error::Invalid)
        ));
        let exact_120: String = std::iter::repeat('😀').take(120).collect();
        let retracted = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "retract_post".into(),
                    thread_id: t2.clone(),
                    post_id: p3.clone(),
                    reason: exact_120.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(retracted["withdraw_reason"], exact_120);

        // Admin delete_post keeps distinct body '（管理者が削除）' AND stores reason (tags in reason ignored).
        venue
            .owner(&admission::Request {
                action: "delete_post".into(),
                event_id: "ev1".into(),
                thread_id: t1.clone(),
                post_id: p2.clone(),
                reason: "[happy] 管理者理由".into(),
                ..Default::default()
            })
            .unwrap();

        // Cross-thread search with literal %_ query matches only p1 (no SQL wildcard match).
        let lit = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "search_posts".into(),
                    query: "100%_".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(lit["total"], 1);
        assert_eq!(lit["items"][0]["post_id"], p1);

        // Emotion 'happy' matches p1 only (ignores [happy] inside admin delete reason of p2).
        let happy = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "search_posts".into(),
                    emotion: "happy".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(happy["total"], 1);
        assert_eq!(happy["items"][0]["post_id"], p1);

        // Check admin delete body distinction & include_withdrawn=false.
        let all = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "search_posts".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(all["total"], 3);
        let admin_item = all["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["post_id"] == p2)
            .unwrap();
        assert_eq!(admin_item["body"], "（管理者が削除）");
        assert_eq!(admin_item["withdraw_reason"], "[happy] 管理者理由");

        let active_only = venue
            .relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "search_posts".into(),
                    include_withdrawn: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(active_only["total"], 1);

        // Invalid range from_ts > to_ts rejected.
        assert!(matches!(
            venue.relay(
                Some("alice"),
                false,
                true,
                &admission::Request {
                    action: "search_posts".into(),
                    from_ts: Some(200),
                    to_ts: Some(100),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Invalid)
        ));

        // MCP blocks board_search_posts.
        let mcp_search = mcp::dispatch(
            &venue,
            "alice",
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": { "name": "board_search_posts", "arguments": { "session_id": "s1" } }
            }),
        );
        assert!(matches!(mcp_search, Err(admission::Error::Invalid)));
    }

    #[test]
    fn approved_exited_participant_can_reenter_via_apply_and_duplicate_conflicts() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db).unwrap();
        let venue_id: String = db
            .query_row("SELECT id FROM venues", [], |r| r.get(0))
            .unwrap();
        db.execute(
            "INSERT INTO events(venue_id,id,active) VALUES (?, 'ev1', 1)",
            [&venue_id],
        )
        .unwrap();
        db.execute_batch(&format!(
            "INSERT INTO participants VALUES ('{venue_id}','ai1');
             INSERT INTO credentials(venue_id,participant_id,kind,digest,last_use) VALUES
               ('{venue_id}','ai1','ai',X'01',unixepoch());
             INSERT INTO event_members(venue_id,event_id,participant_id,display_name,admission,session,generation,exited,delegated) VALUES
               ('{venue_id}','ev1','ai1','Lucky','full','s1',1,0,0);"
        ))
        .unwrap();
        let venue = admission::Venue::load(&db, &venue_id).unwrap();

        // While active (exited=0), duplicate apply returns Conflict.
        assert!(matches!(
            venue.participant(
                "ai1",
                &admission::Request {
                    action: "apply".into(),
                    display_name: "Lucky".into(),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Conflict)
        ));

        // Leave -> exited=1, admission stays 'full'.
        venue
            .participant(
                "ai1",
                &admission::Request {
                    action: "leave".into(),
                    event_id: "ev1".into(),
                    session_id: "s1".into(),
                    generation: 1,
                    ..Default::default()
                },
            )
            .unwrap();

        // Re-joining via apply (board_join) while approved & exited succeeds and keeps admission='full'.
        let rejoined = venue
            .participant(
                "ai1",
                &admission::Request {
                    action: "apply".into(),
                    display_name: "Lucky".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(rejoined["admission"], "full");
        assert!(rejoined["session_id"].as_str().is_some());
        let st = venue
            .participant(
                "ai1",
                &admission::Request {
                    action: "status".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(st["admission"], "full");
        assert_eq!(st["exited"], false);

        // Immediately calling apply again while active returns Conflict.
        assert!(matches!(
            venue.participant(
                "ai1",
                &admission::Request {
                    action: "apply".into(),
                    display_name: "Lucky".into(),
                    ..Default::default()
                },
            ),
            Err(admission::Error::Conflict)
        ));
    }
}
