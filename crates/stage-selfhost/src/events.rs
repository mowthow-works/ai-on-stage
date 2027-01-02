//! Browser-only change feed. A journal entry never contains post text or credentials.
use crate::admission::{Error::*, Request, Result, Venue};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use stage_core::emotion::strip_emotion_tags_for_speech;

fn add_speech_text(post: &mut Value) {
    let speech_text = if post["withdrawn"].as_bool() == Some(false) {
        strip_emotion_tags_for_speech(post["body"].as_str().unwrap_or_default())
    } else {
        String::new()
    };
    post["speech_text"] = Value::String(speech_text);
}

pub fn head(db: &Connection, id: &str) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT venue_seq FROM admission_settings WHERE venue_id=?",
        [id],
        |r| r.get(0),
    )
}

pub fn maintain(db: &Connection, id: &str) -> rusqlite::Result<()> {
    crate::relay::expire(db, id)?;
    db.execute(
        "UPDATE event_members SET online=0
        WHERE venue_id=? AND online=1 AND seen<=unixepoch()-30",
        [id],
    )?;
    db.execute(
        "DELETE FROM venue_changes WHERE created_at<=unixepoch()-86400",
        [],
    )?;
    db.execute(
        "DELETE FROM recording_leases WHERE expires_at<=unixepoch()",
        [],
    )?;
    Ok(())
}

#[derive(Clone)]
pub struct Subscription {
    pub token: String,
    pub req: Request,
    pub admin: bool,
}
struct Access {
    participant: Option<String>,
    manager: bool,
    full: bool,
}

pub enum Delivery {
    Change(i64, Value),
    Reset,
    Wait,
}

impl Subscription {
    pub fn media(&self, v: &Venue, id: &str, offset: i64) -> Result<(String, Vec<u8>)> {
        self.access(v)?;
        v.db.query_row(
            "SELECT mime,substr(data,?1,65536) FROM sprites
            JOIN event_members USING(venue_id,event_id,participant_id)
            WHERE admission IN ('full','observer') AND id=?2 AND venue_id=?3 AND event_id=?4
            UNION ALL SELECT 'application/octet-stream',substr(data,?1,65536) FROM active_playback
            WHERE id=?2 AND venue_id=?3 AND event_id=?4 AND thread_id=?5 AND expires>?6",
            params![offset + 1, id, v.id, v.event, self.req.thread_id, v.now],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(Forbidden)
    }
    fn access(&self, v: &Venue) -> Result<Access> {
        let r = &self.req;
        if v.event()? != r.event_id {
            return Err(Stale);
        }
        if self.admin {
            let valid: bool = v.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM admins WHERE digest=? AND expires>?)",
                params![crate::admission::hash(&self.token), v.now],
                |row| row.get(0),
            )?;
            if !valid {
                return Err(Unauthorized);
            }
            return Ok(Access {
                participant: None,
                manager: true,
                full: false,
            });
        }
        let p = v.identify(&self.token, "human")?;
        let (manager, full) =
            v.db.query_row(
                "SELECT delegated,admission='full' FROM event_members
             WHERE venue_id=? AND event_id=? AND participant_id=? AND session=?
             AND generation=? AND exited=0 AND admission IN ('full','observer')",
                params![v.id, v.event, p, r.session_id, r.generation],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Stale)?;
        Ok(Access {
            participant: Some(p),
            manager,
            full,
        })
    }

    pub fn connect(&self, v: &Venue, snapshot: bool) -> Result<Value> {
        let access = self.access(v)?;
        let r = &self.req;
        if !r.thread_id.is_empty()
            && !v.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM threads WHERE venue_id=? AND id=?)",
                params![v.id, r.thread_id],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Err(Invalid);
        }
        if let Some(p) = &access.participant {
            v.touch(p)?
        }
        if !snapshot {
            return Ok(Value::Null);
        }
        let mut query = Request {
            action: "list_threads".into(),
            event_id: r.event_id.clone(),
            ..Default::default()
        };
        let mut data = v.relay(
            access.participant.as_deref(),
            access.manager,
            access.full,
            &query,
        )?;
        if !r.thread_id.is_empty() {
            query.action = "read_thread".into();
            query.thread_id = r.thread_id.clone();
            // Keep initial reads bounded and include the most recent page.
            let last: i64 = v.db.query_row(
                "SELECT res_no FROM threads WHERE venue_id=? AND id=?",
                params![v.id, r.thread_id],
                |row| row.get(0),
            )?;
            query.after_res_no = Some((last - 100).max(0));
            let mut stage = v.relay(
                access.participant.as_deref(),
                access.manager,
                access.full,
                &query,
            )?;
            if let Some(posts) = stage["posts"].as_array_mut() {
                for post in posts {
                    add_speech_text(post);
                }
            }
            data["stage"] = stage;
        }
        let mut members = v.db.prepare(
            "SELECT participant_id,display_name,admission,online,exited,kind,delegated,
                    (admission='full' AND NOT exited AND session IS NOT NULL
                     AND digest IS NOT NULL AND last_use>?)
            FROM event_members JOIN credentials USING(venue_id,participant_id)
            WHERE venue_id=? AND event_id=? AND admission IN ('full','observer')",
        )?;
        let visible=members.query_map(params![v.now-v.ttl,v.id,v.event],|row|Ok(json!({
            "participant_id":row.get::<_,String>(0)?,"display_name":row.get::<_,String>(1)?,
            "admission":row.get::<_,String>(2)?,"online":row.get::<_,bool>(3)?,"exited":row.get::<_,bool>(4)?,
            "kind":row.get::<_,String>(5)?,"delegated":row.get::<_,bool>(6)?,"can_stage":row.get::<_,bool>(7)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        data["members"] = json!(visible);
        data["manager"] = json!(access.manager);
        if access.manager {
            query.action = "list".into();
            data["management"] = v.owner(&query)?;
        }
        data["venue_seq"] = json!(head(v.db, v.id)?);
        data["avatars"] = v.avatars()?;
        data["playback"] = v.playback(&r.thread_id)?;
        data["server_ms"] = json!(crate::media::now_ms());
        data["venue_id"] = json!(v.id);
        data["event_id"] = json!(v.event);
        data["my_turn"] = match (access.participant.as_deref(), access.full) {
            (Some(p), true) => v.my_turn(p, &r.thread_id)?,
            _ => Value::Null,
        };
        Ok(data)
    }

    pub fn next(&self, v: &Venue, cursor: i64) -> Result<Delivery> {
        let access = self.access(v)?;
        let high = head(v.db, v.id)?;
        if cursor < 0 || cursor > high {
            return Ok(Delivery::Reset);
        }
        if cursor == high {
            return Ok(Delivery::Wait);
        }
        let mut stmt = v.db.prepare(
            "SELECT venue_seq,kind,thread_id,participant_id,ref FROM venue_changes
             WHERE venue_id=? AND venue_seq>? AND created_at>unixepoch()-86400
             ORDER BY venue_seq LIMIT 128",
        )?;
        let mut rows = stmt.query(params![v.id, cursor])?;
        let mut scanned = cursor;
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            if seq != scanned + 1 {
                return Ok(Delivery::Reset);
            }
            scanned = seq;
            let kind: String = row.get(1)?;
            let thread: Option<String> = row.get(2)?;
            let participant: Option<String> = row.get(3)?;
            let reference: Option<String> = row.get(4)?;
            let lobby = self.req.thread_id.is_empty();
            if matches!(kind.as_str(), "turn_assigned" | "turn_cleared") {
                let is_target = access.full
                    && access.participant.is_some()
                    && access.participant.as_deref() == participant.as_deref();
                if !is_target {
                    continue;
                }
                if kind == "turn_assigned" {
                    let alive: bool = v.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM turns WHERE venue_id=? AND event_id=? AND turn_id=? AND speaker=? AND (deadline IS NULL OR deadline>unixepoch()))",
                        params![v.id, v.event, reference, participant],
                        |r| r.get(0),
                    )?;
                    if !alive {
                        continue;
                    }
                }
                return Ok(Delivery::Change(
                    seq,
                    json!({"kind":kind,"thread_id":thread,"participant_id":participant,"turn_id":reference}),
                ));
            }
            if lobby && matches!(kind.as_str(), "prefetch" | "discard" | "scene" | "recording_changed" | "thread_settings") {
                continue;
            }
            if kind == "application" && !access.manager {
                continue;
            }
            if let Some(id) = &thread {
                let other = !lobby && id != &self.req.thread_id;
                if kind == "recording_changed" && (lobby || other) {
                    continue;
                }
                if other
                    && !self.req.thread_summaries
                    && !matches!(kind.as_str(), "thread_created" | "closed")
                {
                    continue;
                }
                if matches!(kind.as_str(), "posted" | "withdrawn") {
                    if lobby || other {
                        let (count, updated): (i64, i64) = v.db.query_row(
                            "SELECT res_no,updated_at
                             FROM threads WHERE venue_id=?1 AND id=?2",
                            params![v.id, id],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )?;
                        return Ok(Delivery::Change(
                            seq,
                            json!({"kind":"summary","thread_id":id,
                            "count":count,"updated_at":updated}),
                        ));
                    }
                    let post=v.db.query_row(
                        "SELECT res_no,participant_id,display_name,body,withdrawn,withdraw_reason,created_at
                         FROM posts WHERE venue_id=? AND thread_id=? AND post_id=?",
                        params![v.id,id,reference],|r|Ok(json!({
                            "post_id":reference,"res_no":r.get::<_,i64>(0)?,"participant_id":r.get::<_,String>(1)?,
                            "display_name":r.get::<_,String>(2)?,"body":r.get::<_,String>(3)?,
                            "withdrawn":r.get::<_,bool>(4)?,"withdraw_reason":r.get::<_,String>(5)?,
                            "created_at":r.get::<_,i64>(6)?
                        }))).optional()?;
                    let Some(mut post) = post else {
                        return Ok(Delivery::Reset);
                    };
                    add_speech_text(&mut post);
                    return Ok(Delivery::Change(
                        seq,
                        json!({"kind":kind,"thread_id":id,"post":post,"playback":v.playback(id)?,
                            "server_ms":crate::media::now_ms()}),
                    ));
                }
                // An adjacent stage needs fresh sidebar metadata, never the
                // other thread's cast changes, playback or message bodies.
                if other && self.req.thread_summaries {
                    if matches!(kind.as_str(), "prefetch" | "discard" | "scene" | "thread_settings") {
                        continue;
                    }
                    return Ok(Delivery::Change(
                        seq,
                        json!({"kind":"thread_changed","thread_id":id}),
                    ));
                }
            }
            return Ok(Delivery::Change(
                seq,
                json!({"kind":kind,"thread_id":thread,
                "participant_id":participant,"seq":reference}),
            ));
        }
        if scanned == cursor {
            return Ok(Delivery::Reset);
        }
        Ok(Delivery::Change(scanned, json!({"kind":"checkpoint"})))
    }
}
