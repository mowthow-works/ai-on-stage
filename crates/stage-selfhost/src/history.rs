use crate::admission::{secret, Error::*, Request, Result, Venue};
use rusqlite::params;
use serde_json::{json, Value};

impl Venue<'_> {
    // Only the authenticated server owner can reach this method. Delegated
    // managers share relay controls but do not inherit deletion rights.
    pub(super) fn delete_record(&self, r: &Request) -> Result<Value> {
        match r.action.as_str() {
            "delete_post" => {
                // Preserve numbering and idempotency, including late turn retries.
                let n = self.db.execute(
                    "UPDATE posts SET withdrawn=1, body='（管理者が削除）'
                    WHERE venue_id=? AND thread_id=? AND post_id=? AND withdrawn=0",
                    params![self.id, r.thread_id, r.post_id],
                )?;
                if n != 1 {
                    return Err(Invalid);
                }
                self.db.execute(
                    "DELETE FROM playback WHERE venue_id=? AND post_id=?",
                    params![self.id, r.post_id],
                )?;
            }
            "delete_thread" => {
                let archived: bool = self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM threads WHERE venue_id=? AND id=? AND archived)",
                    params![self.id, r.thread_id],
                    |row| row.get(0),
                )?;
                if !archived {
                    return Err(Conflict);
                }
                for table in [
                    "playback",
                    "turns",
                    "posts",
                    "thread_log",
                    "cast_members",
                    "venue_changes",
                ] {
                    self.db.execute(
                        &format!("DELETE FROM {table} WHERE venue_id=? AND thread_id=?"),
                        params![self.id, r.thread_id],
                    )?;
                }
                self.db.execute(
                    "DELETE FROM threads WHERE venue_id=? AND id=?",
                    params![self.id, r.thread_id],
                )?;
                self.db.execute(
                    "INSERT INTO emit_change VALUES (?,'thread_deleted',?,NULL,NULL)",
                    params![self.id, r.thread_id],
                )?;
            }
            "delete_venue" => {
                if self.event.is_some() || r.invite != self.invite()? {
                    return Err(Conflict);
                }
                // A single-venue server keeps its empty slot and sequence counter.
                for table in [
                    "playback",
                    "sprites",
                    "turns",
                    "posts",
                    "thread_log",
                    "cast_members",
                    "threads",
                    "event_members",
                    "credentials",
                    "participants",
                    "events",
                    "venue_changes",
                ] {
                    self.db
                        .execute(&format!("DELETE FROM {table} WHERE venue_id=?"), [self.id])?;
                }
                self.db.execute("UPDATE admission_settings SET invite=?,ttl_days=30,turn_seconds=300 WHERE venue_id=?",params![secret(),self.id])?;
            }
            _ => return Err(Forbidden),
        }
        Ok(json!({"deleted":true}))
    }
}
