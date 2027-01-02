use crate::admission::{Error::*, Request, Result, Venue};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use stage_core::pushed_audio::*;
use stage_participants::avatar_cache::*;
use uuid::Uuid;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
const LEAD: i64 = 550;

fn audio(raw: &[PushedAudioSegment]) -> Result<(Vec<u8>, String, i64)> {
    let mut bytes = Vec::new();
    let mut duration = 0;
    let mut segments = vec![];
    for s in validate_pushed_audio_segments(raw).map_err(|_| Invalid)? {
        let part = decode_base64_bounded_wav(&s.wav_base64, MAX_PUSHED_WAV_TOTAL_BYTES)
            .map_err(|_| Invalid)?;
        let ms = inspect_wav_bytes(&part).map_err(|_| Invalid)?.duration_ms as i64;
        segments.push(json!({"length":part.len(),"emotion":s.emotion,"ms":ms}));
        duration += ms;
        bytes.extend(part);
    }
    Ok((bytes, json!(segments).to_string(), duration))
}

impl Venue<'_> {
    pub fn set_revision(&self, p: &str, rev: Option<&str>) -> Result<()> {
        if rev.is_some_and(|s| s.trim().is_empty() || s.len() > 64) {
            return Err(Invalid);
        }
        self.db.execute("UPDATE event_members SET avatar_revision=? WHERE venue_id=? AND event_id=? AND participant_id=?",
            params![rev,self.id,self.event,p])?;
        self.db.execute("DELETE FROM sprites WHERE venue_id=? AND event_id=? AND participant_id=? AND revision IS NOT ?",
            params![self.id,self.event,p,rev])?;
        Ok(())
    }
    pub fn avatar_needed(&self, p: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT avatar_revision IS NOT NULL AND NOT EXISTS(
            SELECT 1 FROM sprites WHERE venue_id=?1 AND event_id=?2 AND participant_id=?3)
            FROM event_members WHERE venue_id=?1 AND event_id=?2 AND participant_id=?3",
            params![self.id, self.event, p],
            |row| row.get(0),
        )?)
    }
    pub fn upload_avatar(&self, p: &str, r: &Request) -> Result<Value> {
        if !r.participant_id.is_empty() && r.participant_id != p {
            return Err(Forbidden);
        }
        if r.sprites.is_empty()
            || r.sprites.len() > MAX_AVATAR_FRAMES_PER_PARTICIPANT
            || r.revision.trim().is_empty()
            || r.revision.len() > 64
        {
            return Err(Invalid);
        }
        let rev: Option<String> = self.db.query_row(
            "SELECT avatar_revision FROM event_members
            WHERE venue_id=? AND event_id=? AND participant_id=?",
            params![self.id, self.event, p],
            |row| row.get(0),
        )?;
        if rev.as_ref().is_some_and(|x| x != &r.revision) {
            return Err(Forbidden);
        }
        if rev.is_none() {
            self.set_revision(p, Some(&r.revision))?
        }
        let cached = !self.avatar_needed(p)?;
        let mut keys = std::collections::HashSet::new();
        for sprite in &r.sprites {
            let emotion = normalize_emotion_key(&sprite.emotion).map_err(|_| Invalid)?;
            let mouth = normalize_mouth_key(&sprite.mouth).map_err(|_| Invalid)?;
            if !keys.insert((emotion.clone(), mouth)) {
                return Err(Invalid);
            }
            let bytes = decode_base64_bounded(&sprite.data_base64, MAX_AVATAR_BYTES)
                .map_err(|_| Invalid)?;
            let meta = inspect_image_header(&bytes).map_err(|_| Invalid)?;
            if cached {
                let same:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM sprites WHERE venue_id=? AND event_id=? AND participant_id=? AND emotion=? AND mouth=? AND data=?)",
                    params![self.id,self.event,p,emotion,mouth,bytes],|row|row.get(0))?;
                if !same {
                    return Err(Forbidden);
                }
            } else {
                self.db.execute(
                    "INSERT INTO sprites VALUES (?,?,?,?,?,?,?,?,?)",
                    params![
                        Uuid::new_v4().to_string(),
                        self.id,
                        self.event,
                        p,
                        r.revision,
                        emotion,
                        mouth,
                        meta.mime,
                        bytes
                    ],
                )?;
            }
        }
        if !cached {
            self.db.execute(
                "INSERT INTO emit_change VALUES (?,'avatar',NULL,?,NULL)",
                params![self.id, p],
            )?;
        }
        Ok(
            json!({"participant_id":p,"sprite_count":keys.len(),"has_avatar_sprites":true,"revision":r.revision}),
        )
    }

    pub fn queue_audio(&self, p: &str, r: &Request) -> Result<Option<Value>> {
        if r.promoting.is_some() {
            return Ok(None);
        }
        if !r.participant_id.is_empty() && r.participant_id != p {
            return Err(Forbidden);
        }
        let plain = r.audio_segments.is_none() && r.turn_id.is_empty();
        let pending:Option<(String,String)>=self.db.query_row(
            "SELECT id,pending FROM playback WHERE venue_id=? AND thread_id=? AND pending IS NOT NULL",
            params![self.id,r.thread_id],|row|Ok((row.get(0)?,row.get(1)?))).optional()?;
        if let Some((id, raw)) = pending {
            let old: Value = serde_json::from_str(&raw).map_err(|_| Database)?;
            if old["participant_id"] == p
                && old["body"] == r.body
                && ((!r.turn_id.is_empty() && old["turn_id"] == r.turn_id)
                    || (r.idempotency_key.is_some()
                        && old["idempotency_key"] == json!(r.idempotency_key)))
            {
                return Ok(Some(json!({"pending":true,"audio_id":id})));
            }
            if !plain
                || (old["participant_id"] == p
                    && r.idempotency_key.is_some()
                    && old["idempotency_key"] == json!(r.idempotency_key))
            {
                return Err(Conflict);
            }
        }
        if plain {
            return Ok(None);
        }
        let wait_for_speech: bool = self
            .db
            .query_row(
                "SELECT wait_for_speech FROM threads WHERE venue_id=? AND id=?",
                params![self.id, r.thread_id],
                |row| row.get(0),
            )
            .unwrap_or(true);
        if !wait_for_speech {
            return Ok(None);
        }
        let end: Option<i64> = self.db.query_row(
            "SELECT max(start_ms+duration_ms) FROM active_playback WHERE venue_id=? AND thread_id=?",
            params![self.id, r.thread_id],
            |row| row.get(0),
        )?;
        let Some(end) = end.filter(|t| *t > now_ms() + LEAD) else {
            return Ok(None);
        };
        let (bytes, segments, duration) = match &r.audio_segments {
            Some(raw) => audio(raw)?,
            None => (vec![], "[]".into(), 0),
        };
        // Acceptance ends the response deadline. Keep the turn for promotion and cancellation.
        if !r.turn_id.is_empty() {
            self.db.execute(
                "UPDATE turns SET deadline=NULL WHERE turn_id=?",
                [&r.turn_id],
            )?;
        }
        let id = Uuid::new_v4().to_string();
        let pending = json!({"action":"post","participant_id":p,"thread_id":r.thread_id,"turn_id":r.turn_id,
            "relay_action":r.relay_action,"next_speaker":r.next_speaker,"body":r.body,"idempotency_key":r.idempotency_key});
        self.db.execute(
            "INSERT INTO playback VALUES (?,?,?,?,?,NULL,?,?,?,?,?,?)",
            params![
                id,
                self.id,
                self.event,
                r.thread_id,
                p,
                end,
                duration,
                segments,
                bytes,
                pending.to_string(),
                self.now + 600
            ],
        )?;
        self.db.execute(
            "INSERT INTO emit_change VALUES (?,'prefetch',?,NULL,?)",
            params![self.id, r.thread_id, id],
        )?;
        Ok(Some(json!({"pending":true,"audio_id":id})))
    }
    pub fn attach_audio(&self, p: &str, r: &Request, post: &str) -> Result<Option<String>> {
        if let Some(id) = &r.promoting {
            self.db.execute(
                "UPDATE playback SET pending=NULL,post_id=?,expires=?,start_ms=max(start_ms,?)
                WHERE id=? AND venue_id=? AND event_id=?",
                params![
                    post,
                    self.now + 600,
                    now_ms() + 150,
                    id,
                    self.id,
                    self.event
                ],
            )?;
            return Ok(Some(id.clone()));
        }
        let Some(raw) = &r.audio_segments else {
            return Ok(None);
        };
        let (bytes, segments, duration) = audio(raw)?;
        let prev_end: Option<i64> = self.db.query_row(
            "SELECT max(start_ms+duration_ms) FROM active_playback
             WHERE venue_id=? AND thread_id=? AND pending IS NULL",
            params![self.id, r.thread_id],
            |row| row.get(0),
        )?;
        let start_ms = (now_ms() + LEAD).max(prev_end.unwrap_or(0));
        let expires = ((start_ms + duration) / 1000).max(self.now) + 600;
        let id = Uuid::new_v4().to_string();
        self.db.execute(
            "INSERT INTO playback VALUES (?,?,?,?,?,?,?,?,?,?,NULL,?)",
            params![
                id,
                self.id,
                self.event,
                r.thread_id,
                p,
                post,
                start_ms,
                duration,
                segments,
                bytes,
                expires
            ],
        )?;
        Ok(Some(id))
    }

    pub fn promote(&self) -> Result<()> {
        let mut stmt = self.db.prepare(
            "SELECT id,participant_id,pending,thread_id FROM playback
            WHERE venue_id=? AND event_id=? AND pending IS NOT NULL AND start_ms<=?",
        )?;
        let due = stmt
            .query_map(params![self.id, self.event, now_ms() + LEAD], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, p, raw, thread) in due {
            let mut r: Request = serde_json::from_str(&raw).map_err(|_| Database)?;
            r.promoting = Some(id.clone());
            self.db.execute_batch("SAVEPOINT publish_audio")?;
            match self.relay(Some(&p), false, true, &r) {
                Ok(_) => self.db.execute_batch("RELEASE publish_audio")?,
                Err(Database) => return Err(Database),
                Err(_) => {
                    self.db
                        .execute_batch("ROLLBACK TO publish_audio; RELEASE publish_audio")?;
                    self.db.execute("DELETE FROM playback WHERE id=?", [id])?;
                    if !r.turn_id.is_empty() {
                        self.stop(&thread, "prefetch_invalid")?
                    }
                }
            }
        }
        Ok(())
    }

    pub fn playback(&self, id: &str) -> Result<Value> {
        let mut stmt = self.db.prepare(
            "SELECT id,participant_id,post_id,start_ms,duration_ms,segments
            FROM active_playback WHERE venue_id=? AND event_id=? AND thread_id=? AND start_ms+duration_ms>?
            ORDER BY start_ms",
        )?;
        let clips=stmt.query_map(params![self.id,self.event,id,now_ms()],|row|{
            let seg:String=row.get(5)?;
            Ok(json!({"id":row.get::<_,String>(0)?,"participant_id":row.get::<_,String>(1)?,
                "post_id":row.get::<_,Option<String>>(2)?,"start":row.get::<_,i64>(3)?,
                "duration":row.get::<_,i64>(4)?,"segments":serde_json::from_str::<Value>(&seg).unwrap_or_default()}))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!(clips))
    }
    pub fn avatars(&self) -> Result<Value> {
        let mut stmt = self.db.prepare(
            "SELECT id,participant_id,emotion,mouth FROM sprites
            JOIN event_members USING(venue_id,event_id,participant_id)
            WHERE admission IN ('full','observer') AND venue_id=? AND event_id=?",
        )?;
        let sprites = stmt
            .query_map(params![self.id, self.event], |r| {
                Ok(json!({
                    "id":r.get::<_,String>(0)?,"participant_id":r.get::<_,String>(1)?,
                    "emotion":r.get::<_,String>(2)?,"mouth":r.get::<_,String>(3)?
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!(sprites))
    }
}
