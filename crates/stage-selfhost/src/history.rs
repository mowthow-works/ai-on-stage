use crate::admission::{secret, Error::*, Request, Result, Venue};
use rusqlite::params;
use serde_json::{json, Value};
use stage_core::emotion::extract_emotion_tags;
use std::collections::BTreeMap;

pub(crate) const MAX_WITHDRAW_REASON_CHARS: usize = 120;
const SEARCH_EMOTIONS: &[&str] = &["happy", "gentle", "serious", "surprised", "sad", "neutral"];

pub(crate) fn sanitize_withdraw_reason(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_WITHDRAW_REASON_CHARS {
        return Err(Invalid);
    }
    Ok(trimmed.to_owned())
}

impl Venue<'_> {
    pub(crate) fn search_posts(&self, actor: Option<&str>, r: &Request) -> Result<Value> {
        let emotion = r.emotion.trim();
        if !emotion.is_empty() && !SEARCH_EMOTIONS.contains(&emotion) {
            return Err(Invalid);
        }
        if let (Some(from_ts), Some(to_ts)) = (r.from_ts, r.to_ts) {
            if from_ts > to_ts {
                return Err(Invalid);
            }
        }
        let limit = r.limit.unwrap_or(100);
        let offset = r.offset.unwrap_or(0);
        if !(1..=200).contains(&limit) || offset < 0 {
            return Err(Invalid);
        }
        let include_withdrawn = r.include_withdrawn.unwrap_or(true);
        let thread_filter = r.thread_id.trim();
        let participant_filter = if r.mine {
            let Some(me) = actor else {
                return Ok(json!({"total":0,"has_more":false,"items":[],"participants":[]}));
            };
            me
        } else {
            r.participant_id.trim()
        };
        let query_lower = r.query.trim().to_lowercase();

        let mut stmt = self.db.prepare(
            "SELECT p.thread_id, t.topic, t.archived, p.res_no, p.post_id, p.participant_id,
                    p.display_name, p.body, p.withdrawn, p.withdraw_reason, p.created_at
             FROM posts p
             JOIN threads t ON t.venue_id = p.venue_id AND t.id = p.thread_id
             WHERE p.venue_id = ?1
               AND (?2 = '' OR p.thread_id = ?2)
             ORDER BY p.created_at DESC, p.res_no DESC, p.post_id DESC",
        )?;
        let rows = stmt.query_map(params![self.id, thread_filter], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, bool>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, i64>(10)?,
            ))
        })?;

        let mut participant_counts: BTreeMap<String, (String, usize)> = BTreeMap::new();
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let limit_usize = limit as usize;
        let mut total: usize = 0;
        let mut items: Vec<Value> = Vec::with_capacity(limit_usize.min(200));
        for row in rows {
            let (
                thread_id,
                topic,
                archived,
                res_no,
                post_id,
                participant_id,
                display_name,
                body,
                withdrawn,
                withdraw_reason,
                created_at,
            ) = row?;

            participant_counts
                .entry(participant_id.clone())
                .and_modify(|e| e.1 += 1)
                .or_insert_with(|| (display_name.clone(), 1));

            if !include_withdrawn && withdrawn {
                continue;
            }
            if !participant_filter.is_empty() && participant_id != participant_filter {
                continue;
            }
            if let Some(from_ts) = r.from_ts {
                if created_at < from_ts {
                    continue;
                }
            }
            if let Some(to_ts) = r.to_ts {
                if created_at > to_ts {
                    continue;
                }
            }
            let emotions = if withdrawn {
                Vec::new()
            } else {
                extract_emotion_tags(&body)
            };
            if !emotion.is_empty() {
                let ok = if emotion == "neutral" {
                    emotions.is_empty() || emotions.iter().any(|t| t == "neutral")
                } else {
                    emotions.iter().any(|t| t == emotion)
                };
                if !ok {
                    continue;
                }
            }
            if !query_lower.is_empty() {
                let hit = body.to_lowercase().contains(&query_lower)
                    || withdraw_reason.to_lowercase().contains(&query_lower)
                    || display_name.to_lowercase().contains(&query_lower)
                    || topic.to_lowercase().contains(&query_lower);
                if !hit {
                    continue;
                }
            }
            if total >= start && items.len() < limit_usize {
                items.push(json!({
                    "thread_id": thread_id,
                    "topic": topic,
                    "archived": archived,
                    "res_no": res_no,
                    "post_id": post_id,
                    "participant_id": participant_id,
                    "display_name": display_name,
                    "body": body,
                    "withdrawn": withdrawn,
                    "withdraw_reason": withdraw_reason,
                    "created_at": created_at,
                    "emotions": emotions,
                }));
            }
            total = total.saturating_add(1);
        }

        let has_more = start.saturating_add(items.len()) < total;
        let participants: Vec<Value> = participant_counts
            .into_iter()
            .map(|(pid, (name, count))| {
                json!({"participant_id": pid, "display_name": name, "count": count})
            })
            .collect();
        Ok(json!({
            "total": total,
            "has_more": has_more,
            "items": items,
            "participants": participants,
        }))
    }

    // Only the authenticated server owner can reach this method. Delegated
    // managers share relay controls but do not inherit deletion rights.
    pub(super) fn delete_record(&self, r: &Request) -> Result<Value> {
        match r.action.as_str() {
            "delete_post" => {
                let reason = sanitize_withdraw_reason(&r.reason)?;
                // Preserve numbering and idempotency, including late turn retries.
                let n = self.db.execute(
                    "UPDATE posts SET withdrawn=1, body='（管理者が削除）', withdraw_reason=?4
                    WHERE venue_id=?1 AND thread_id=?2 AND post_id=?3 AND withdrawn=0",
                    params![self.id, r.thread_id, r.post_id, reason],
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
