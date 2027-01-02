use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use stage_participants::{sanitize_display_name, MAX_DISPLAY_NAME_CHARS};
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, Error>;
pub const NOTICE:&str="この会場では過去の開催分も含めて会話履歴を閲覧できます。あなたの発言も今後承認される参加者に公開されます。撤回後も、既に取得された内容や保存済みの HTML・録画は回収できません。";
#[derive(Debug)]
pub enum Error {
    Invalid,
    Unauthorized,
    Forbidden,
    Conflict,
    Closed,
    Stale,
    Database,
    Tool(&'static str, &'static str),
}
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Database
    }
}
use Error::*;

pub fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
pub fn hash(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Request {
    pub action: String,
    pub password: String,
    pub invite: String,
    pub display_name: String,
    pub message: String,
    pub reason: String,
    pub participant_id: String,
    pub session_id: String,
    pub event_id: String,
    pub generation: i64,
    pub days: i64,
    pub thread_id: String,
    pub moderator_id: String,
    pub topic: String,
    pub memo: String,
    pub body: String,
    pub turn_id: String,
    pub next_speaker: Option<String>,
    pub relay_action: Option<String>,
    pub idempotency_key: Option<String>,
    pub wait_seconds: Option<u64>,
    pub turn_seconds: i64,
    pub after_res_no: Option<i64>,
    pub post_id: String,
    pub res_no: Option<i64>,
    pub venue_seq: Option<i64>,
    pub thread_summaries: bool,
    pub avatar_revision: Option<String>,
    pub revision: String,
    pub sprites: Vec<stage_participants::avatar_cache::AvatarSpriteInput>,
    pub audio_segments: Option<Vec<stage_core::pushed_audio::PushedAudioSegment>>,
    pub scene: Option<Value>,
    pub expected_scene_revision: Option<i64>,
    pub recording_id: String,
    pub start_immediately: bool,
    pub max_rounds: Option<i64>,
    pub wait_for_speech: Option<bool>,
    pub relay_prompt: Option<String>,
    pub query: String,
    pub emotion: String,
    pub mine: bool,
    pub include_withdrawn: Option<bool>,
    pub from_ts: Option<i64>,
    pub to_ts: Option<i64>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    #[serde(skip)]
    pub promoting: Option<String>,
}

pub struct Venue<'a> {
    pub db: &'a Connection,
    pub id: &'a str,
    pub event: Option<String>,
    pub now: i64,
    pub ttl: i64,
}

struct Member {
    name: String,
    state: String,
    reason: Option<String>,
    generation: i64,
    exited: bool,
    delegated: bool,
    session: Option<String>,
}
impl Member {
    fn approved(&self) -> bool {
        matches!(self.state.as_str(), "full" | "observer")
    }
    fn check(&self, req: &Request) -> Result<()> {
        if self.exited || self.session.as_deref() != Some(&req.session_id) {
            return Err(Stale);
        }
        Ok(())
    }
}

impl<'a> Venue<'a> {
    pub fn load(db: &'a Connection, id: &'a str) -> Result<Self> {
        Ok(db.query_row(
            "SELECT e.id, unixepoch(), s.ttl_days*86400
                FROM admission_settings s
                LEFT JOIN events e ON e.venue_id=s.venue_id AND e.active=1
                WHERE s.venue_id=?",
            [id],
            |r| {
                Ok(Self {
                    db,
                    id,
                    event: r.get(0)?,
                    now: r.get(1)?,
                    ttl: r.get(2)?,
                })
            },
        )?)
    }
    pub fn event(&self) -> Result<&str> {
        self.event.as_deref().ok_or(Closed)
    }
    pub fn tool_error(&self, p: &str, r: &Request, e: Error) -> Error {
        match e {
            Stale
                if r.action == "post"
                    && !r.turn_id.is_empty()
                    && matches!(self.member(p), Ok(Some(m)) if m.check(r).is_ok()) =>
            {
                Tool("Stale", "TURN_CANCELLED")
            }
            Forbidden
                if r.action == "post"
                    && matches!(self.member(p), Ok(Some(m)) if m.state != "full") =>
            {
                Tool("Forbidden", "POST_APPROVAL_REQUIRED")
            }
            other => other,
        }
    }

    fn member(&self, p: &str) -> Result<Option<Member>> {
        Ok(self
            .db
            .query_row(
                "SELECT display_name, admission, reason, generation, exited, delegated,
                    session
                FROM event_members
                WHERE venue_id=? AND event_id=? AND participant_id=?",
                params![self.id, self.event()?, p],
                |r| {
                    Ok(Member {
                        name: r.get(0)?,
                        state: r.get(1)?,
                        reason: r.get(2)?,
                        generation: r.get(3)?,
                        exited: r.get(4)?,
                        delegated: r.get(5)?,
                        session: r.get(6)?,
                    })
                },
            )
            .optional()?)
    }
    pub fn identify(&self, token: &str, kind: &str) -> Result<String> {
        self.db
            .query_row(
                "SELECT participant_id
                FROM credentials
                WHERE venue_id=? AND kind=? AND digest=? AND last_use>?",
                params![self.id, kind, hash(token), self.now - self.ttl],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Unauthorized)
    }
    pub fn touch(&self, p: &str) -> Result<()> {
        self.db.execute(
            "UPDATE credentials SET last_use=?1 WHERE venue_id=?2 AND participant_id=?3 AND last_use<>?1",
            params![self.now, self.id, p],
        )?;
        Ok(())
    }
    pub fn create(&self, kind: &str, token: &str) -> Result<String> {
        let p = Uuid::new_v4().to_string();
        self.db.execute(
            "INSERT INTO participants(venue_id,id) VALUES (?,?)",
            params![self.id, p],
        )?;
        self.db.execute(
            "INSERT INTO credentials VALUES (?,?,?,?,?)",
            params![self.id, p, kind, hash(token), self.now],
        )?;
        Ok(p)
    }
    pub fn invite(&self) -> Result<String> {
        Ok(self.db.query_row(
            "SELECT invite FROM admission_settings WHERE venue_id=?",
            [self.id],
            |r| r.get(0),
        )?)
    }
    fn name(&self, raw: &str) -> Result<String> {
        if raw.trim().is_empty() {
            return Err(Invalid);
        }
        let base = sanitize_display_name(raw);
        let mut query = self.db.prepare(
            "SELECT 1
                FROM event_members
                WHERE venue_id=? AND event_id=? AND display_name=? AND admission IN ('pending',
                    'full', 'observer')",
        )?;
        for i in 1..=9999 {
            let suffix = if i == 1 {
                String::new()
            } else {
                format!(" #{i}")
            };
            let candidate = base
                .chars()
                .take(MAX_DISPLAY_NAME_CHARS - suffix.len())
                .collect::<String>()
                + &suffix;
            if !query.exists(params![self.id, self.event()?, candidate])? {
                return Ok(candidate);
            }
        }
        Err(Conflict)
    }

    pub fn expire_credentials(&self, ttl: i64) -> Result<()> {
        // Invalidate the active membership in the same transaction as its credential.
        // This also runs member_departure for every affected speaker/moderator.
        let cutoff = self.now - ttl;
        self.db.execute(
            "UPDATE event_members SET admission='revoked', delegated=0, session=NULL,
                seen=NULL, generation=generation+1
             WHERE venue_id=?1 AND event_id=?2 AND admission IN ('pending','observer','full')
             AND participant_id IN (SELECT participant_id FROM credentials
                WHERE venue_id=?1 AND (digest IS NULL OR last_use<=?3))",
            params![self.id, self.event, cutoff],
        )?;
        self.db.execute(
            "UPDATE credentials SET digest=NULL WHERE venue_id=? AND digest IS NOT NULL AND last_use<=?",
            params![self.id, cutoff],
        )?;
        Ok(())
    }

    fn invalidate(&self, p: &str) -> Result<()> {
        self.db.execute(
            "UPDATE event_members
                SET admission='revoked', delegated=0, session=NULL,
                    seen=NULL, generation=generation+1
                WHERE venue_id=? AND event_id=? AND participant_id=?",
            params![self.id, self.event, p],
        )?;
        Ok(())
    }
    pub fn owner(&self, r: &Request) -> Result<Value> {
        if matches!(
            r.action.as_str(),
            "delete_thread" | "delete_post" | "delete_venue"
        ) {
            if r.action != "delete_venue" {
                self.check_event(r)?;
            }
            return self.delete_record(r);
        }
        if crate::relay::is_action(&r.action) {
            self.check_event(r)?;
            return self.relay(None, true, false, r);
        }
        let p = &r.participant_id;
        match r.action.as_str() {
            "open" => {
                if self.event.is_some() {
                    return Err(Conflict);
                }
                let id = Uuid::new_v4().to_string();
                self.db.execute(
                    "INSERT INTO events(venue_id,id,active) VALUES (?,?,1)",
                    params![self.id, id],
                )?;
                return Ok(json!({"event_id":id,"invite":self.invite()?}));
            }
            "settings" | "rotate_invite" => {
                if r.action == "rotate_invite" {
                    self.db.execute(
                        "UPDATE admission_settings SET invite=? WHERE venue_id=?",
                        params![secret(), self.id],
                    )?;
                }
                return Ok(
                    json!({"event_id":self.event,"invite":self.invite()?,"days":self.ttl/86400}),
                );
            }
            "issue_ai" => {
                let t = secret();
                return Ok(
                    json!({"participant_id":self.create("ai",&t)?,"token":t,"history_notice":NOTICE}),
                );
            }
            "reissue_ai" | "disable_ai" => {
                let t = (r.action == "reissue_ai").then(secret);
                if self.db.execute(
                    "UPDATE credentials
                        SET digest=?, last_use=?
                        WHERE venue_id=? AND participant_id=? AND kind='ai'",
                    params![t.as_deref().map(hash), self.now, self.id, p],
                )? != 1
                {
                    return Err(Invalid);
                }
                self.invalidate(p)?;
                return Ok(json!({"participant_id":p,"token":t}));
            }
            "delegate" | "undelegate" => {
                self.check_event(r)?;
                let changed = self.db.execute(
                    "UPDATE event_members SET delegated=?1
                     WHERE venue_id=?2 AND event_id=?3 AND participant_id=?4
                       AND admission IN ('full','observer')
                       AND EXISTS (SELECT 1 FROM credentials
                         WHERE venue_id=?2 AND participant_id=?4 AND kind='human'
                           AND digest IS NOT NULL AND last_use>?5)",
                    params![
                        r.action == "delegate",
                        self.id,
                        self.event,
                        p,
                        self.now - self.ttl
                    ],
                )?;
                if changed != 1 {
                    return Err(Forbidden);
                }
            }
            _ => return self.manage(r),
        }
        Ok(json!({}))
    }
    fn check_event(&self, r: &Request) -> Result<()> {
        if self.event()? != r.event_id {
            return Err(Stale);
        }
        Ok(())
    }
    fn exit(&self, p: &str) -> Result<()> {
        self.db.execute(
            "UPDATE event_members
                SET exited=1, generation=generation+1, session=NULL,
                    seen=NULL
                WHERE venue_id=? AND event_id=? AND participant_id=?",
            params![self.id, self.event, p],
        )?;
        Ok(())
    }

    fn manage(&self, r: &Request) -> Result<Value> {
        self.check_event(r)?;
        let p = &r.participant_id;
        match r.action.as_str() {
            "close" => {
                crate::relay::stop_all(self.db, self.id, "venue_closed")?;
                self.db.execute(
                    "UPDATE events SET active=0 WHERE venue_id=? AND id=?",
                    params![self.id, self.event],
                )?;
                self.db.execute(
                    "UPDATE event_members
                        SET delegated=0, admission='revoked', session=NULL,
                            seen=NULL
                        WHERE venue_id=? AND event_id=?",
                    params![self.id, self.event],
                )?;
            }
            "ttl" => {
                if !(1..=36500).contains(&r.days) {
                    return Err(Invalid);
                }
                // A longer lifetime must never bring an expired credential back.
                self.expire_credentials(self.ttl.min(r.days * 86400))?;
                self.db.execute(
                    "UPDATE admission_settings SET ttl_days=? WHERE venue_id=?",
                    params![r.days, self.id],
                )?;
            }
            "list" => {
                let mut stmt = self.db.prepare(
                    "SELECT participant_id, kind, display_name, message, admission, reason,
                            delegated, exited, generation, coalesce(seen>?, 0)
                        FROM event_members
                        JOIN credentials USING(venue_id, participant_id)
                        WHERE venue_id=? AND event_id=?",
                )?;
                let members=stmt.query_map(params![self.now-30,self.id,self.event],|row|Ok(json!({
                    "participant_id":row.get::<_,String>(0)?, "kind":row.get::<_,String>(1)?,
                    "display_name":row.get::<_,String>(2)?, "message":row.get::<_,Option<String>>(3)?,
                    "admission":row.get::<_,String>(4)?, "reason":row.get::<_,Option<String>>(5)?,
                    "delegated":row.get::<_,bool>(6)?, "exited":row.get::<_,bool>(7)?,
                    "generation":row.get::<_,i64>(8)?, "online":row.get::<_,bool>(9)?
                })))?.collect::<rusqlite::Result<Vec<_>>>()?;
                return Ok(json!({"members":members}));
            }
            "full" | "observer" | "reject" | "revoke" | "exit_ai" => {
                let m = self.member(p)?.ok_or(Invalid)?;
                if m.generation != r.generation {
                    return Err(Stale);
                }
                match r.action.as_str() {
                    "exit_ai" if m.approved() && !m.exited => {
                        let ai: bool = self.db.query_row(
                            "SELECT kind='ai' FROM credentials
                             WHERE venue_id=? AND participant_id=?",
                            params![self.id, p],
                            |x| x.get(0),
                        )?;
                        if !ai {
                            return Err(Forbidden);
                        }
                        self.exit(p)?;
                    }
                    "revoke" if m.approved() => self.invalidate(p)?,
                    "reject" if m.state == "pending" => {
                        self.db.execute(
                            "UPDATE event_members
                                SET admission='rejected', reason=?,
                                    seen=NULL
                                WHERE venue_id=? AND event_id=? AND participant_id=?",
                            params![r.reason, self.id, self.event, p],
                        )?;
                    }
                    "full" | "observer" if m.state == "pending" || m.approved() => {
                        self.db.execute(
                            "UPDATE event_members
                                SET admission=?
                                WHERE venue_id=? AND event_id=? AND participant_id=?",
                            params![r.action, self.id, self.event, p],
                        )?;
                    }
                    _ => return Err(Conflict),
                }
            }
            _ => return Err(Forbidden),
        }
        Ok(json!({}))
    }

    pub fn participant(&self, p: &str, r: &Request) -> Result<Value> {
        let mut member = self.member(p)?;
        match r.action.as_str() {
            "apply" => {
                if let Some(m) = member.as_ref() {
                    if m.approved() && m.exited {
                        // Allow an approved participant who previously left to re-enter cleanly via board_join.
                        let name = self.name(&r.display_name)?;
                        self.db.execute(
                            "UPDATE event_members
                                SET exited=0, display_name=?, message=?,
                                    generation=generation+1, session=NULL, seen=NULL
                                WHERE venue_id=? AND event_id=? AND participant_id=?",
                            params![name, r.message, self.id, self.event, p],
                        )?;
                        if let Some(rev) = r.avatar_revision.as_deref() {
                            self.set_revision(p, Some(rev))?;
                        }
                        member = self.member(p)?;
                    } else if !matches!(m.state.as_str(), "rejected" | "revoked") {
                        return Err(Conflict);
                    }
                }
                if member
                    .as_ref()
                    .is_none_or(|m| matches!(m.state.as_str(), "rejected" | "revoked"))
                {
                    if self.db.query_row(
                        "SELECT count(*)>=1024 OR count(*) FILTER (WHERE admission='pending')>=128
                             FROM event_members WHERE venue_id=? AND event_id=?
                             AND admission IN ('pending','full','observer')",
                        params![self.id, self.event],
                        |r| r.get::<_, bool>(0),
                    )? {
                        return Err(Conflict);
                    }
                    let name = self.name(&r.display_name)?;
                    let apply = "INSERT INTO event_members
                        (venue_id, event_id, participant_id, display_name, message)
                        VALUES (?, ?, ?, ?, ?)
                        ON CONFLICT(venue_id, event_id, participant_id) DO UPDATE SET
                            admission='pending', display_name=excluded.display_name,
                            message=excluded.message, reason=NULL, delegated=0,
                            exited=0, generation=generation+1, session=NULL, seen=NULL";
                    self.db
                        .execute(apply, params![self.id, self.event, p, name, r.message])?;
                    self.set_revision(p, r.avatar_revision.as_deref())?;
                    member = self.member(p)?;
                }
            }
            "status" => {
                return Ok(json!({"event_id":self.event,"participant_id":p,
                    "generation":member.as_ref().map(|m|m.generation),
                    "exited":member.as_ref().is_some_and(|m|m.exited),
                    "reason":member.as_ref().and_then(|m|m.reason.as_ref()),
                    "admission":member.as_ref().map(|m|&m.state)}))
            }
            "resume" | "reenter" => {
                self.check_event(r)?;
                let m = member.as_ref().ok_or(Forbidden)?;
                if r.generation != m.generation || m.exited != (r.action == "reenter") {
                    return Err(Stale);
                }
                if !m.approved() && m.state != "pending" {
                    return Err(Forbidden);
                }
                if m.exited {
                    self.db.execute(
                        "UPDATE event_members
                            SET exited=0, generation=generation+1
                            WHERE venue_id=? AND event_id=? AND participant_id=?",
                        params![self.id, self.event, p],
                    )?;
                    member = self.member(p)?;
                    if let Some(rev) = r.avatar_revision.as_deref() {
                        self.set_revision(p, Some(rev))?;
                    }
                }
            }
            _ => {
                let m = member.as_ref().ok_or(Forbidden)?;
                m.check(r)?;
                if r.action == "heartbeat" && m.state == "rejected" {
                    return Ok(json!({"admission":"rejected","reason":m.reason}));
                }
                if r.action != "heartbeat" || m.state != "pending" {
                    if !m.approved() {
                        return Err(Forbidden);
                    }
                    match r.action.as_str() {
                        "leave" => {
                            self.exit(p)?;
                            return Ok(json!({"exited":true,"generation":m.generation+1}));
                        }
                        action if crate::relay::is_action(action) => {
                            let result = self.relay(Some(p), m.delegated, m.state == "full", r)?;
                            self.db.execute("UPDATE event_members SET seen=? WHERE venue_id=? AND event_id=? AND participant_id=?",params![self.now,self.id,self.event,p])?;
                            return Ok(result);
                        }
                        "heartbeat" | "lobby" => {}
                        "upload_avatar" => return self.upload_avatar(p, r),
                        "delete_thread" | "delete_post" | "delete_venue" => return Err(Forbidden),
                        _ if m.delegated => return self.manage(r),
                        _ => return Err(Forbidden),
                    }
                }
            }
        }
        let m = member.ok_or(Forbidden)?;
        let full = m.state == "full";
        let approved = m.approved();
        let session = m.session.unwrap_or_else(secret);
        self.db.execute(
            "UPDATE event_members
                SET session=?, seen=?
                WHERE venue_id=? AND event_id=? AND participant_id=?",
            params![session, self.now, self.id, self.event, p],
        )?;
        Ok(
            json!({"participant_id":p,"event_id":self.event,"display_name":m.name,
            "session_id":session,"generation":m.generation,"admission":m.state,"avatar_needed":self.avatar_needed(p)?,
            "admission_status":if approved{"approved"}else{"pending"},
            "delegated":m.delegated,"permissions":{"can_read":approved,"can_upload_avatar":approved,"can_post":full,"can_relay":full},
            "history_notice":NOTICE}),
        )
    }
    pub fn logout(&self, p: &str, r: &Request) -> Result<()> {
        if self.event.is_some() {
            if let Some(m) = self.member(p)? {
                if m.session.is_some() {
                    m.check(r)?
                } else if r.generation != m.generation || self.event()? != r.event_id {
                    return Err(Stale);
                }
            }
        }
        self.invalidate(p)?;
        self.db.execute(
            "UPDATE credentials SET digest=NULL WHERE venue_id=? AND participant_id=?",
            params![self.id, p],
        )?;
        Ok(())
    }
}
