use crate::emotion::extract_emotion_tags;
use crate::stop_reason::{normalize_stop_reason, StopReason};
use crate::EVENT_VERSION;
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub fn is_valid_thread_id(id: &str) -> bool {
    let len = id.len();
    (4..=80).contains(&len)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ThreadMeta {
    pub thread_id: String,
    pub mode: String,
    pub participants: Vec<String>,
    pub title: String,
    pub topic: String,
    pub max_rounds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moderator_id: Option<String>,
    #[serde(default)]
    pub display_names: HashMap<String, String>,
    pub created_at: String,
}

pub const RETRACTED_POST_PLACEHOLDER: &str = "（この投稿は本人により取り消されました）";
pub const MAX_DIARY_SCAN_THREADS: usize = 200;
pub const DEFAULT_DIARY_LIMIT: usize = 50;
pub const MAX_DIARY_LIMIT: usize = 200;

/// UI（観察日記）からローカル主体として撤回を許可する `source_kind` 判定。
/// 外部 AI / マスコット本人の投稿（`mascot_mcp` / `mcp_board` / `mcp_pull` 等）は
/// 本人 MCP（`board_retract_post`）からのみ撤回可能とし、UI からは fail-closed で拒否する。
pub fn is_ui_retractable_source_kind(source_kind: &str) -> bool {
    matches!(
        source_kind.trim().to_ascii_lowercase().as_str(),
        "" | "direct" | "local_demo"
    )
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PostRecord {
    pub seq: u64,
    pub thread_id: String,
    #[serde(default)]
    pub post_id: String,
    pub res_no: u32,
    pub speaker: String,
    pub speaker_name: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub reply_to_post_id: Option<String>,
    #[serde(default)]
    pub mentions: Vec<String>,
    pub body: String,
    #[serde(default)]
    pub raw_text: String,
    #[serde(default)]
    pub emotion_tags: Vec<String>,
    #[serde(default)]
    pub voice_snapshot: Value,
    #[serde(default)]
    pub speech_enabled: bool,
    #[serde(default)]
    pub speech_started_at: Option<String>,
    #[serde(default)]
    pub speech_ended_at: Option<String>,
    #[serde(default)]
    pub speech_status: Option<String>,
    #[serde(default)]
    pub speech_reason: Option<String>,
    #[serde(default)]
    pub prefix_decision: String,
    #[serde(default)]
    pub detected_first_line: String,
    #[serde(default)]
    pub round: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub is_demo: bool,
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub retracted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retracted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retracted_reason: Option<String>,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PostRetractedRecord {
    pub seq: u64,
    pub thread_id: String,
    pub post_id: String,
    pub res_no: u32,
    pub retracted_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PresenceRecord {
    pub seq: u64,
    pub thread_id: String,
    pub participant_id: String,
    pub display_name: String,
    pub event_kind: String,
    pub state: String,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PermissionChangeRecord {
    pub seq: u64,
    pub thread_id: String,
    pub participant_id: String,
    pub actor: String,
    pub permissions: Value,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SpeechResultRecord {
    pub seq: u64,
    pub thread_id: String,
    pub post_id: String,
    pub res_no: u32,
    pub speaker: String,
    pub engine: String,
    pub voice_id: String,
    pub speech_started_at: Option<String>,
    pub speech_ended_at: Option<String>,
    pub duration_ms: Option<u64>,
    pub status: String,
    pub reason: Option<String>,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StoppedRecord {
    pub reason: String,
    #[serde(default)]
    pub sub_reason: Option<String>,
    #[serde(default)]
    pub possible_sent: bool,
    pub detail: String,
    #[serde(default)]
    pub round: u32,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ThreadSummary {
    pub thread_id: String,
    pub mode: String,
    pub title: String,
    pub topic: String,
    pub max_rounds: u32,
    pub post_count: usize,
    pub completed_rounds: u32,
    pub running: bool,
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moderator_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moderator_name: Option<String>,
    /// Issue #57: 現在このスレッドへ登壇（参加）している人数（ランタイム側で補完）
    #[serde(default)]
    pub member_count: usize,
    pub created_at: String,
}

pub const SCENE_SCHEMA_VERSION: u32 = 2;
pub const DEFAULT_SCENE_BACKGROUND_KIND: &str = "preset";
pub const DEFAULT_SCENE_BACKGROUND_ID: &str = "preset_cyberspace_video";
pub const DEFAULT_SCENE_DIM_OVERRIDE: &str = "auto";
pub const DEFAULT_SCENE_BLUR_OVERRIDE: &str = "off";
pub const DEFAULT_SCENE_SPEECH_MODE: &str = "subtitle";
pub const DEFAULT_SCENE_LAYOUT_PRESET: &str = "auto_even";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneChangedRecord {
    pub seq: u64,
    pub thread_id: String,
    #[serde(default = "default_scene_schema_version")]
    pub schema_version: u32,
    pub background_kind: String,
    pub background_id: String,
    #[serde(default = "default_dim_override_string")]
    pub dim_override: String,
    #[serde(default = "default_blur_override_string")]
    pub blur_override: String,
    pub speech_display_mode: String,
    #[serde(default = "default_layout_preset_string")]
    pub layout_preset: String,
    #[serde(default)]
    pub cast_placements: Vec<crate::scene_layouts::CastPlacement>,
    #[serde(default)]
    pub log_layout: crate::scene_layouts::LogPanelLayout,
    #[serde(default)]
    pub actor: String,
    pub created_at: String,
}

fn default_scene_schema_version() -> u32 {
    SCENE_SCHEMA_VERSION
}

fn default_dim_override_string() -> String {
    DEFAULT_SCENE_DIM_OVERRIDE.to_string()
}

fn default_blur_override_string() -> String {
    DEFAULT_SCENE_BLUR_OVERRIDE.to_string()
}

fn default_layout_preset_string() -> String {
    DEFAULT_SCENE_LAYOUT_PRESET.to_string()
}

#[derive(Clone, Debug)]
pub struct NewSceneChangeInput {
    pub thread_id: String,
    pub background_kind: String,
    pub background_id: String,
    pub dim_override: String,
    pub blur_override: String,
    pub speech_display_mode: String,
    pub layout_preset: String,
    pub cast_placements: Vec<crate::scene_layouts::CastPlacement>,
    pub log_layout: crate::scene_layouts::LogPanelLayout,
    pub actor: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ModeratorAssignedRecord {
    pub seq: u64,
    pub thread_id: String,
    pub moderator_id: String,
    pub moderator_name: String,
    /// この司会割当が記録された直前のレス連番（旧 JSONL でも読込順に自動算出）
    #[serde(default)]
    pub after_res_no: u32,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ThreadMembershipRecord {
    pub seq: u64,
    pub thread_id: String,
    pub participant_id: String,
    pub display_name: String,
    /// `"joined"` | `"left"`
    pub event_kind: String,
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub after_res_no: u32,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ThreadDetail {
    pub meta: ThreadMeta,
    pub posts: Vec<PostRecord>,
    pub presence_events: Vec<PresenceRecord>,
    pub permission_events: Vec<PermissionChangeRecord>,
    #[serde(default)]
    pub scene_events: Vec<SceneChangedRecord>,
    #[serde(default)]
    pub retracted_events: Vec<PostRetractedRecord>,
    #[serde(default)]
    pub moderator_events: Vec<ModeratorAssignedRecord>,
    #[serde(default)]
    pub membership_events: Vec<ThreadMembershipRecord>,
    pub speech_results: Vec<SpeechResultRecord>,
    pub stopped: Option<StoppedRecord>,
    pub last_seq: u64,
    pub corrupt_lines: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ThreadPage {
    pub meta: ThreadMeta,
    pub posts: Vec<PostRecord>,
    pub has_more: bool,
    pub next_cursor: Option<u32>,
    pub latest_res_no: u32,
    pub latest_seq: u64,
    pub thread_state: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub thread_id: String,
    pub post_id: String,
    pub res_no: u32,
    pub speaker: String,
    pub speaker_name: String,
    pub snippet: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Default)]
pub struct DiaryQuery {
    pub participant_id: Option<String>,
    /// Issue #57: 閲覧絞り込み用の表示名完全一致フィルタ（撤回権限は引き続き participant_id で厳格判定）
    pub speaker_name: Option<String>,
    pub keyword: Option<String>,
    pub emotion: Option<String>,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub include_retracted: bool,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DiaryPostItem {
    pub thread_id: String,
    pub thread_title: String,
    pub post_id: String,
    pub res_no: u32,
    pub seq: u64,
    pub speaker: String,
    pub speaker_name: String,
    pub body: String,
    pub emotion_tags: Vec<String>,
    pub source_kind: String,
    pub is_demo: bool,
    pub retracted: bool,
    pub retracted_at: Option<String>,
    pub retracted_reason: Option<String>,
    pub created_at: String,
    pub can_retract_from_ui: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DiaryParticipantSummary {
    pub participant_id: String,
    pub display_name: String,
    pub active_post_count: usize,
    pub retracted_post_count: usize,
    pub can_retract_from_ui: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DiarySearchResponse {
    pub items: Vec<DiaryPostItem>,
    pub participants: Vec<DiaryParticipantSummary>,
    pub total_matched: usize,
    pub total_active: usize,
    pub total_retracted: usize,
    pub scanned_threads: usize,
    pub has_more: bool,
}

#[derive(Clone, Debug)]
pub struct NewPostInput {
    pub thread_id: String,
    pub speaker: String,
    pub speaker_name: String,
    pub target: Option<String>,
    pub reply_to_post_id: Option<String>,
    pub mentions: Vec<String>,
    pub body: String,
    pub raw_text: String,
    pub voice_snapshot: Value,
    pub speech_enabled: bool,
    pub prefix_decision: String,
    pub detected_first_line: String,
    pub round: u32,
    pub idempotency_key: Option<String>,
    pub is_demo: bool,
    pub source_kind: String,
}

#[derive(Clone, Debug)]
pub struct NewSpeechResultInput {
    pub thread_id: String,
    pub post_id: String,
    pub res_no: u32,
    pub speaker: String,
    pub engine: String,
    pub voice_id: String,
    pub speech_started_at: Option<String>,
    pub speech_ended_at: Option<String>,
    pub duration_ms: Option<u64>,
    pub status: String,
    pub reason: Option<String>,
}

#[derive(Clone)]
pub struct ConversationStore {
    root_dir: PathBuf,
    write_lock: Arc<Mutex<()>>,
}

impl ConversationStore {
    pub fn new(root_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&root_dir);
        Self {
            root_dir,
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn thread_file_path(&self, thread_id: &str) -> Result<PathBuf, String> {
        if !is_valid_thread_id(thread_id) {
            return Err("invalid thread_id".to_string());
        }
        Ok(self.root_dir.join(format!("{}.jsonl", thread_id)))
    }

    pub fn create_thread(
        &self,
        topic: &str,
        mode: &str,
        participants: Vec<String>,
        display_names: HashMap<String, String>,
        max_rounds: u32,
        speech_config: Value,
    ) -> Result<ThreadMeta, String> {
        let trimmed = topic.trim();
        if trimmed.is_empty() {
            return Err("topic must not be empty".to_string());
        }
        let thread_id = format!(
            "conv_{}_{}",
            Local::now().format("%Y%m%d_%H%M%S"),
            &Uuid::new_v4().simple().to_string()[..6]
        );
        let title: String = trimmed
            .lines()
            .next()
            .unwrap_or(trimmed)
            .chars()
            .take(60)
            .collect();
        let created_at = Local::now().to_rfc3339();

        let meta = ThreadMeta {
            thread_id: thread_id.clone(),
            mode: mode.to_string(),
            participants,
            title,
            topic: trimmed.to_string(),
            max_rounds,
            moderator_id: None,
            display_names,
            created_at: created_at.clone(),
        };

        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "thread_created",
            "seq": 1u64,
            "thread_id": meta.thread_id,
            "mode": meta.mode,
            "participants": meta.participants,
            "title": meta.title,
            "topic": meta.topic,
            "max_rounds": meta.max_rounds,
            "display_names": meta.display_names,
            "speech_config": speech_config,
            "created_at": created_at,
        });

        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        self.append_event_locked(&thread_id, &ev)?;
        Ok(meta)
    }

    /// スレッド単位の途中参加・退出を追記専用 JSONL イベントとして記録する（`res_no` 非消費・後方互換）。
    pub fn append_thread_membership(
        &self,
        thread_id: &str,
        participant_id: &str,
        display_name: &str,
        event_kind: &str,
        actor: &str,
    ) -> Result<ThreadMembershipRecord, String> {
        let normalized_kind = match event_kind.trim() {
            "joined" => "joined",
            "left" => "left",
            other => return Err(format!("invalid thread_membership event_kind: {}", other)),
        };
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let (last_seq, last_res_no) = self.scan_counters_locked(thread_id)?;
        let seq = last_seq + 1;
        let created_at = Local::now().to_rfc3339();
        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "thread_membership",
            "seq": seq,
            "thread_id": thread_id,
            "participant_id": participant_id,
            "display_name": display_name,
            "event_kind": normalized_kind,
            "actor": actor,
            "after_res_no": last_res_no,
            "created_at": created_at,
        });
        self.append_event_locked(thread_id, &ev)?;
        Ok(ThreadMembershipRecord {
            seq,
            thread_id: thread_id.to_string(),
            participant_id: participant_id.to_string(),
            display_name: display_name.to_string(),
            event_kind: normalized_kind.to_string(),
            actor: actor.to_string(),
            after_res_no: last_res_no,
            created_at,
        })
    }

    /// 司会（Moderator）割当を追記専用 JSONL イベントとして記録する（`res_no` 非消費）。
    pub fn append_moderator_assigned(
        &self,
        thread_id: &str,
        moderator_id: &str,
        moderator_name: &str,
    ) -> Result<(), String> {
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let (last_seq, _) = self.scan_counters_locked(thread_id)?;
        let seq = last_seq + 1;
        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "moderator_assigned",
            "seq": seq,
            "thread_id": thread_id,
            "moderator_id": moderator_id,
            "moderator_name": moderator_name,
            "created_at": Local::now().to_rfc3339(),
        });
        self.append_event_locked(thread_id, &ev)
    }

    /// 停止中スレッドからのリレー再開を追記専用 JSONL イベントとして記録する（`res_no` 非消費）。
    pub fn append_relay_resumed(
        &self,
        thread_id: &str,
        moderator_id: &str,
        moderator_name: &str,
    ) -> Result<(), String> {
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store lock poisoned".to_string())?;
        let (last_seq, _) = self.scan_counters_locked(thread_id)?;
        let seq = last_seq + 1;
        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "relay_resumed",
            "seq": seq,
            "thread_id": thread_id,
            "moderator_id": moderator_id,
            "moderator_name": moderator_name,
            "created_at": Local::now().to_rfc3339(),
        });
        self.append_event_locked(thread_id, &ev)
    }

    /// 既存 JSONL から最大 `seq` と最大 `res_no` を安全に計算したうえで投稿を追記する。
    pub fn append_post(&self, input: NewPostInput) -> Result<PostRecord, String> {
        self.append_post_idempotent(input).map(|(rec, _)| rec)
    }

    /// `(thread_id, speaker, idempotency_key)` で重複投稿を防止しながら投稿を追記する。
    /// 戻り値 `(record, is_duplicate)`：`is_duplicate == true` の場合は新規追記せず既存レコードを返す。
    pub fn append_post_idempotent(&self, input: NewPostInput) -> Result<(PostRecord, bool), String> {
        let trimmed_body = input.body.trim();
        if trimmed_body.is_empty() {
            return Err("post body must not be empty".to_string());
        }
        let normalized_idem = input
            .idempotency_key
            .as_deref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(128).collect::<String>());

        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;

        if let Some(ref idem_key) = normalized_idem {
            if let Some(existing) =
                self.find_post_by_idempotency_locked(&input.thread_id, &input.speaker, idem_key)?
            {
                return Ok((existing, true));
            }
        }

        let (last_seq, last_res_no) = self.scan_counters_locked(&input.thread_id)?;
        let seq = last_seq + 1;
        let res_no = last_res_no + 1;
        let post_id = format!("post_{}_{}", input.thread_id, res_no);
        let created_at = Local::now().to_rfc3339();
        let emotion_tags = extract_emotion_tags(trimmed_body);

        let record = PostRecord {
            seq,
            thread_id: input.thread_id.clone(),
            post_id: post_id.clone(),
            res_no,
            speaker: input.speaker,
            speaker_name: input.speaker_name,
            target: input.target,
            reply_to_post_id: input.reply_to_post_id,
            mentions: input.mentions,
            body: trimmed_body.to_string(),
            raw_text: if input.raw_text.is_empty() {
                trimmed_body.to_string()
            } else {
                input.raw_text
            },
            emotion_tags,
            voice_snapshot: input.voice_snapshot,
            speech_enabled: input.speech_enabled,
            speech_started_at: None,
            speech_ended_at: None,
            speech_status: None,
            speech_reason: None,
            prefix_decision: input.prefix_decision,
            detected_first_line: input.detected_first_line,
            round: input.round,
            idempotency_key: normalized_idem.clone(),
            is_demo: input.is_demo,
            source_kind: if input.source_kind.is_empty() {
                "direct".to_string()
            } else {
                input.source_kind
            },
            retracted: false,
            retracted_at: None,
            retracted_reason: None,
            created_at: created_at.clone(),
        };

        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "post",
            "seq": record.seq,
            "thread_id": record.thread_id,
            "post_id": record.post_id,
            "res_no": record.res_no,
            "speaker": record.speaker,
            "speaker_name": record.speaker_name,
            "target": record.target,
            "reply_to_post_id": record.reply_to_post_id,
            "mentions": record.mentions,
            "body": record.body,
            "raw_text": record.raw_text,
            "emotion_tags": record.emotion_tags,
            "voice_snapshot": record.voice_snapshot,
            "speech_enabled": record.speech_enabled,
            "prefix_decision": record.prefix_decision,
            "detected_first_line": record.detected_first_line,
            "round": record.round,
            "idempotency_key": record.idempotency_key,
            "is_demo": record.is_demo,
            "source_kind": record.source_kind,
            "created_at": created_at,
        });

        self.append_event_locked(&input.thread_id, &ev)?;
        Ok((record, false))
    }

    pub fn find_post_by_idempotency(
        &self,
        thread_id: &str,
        speaker: &str,
        idempotency_key: &str,
    ) -> Result<Option<PostRecord>, String> {
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        self.find_post_by_idempotency_locked(thread_id, speaker, idempotency_key)
    }

    fn find_post_by_idempotency_locked(
        &self,
        thread_id: &str,
        speaker: &str,
        idempotency_key: &str,
    ) -> Result<Option<PostRecord>, String> {
        let path = self.thread_file_path(thread_id)?;
        if !path.is_file() {
            return Err("thread not found".to_string());
        }
        let file = fs::File::open(&path).map_err(|e| format!("open error: {}", e))?;
        let reader = BufReader::new(file);
        for line_res in reader.lines() {
            let Ok(line) = line_res else { continue };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if val.get("type").and_then(|v| v.as_str()) != Some("post") {
                continue;
            }
            let sp = val.get("speaker").and_then(|v| v.as_str()).unwrap_or("");
            let ik = val
                .get("idempotency_key")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if sp == speaker && ik == idempotency_key {
                if let Ok(mut p) = serde_json::from_value::<PostRecord>(val) {
                    if p.post_id.is_empty() {
                        p.post_id = format!("post_{}_{}", p.thread_id, p.res_no);
                    }
                    return Ok(Some(p));
                }
            }
        }
        Ok(None)
    }

    /// presence イベントを追記する（`res_no` は消費しない）。
    pub fn append_presence(
        &self,
        thread_id: &str,
        participant_id: &str,
        display_name: &str,
        event_kind: &str,
        state: &str,
    ) -> Result<PresenceRecord, String> {
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let (last_seq, _) = self.scan_counters_locked(thread_id)?;
        let seq = last_seq + 1;
        let created_at = Local::now().to_rfc3339();
        let rec = PresenceRecord {
            seq,
            thread_id: thread_id.to_string(),
            participant_id: participant_id.to_string(),
            display_name: display_name.to_string(),
            event_kind: event_kind.to_string(),
            state: state.to_string(),
            created_at: created_at.clone(),
        };
        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "participant_presence",
            "seq": seq,
            "thread_id": thread_id,
            "participant_id": participant_id,
            "display_name": display_name,
            "event_kind": event_kind,
            "state": state,
            "created_at": created_at,
        });
        self.append_event_locked(thread_id, &ev)?;
        Ok(rec)
    }

    pub fn append_permission_change(
        &self,
        thread_id: &str,
        participant_id: &str,
        actor: &str,
        permissions: Value,
    ) -> Result<PermissionChangeRecord, String> {
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let (last_seq, _) = self.scan_counters_locked(thread_id)?;
        let seq = last_seq + 1;
        let created_at = Local::now().to_rfc3339();
        let rec = PermissionChangeRecord {
            seq,
            thread_id: thread_id.to_string(),
            participant_id: participant_id.to_string(),
            actor: actor.to_string(),
            permissions: permissions.clone(),
            created_at: created_at.clone(),
        };
        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "permission_changed",
            "seq": seq,
            "thread_id": thread_id,
            "participant_id": participant_id,
            "actor": actor,
            "permissions": permissions,
            "created_at": created_at,
        });
        self.append_event_locked(thread_id, &ev)?;
        Ok(rec)
    }

    pub fn append_speech_result(
        &self,
        input: NewSpeechResultInput,
    ) -> Result<SpeechResultRecord, String> {
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let (last_seq, _) = self.scan_counters_locked(&input.thread_id)?;
        let seq = last_seq + 1;
        let created_at = Local::now().to_rfc3339();
        let rec = SpeechResultRecord {
            seq,
            thread_id: input.thread_id.clone(),
            post_id: input.post_id.clone(),
            res_no: input.res_no,
            speaker: input.speaker.clone(),
            engine: input.engine.clone(),
            voice_id: input.voice_id.clone(),
            speech_started_at: input.speech_started_at.clone(),
            speech_ended_at: input.speech_ended_at.clone(),
            duration_ms: input.duration_ms,
            status: input.status.clone(),
            reason: input.reason.clone(),
            created_at: created_at.clone(),
        };
        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "speech_result",
            "seq": seq,
            "thread_id": rec.thread_id,
            "post_id": rec.post_id,
            "res_no": rec.res_no,
            "speaker": rec.speaker,
            "engine": rec.engine,
            "voice_id": rec.voice_id,
            "speech_started_at": rec.speech_started_at,
            "speech_ended_at": rec.speech_ended_at,
            "duration_ms": rec.duration_ms,
            "status": rec.status,
            "reason": rec.reason,
            "created_at": created_at,
        });
        self.append_event_locked(&input.thread_id, &ev)?;
        Ok(rec)
    }

    /// 場面変更（背景画像・暗転上書き・言葉表示モード）を `scene_changed` イベントとして追記する。
    /// `seq` のみ消費し `res_no` は消費しない。直前の場面状態と完全一致する場合は追記せず `(existing, false)` を返す。
    pub fn append_scene_changed(
        &self,
        input: NewSceneChangeInput,
    ) -> Result<(SceneChangedRecord, bool), String> {
        let kind = match input.background_kind.trim().to_ascii_lowercase().as_str() {
            "preset" => "preset".to_string(),
            "user" => "user".to_string(),
            "user_video" => "user_video".to_string(),
            other => {
                return Err(format!(
                    "不正な background_kind です（preset / user / user_video のみ許可）: '{}'",
                    other
                ))
            }
        };
        let bg_id = input.background_id.trim().to_string();
        if !crate::background_cache::is_safe_background_id(&bg_id) {
            return Err("不正な background_id です（英小文字・数字・_・-、4〜48文字）".to_string());
        }
        let dim = match input.dim_override.trim().to_ascii_lowercase().as_str() {
            "auto" => "auto".to_string(),
            "light" => "light".to_string(),
            "strong" => "strong".to_string(),
            "off" => "off".to_string(),
            other => {
                return Err(format!(
                    "不正な dim_override です（auto / light / strong / off のみ許可）: '{}'",
                    other
                ))
            }
        };
        let blur = crate::scene_layouts::normalize_blur_override(&input.blur_override)?;
        let speech_mode = match input.speech_display_mode.trim().to_ascii_lowercase().as_str() {
            "bubble" => "bubble".to_string(),
            "subtitle" => "subtitle".to_string(),
            other => {
                return Err(format!(
                    "不正な speech_display_mode です（bubble / subtitle のみ許可）: '{}'",
                    other
                ))
            }
        };
        let layout_preset = crate::scene_layouts::normalize_layout_preset(&input.layout_preset)?;
        let cast_placements = crate::scene_layouts::sanitize_cast_placements(input.cast_placements);
        let log_layout = input.log_layout.sanitized();
        let actor: String = input
            .actor
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(32)
            .collect();
        let actor = if actor.is_empty() {
            "human".to_string()
        } else {
            actor
        };

        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;

        // 末尾の scene_changed と完全一致なら追記スキップ（連打による JSONL 肥大化防止）
        let path = self.thread_file_path(&input.thread_id)?;
        if !path.is_file() {
            return Err("thread not found".to_string());
        }
        let mut last_seq: u64 = 0;
        let mut last_scene: Option<SceneChangedRecord> = None;
        if let Ok(file) = fs::File::open(&path) {
            let reader = BufReader::new(file);
            for line_res in reader.lines() {
                let Ok(line) = line_res else { continue };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if let Some(s) = val.get("seq").and_then(|v| v.as_u64()) {
                    last_seq = last_seq.max(s);
                }
                if val.get("type").and_then(|v| v.as_str()) == Some("scene_changed") {
                    if let Ok(sc) = serde_json::from_value::<SceneChangedRecord>(val) {
                        last_scene = Some(sc);
                    }
                }
            }
        }

        if let Some(prev) = last_scene {
            if prev.background_kind == kind
                && prev.background_id == bg_id
                && prev.dim_override == dim
                && prev.blur_override == blur
                && prev.speech_display_mode == speech_mode
                && prev.layout_preset == layout_preset
                && prev.cast_placements == cast_placements
                && prev.log_layout == log_layout
            {
                return Ok((prev, false));
            }
        }

        let seq = last_seq + 1;
        let created_at = Local::now().to_rfc3339();
        let rec = SceneChangedRecord {
            seq,
            thread_id: input.thread_id.clone(),
            schema_version: SCENE_SCHEMA_VERSION,
            background_kind: kind,
            background_id: bg_id,
            dim_override: dim,
            blur_override: blur,
            speech_display_mode: speech_mode,
            layout_preset,
            cast_placements,
            log_layout,
            actor,
            created_at: created_at.clone(),
        };
        let ev = json!({
            "event_version": EVENT_VERSION,
            "schema_version": rec.schema_version,
            "type": "scene_changed",
            "seq": rec.seq,
            "thread_id": rec.thread_id,
            "background_kind": rec.background_kind,
            "background_id": rec.background_id,
            "dim_override": rec.dim_override,
            "blur_override": rec.blur_override,
            "speech_display_mode": rec.speech_display_mode,
            "layout_preset": rec.layout_preset,
            "cast_placements": rec.cast_placements,
            "log_layout": rec.log_layout,
            "actor": rec.actor,
            "created_at": created_at,
        });
        self.append_event_locked(&input.thread_id, &ev)?;
        Ok((rec, true))
    }

    /// 投稿者本人による投稿の論理撤回（`post_retracted`）を追記する。
    /// 元の `post` 行は改変せず、`res_no` も消費しない。他者の投稿撤回は fail-closed で拒否する。
    pub fn append_post_retracted(
        &self,
        thread_id: &str,
        post_id: Option<&str>,
        res_no: Option<u32>,
        retracted_by: &str,
        reason: Option<&str>,
    ) -> Result<(PostRetractedRecord, bool), String> {
        self.append_post_retracted_inner(thread_id, post_id, res_no, retracted_by, reason, false)
    }

    /// UI（観察日記）からの論理撤回。
    /// 本人一致（`speaker == actor`）に加え、ローカル主体の投稿（`direct` / `local_demo`）のみ許可し、
    /// 外部 AI / マスコット本人の投稿は fail-closed（`FORBIDDEN`）で拒否する。
    pub fn append_ui_post_retracted(
        &self,
        thread_id: &str,
        post_id: Option<&str>,
        res_no: Option<u32>,
        retracted_by: &str,
        reason: Option<&str>,
    ) -> Result<(PostRetractedRecord, bool), String> {
        self.append_post_retracted_inner(thread_id, post_id, res_no, retracted_by, reason, true)
    }

    fn append_post_retracted_inner(
        &self,
        thread_id: &str,
        post_id: Option<&str>,
        res_no: Option<u32>,
        retracted_by: &str,
        reason: Option<&str>,
        require_ui_local_source: bool,
    ) -> Result<(PostRetractedRecord, bool), String> {
        let actor = retracted_by.trim();
        if actor.is_empty() {
            return Err("retracted_by is required".to_string());
        }
        let target_pid_opt = post_id.map(|s| s.trim()).filter(|s| !s.is_empty());
        if target_pid_opt.is_none() && res_no.is_none() {
            return Err("post_id または res_no のいずれかを指定してください".to_string());
        }
        let clean_reason = reason
            .map(|r| {
                r.trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(120)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());

        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;

        let path = self.thread_file_path(thread_id)?;
        if !path.is_file() {
            return Err("thread not found".to_string());
        }
        let file = fs::File::open(&path).map_err(|e| format!("open error: {}", e))?;
        let reader = BufReader::new(file);

        let mut max_seq: u64 = 0;
        let mut found_post: Option<(String, u32, String, String)> = None;
        let mut existing_retraction: Option<PostRetractedRecord> = None;

        for line_res in reader.lines() {
            let Ok(line) = line_res else { continue };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_value::<Value>(serde_json::from_str(trimmed).unwrap_or(Value::Null)) else {
                continue;
            };
            if let Some(s) = val.get("seq").and_then(|v| v.as_u64()) {
                max_seq = max_seq.max(s);
            }
            let ev_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ev_type == "post" {
                let rn = val.get("res_no").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let pid = val
                    .get("post_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("post_{}_{}", thread_id, rn));
                let sp = val
                    .get("speaker")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let sk = val
                    .get("source_kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let matches_pid = target_pid_opt.map(|tp| tp == pid).unwrap_or(false);
                let matches_res = res_no.map(|tr| tr == rn).unwrap_or(false);
                if matches_pid || matches_res {
                    found_post = Some((pid, rn, sp, sk));
                }
            } else if ev_type == "post_retracted" {
                if let Ok(rec) = serde_json::from_value::<PostRetractedRecord>(val) {
                    let matches_pid = target_pid_opt.map(|tp| tp == rec.post_id).unwrap_or(false);
                    let matches_res = res_no.map(|tr| tr == rec.res_no).unwrap_or(false);
                    if matches_pid || matches_res {
                        existing_retraction = Some(rec);
                    }
                }
            }
        }

        let Some((resolved_pid, resolved_res_no, speaker, source_kind)) = found_post else {
            return Err("post not found".to_string());
        };
        if speaker != actor {
            return Err("FORBIDDEN: 自分の投稿のみ取り消せます".to_string());
        }
        if require_ui_local_source && !is_ui_retractable_source_kind(&source_kind) {
            return Err(
                "FORBIDDEN: 外部AI・マスコット本人の投稿は本人MCP(board_retract_post)からのみ取り消せます"
                    .to_string(),
            );
        }
        if let Some(existing) = existing_retraction {
            return Ok((existing, false));
        }

        let seq = max_seq + 1;
        let created_at = Local::now().to_rfc3339();
        let rec = PostRetractedRecord {
            seq,
            thread_id: thread_id.to_string(),
            post_id: resolved_pid,
            res_no: resolved_res_no,
            retracted_by: actor.to_string(),
            reason: clean_reason,
            created_at: created_at.clone(),
        };
        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "post_retracted",
            "seq": rec.seq,
            "thread_id": rec.thread_id,
            "post_id": rec.post_id,
            "res_no": rec.res_no,
            "retracted_by": rec.retracted_by,
            "reason": rec.reason,
            "created_at": created_at,
        });
        self.append_event_locked(thread_id, &ev)?;
        Ok((rec, true))
    }

    pub fn append_relay_decision(
        &self,
        thread_id: &str,
        post_id: &str,
        res_no: u32,
        speaker: &str,
        decision: &str,
        next_speaker: Option<&str>,
        round: u32,
    ) -> Result<(), String> {
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let (last_seq, _) = self.scan_counters_locked(thread_id)?;
        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "relay_decision",
            "seq": last_seq + 1,
            "thread_id": thread_id,
            "post_id": post_id,
            "res_no": res_no,
            "speaker": speaker,
            "decision": decision,
            "next_speaker": next_speaker,
            "round": round,
            "created_at": Local::now().to_rfc3339(),
        });
        self.append_event_locked(thread_id, &ev)
    }

    pub fn append_send_failed(
        &self,
        thread_id: &str,
        target: &str,
        reason: StopReason,
        sub_reason: Option<&str>,
        possible_sent: bool,
        detail: &str,
        round: u32,
    ) -> Result<(), String> {
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let (last_seq, _) = self.scan_counters_locked(thread_id)?;
        let ev = json!({
            "event_version": EVENT_VERSION,
            "type": "send_failed",
            "seq": last_seq + 1,
            "thread_id": thread_id,
            "target": target,
            "reason": reason.as_str(),
            "sub_reason": sub_reason,
            "possible_sent": possible_sent,
            "detail": detail,
            "round": round,
            "created_at": Local::now().to_rfc3339(),
        });
        self.append_event_locked(thread_id, &ev)
    }

    pub fn append_stopped(
        &self,
        thread_id: &str,
        reason: StopReason,
        sub_reason: Option<&str>,
        possible_sent: bool,
        detail: &str,
        round: u32,
    ) -> Result<StoppedRecord, String> {
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let (last_seq, last_res_no) = self.scan_counters_locked(thread_id)?;
        let created_at = Local::now().to_rfc3339();
        let stop_ev = json!({
            "event_version": EVENT_VERSION,
            "type": "stopped",
            "seq": last_seq + 1,
            "thread_id": thread_id,
            "reason": reason.as_str(),
            "sub_reason": sub_reason,
            "possible_sent": possible_sent,
            "detail": detail,
            "round": round,
            "created_at": created_at,
        });
        self.append_event_locked(thread_id, &stop_ev)?;

        let end_ev = json!({
            "event_version": EVENT_VERSION,
            "type": "thread_ended",
            "seq": last_seq + 2,
            "thread_id": thread_id,
            "final_reason": reason.as_str(),
            "sub_reason": sub_reason,
            "possible_sent": possible_sent,
            "total_posts": last_res_no,
            "completed_rounds": round,
            "created_at": created_at,
        });
        self.append_event_locked(thread_id, &end_ev)?;

        Ok(StoppedRecord {
            reason: reason.as_str().to_string(),
            sub_reason: sub_reason.map(|s| s.to_string()),
            possible_sent,
            detail: detail.to_string(),
            round,
            created_at,
        })
    }

    pub fn append_raw_event(&self, thread_id: &str, event: &Value) -> Result<(), String> {
        let _g = self
            .write_lock
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        self.append_event_locked(thread_id, event)
    }

    fn append_event_locked(&self, thread_id: &str, event: &Value) -> Result<(), String> {
        let path = self.thread_file_path(thread_id)?;
        fs::create_dir_all(&self.root_dir).map_err(|e| format!("create dir error: {}", e))?;
        let line = serde_json::to_string(event).map_err(|e| format!("json error: {}", e))?;
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("open jsonl error: {}", e))?;
        writeln!(f, "{}", line).map_err(|e| format!("write jsonl error: {}", e))?;
        f.flush().map_err(|e| format!("flush jsonl error: {}", e))?;
        Ok(())
    }

    fn scan_counters_locked(&self, thread_id: &str) -> Result<(u64, u32), String> {
        let path = self.thread_file_path(thread_id)?;
        if !path.is_file() {
            return Err("thread not found".to_string());
        }
        let file = fs::File::open(&path).map_err(|e| format!("open error: {}", e))?;
        let reader = BufReader::new(file);
        let mut max_seq: u64 = 0;
        let mut max_res_no: u32 = 0;
        for line_res in reader.lines() {
            let Ok(line) = line_res else { continue };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if let Some(s) = val.get("seq").and_then(|v| v.as_u64()) {
                max_seq = max_seq.max(s);
            }
            if val.get("type").and_then(|v| v.as_str()) == Some("post") {
                if let Some(r) = val.get("res_no").and_then(|v| v.as_u64()) {
                    max_res_no = max_res_no.max(r as u32);
                }
            }
        }
        Ok((max_seq, max_res_no))
    }

    pub fn load_thread(&self, thread_id: &str) -> Result<ThreadDetail, String> {
        let path = self.thread_file_path(thread_id)?;
        if !path.is_file() {
            return Err("thread not found".to_string());
        }
        let file = fs::File::open(&path).map_err(|e| format!("open error: {}", e))?;
        let reader = BufReader::new(file);

        let mut meta: Option<ThreadMeta> = None;
        let mut posts: Vec<PostRecord> = Vec::new();
        let mut presence_events: Vec<PresenceRecord> = Vec::new();
        let mut permission_events: Vec<PermissionChangeRecord> = Vec::new();
        let mut scene_events: Vec<SceneChangedRecord> = Vec::new();
        let mut retracted_events: Vec<PostRetractedRecord> = Vec::new();
        let mut moderator_events: Vec<ModeratorAssignedRecord> = Vec::new();
        let mut membership_events: Vec<ThreadMembershipRecord> = Vec::new();
        let mut speech_results: Vec<SpeechResultRecord> = Vec::new();
        let mut stopped: Option<StoppedRecord> = None;
        let mut last_seq: u64 = 0;
        let mut corrupt_lines: usize = 0;

        for line_res in reader.lines() {
            let Ok(line) = line_res else { continue };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                corrupt_lines += 1;
                continue;
            };
            if let Some(s) = val.get("seq").and_then(|v| v.as_u64()) {
                last_seq = last_seq.max(s);
            }
            let ev_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match ev_type {
                "thread_created" | "thread_started" => {
                    if let Ok(m) = serde_json::from_value::<ThreadMeta>(val.clone()) {
                        meta = Some(m);
                    }
                }
                "moderator_assigned" => {
                    if let (Some(ref mut m), Some(mod_id)) = (
                        meta.as_mut(),
                        val.get("moderator_id").and_then(|v| v.as_str()),
                    ) {
                        let trimmed_id = mod_id.trim();
                        if !trimmed_id.is_empty() {
                            m.moderator_id = Some(trimmed_id.to_string());
                            let mod_name = val
                                .get("moderator_name")
                                .and_then(|v| v.as_str())
                                .map(|s| s.trim())
                                .filter(|s| !s.is_empty())
                                .map(|s| s.to_string())
                                .or_else(|| m.display_names.get(trimmed_id).cloned())
                                .unwrap_or_else(|| trimmed_id.to_string());
                            m.display_names
                                .insert(trimmed_id.to_string(), mod_name.clone());
                            let after_res_no = posts.last().map(|p| p.res_no).unwrap_or(0);
                            moderator_events.push(ModeratorAssignedRecord {
                                seq: val.get("seq").and_then(|v| v.as_u64()).unwrap_or(0),
                                thread_id: thread_id.to_string(),
                                moderator_id: trimmed_id.to_string(),
                                moderator_name: mod_name,
                                after_res_no,
                                created_at: val
                                    .get("created_at")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                            });
                        }
                    }
                }
                "relay_resumed" => {
                    // 停止後に同一スレッドを再開したため、過去の停止状態を解除する
                    stopped = None;
                }
                "post" => {
                    if let Ok(mut p) = serde_json::from_value::<PostRecord>(val.clone()) {
                        if p.post_id.is_empty() {
                            p.post_id = format!("post_{}_{}", p.thread_id, p.res_no);
                        }
                        // 停止後に新規投稿が追記された場合も過去の停止状態を解除する（旧ログ互換）
                        stopped = None;
                        posts.push(p);
                    }
                }
                "thread_membership" => {
                    if let Ok(mut mr) = serde_json::from_value::<ThreadMembershipRecord>(val.clone()) {
                        if mr.after_res_no == 0 {
                            mr.after_res_no = posts.last().map(|p| p.res_no).unwrap_or(0);
                        }
                        if let Some(ref mut m) = meta {
                            if !mr.display_name.trim().is_empty() {
                                m.display_names
                                    .entry(mr.participant_id.clone())
                                    .or_insert_with(|| mr.display_name.clone());
                            }
                        }
                        membership_events.push(mr);
                    }
                }
                "participant_presence" => {
                    if let Ok(pr) = serde_json::from_value::<PresenceRecord>(val.clone()) {
                        presence_events.push(pr);
                    }
                }
                "permission_changed" => {
                    if let Ok(pc) = serde_json::from_value::<PermissionChangeRecord>(val.clone()) {
                        permission_events.push(pc);
                    }
                }
                "scene_changed" => {
                    if let Ok(sc) = serde_json::from_value::<SceneChangedRecord>(val.clone()) {
                        scene_events.push(sc);
                    }
                }
                "post_retracted" => {
                    if let Ok(rr) = serde_json::from_value::<PostRetractedRecord>(val.clone()) {
                        if let Some(post) = posts.iter_mut().find(|p| {
                            (!rr.post_id.is_empty() && p.post_id == rr.post_id)
                                || (rr.res_no > 0 && p.res_no == rr.res_no)
                        }) {
                            post.retracted = true;
                            post.retracted_at = Some(rr.created_at.clone());
                            post.retracted_reason = rr.reason.clone();
                            post.body = RETRACTED_POST_PLACEHOLDER.to_string();
                            post.raw_text = String::new();
                            post.emotion_tags.clear();
                        }
                        retracted_events.push(rr);
                    }
                }
                "speech_result" => {
                    let target_pid = val
                        .get("post_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let target_res = val.get("res_no").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                    let rec = SpeechResultRecord {
                        seq: val.get("seq").and_then(|v| v.as_u64()).unwrap_or(0),
                        thread_id: thread_id.to_string(),
                        post_id: target_pid.clone(),
                        res_no: target_res,
                        speaker: val
                            .get("speaker")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        engine: val
                            .get("engine")
                            .and_then(|v| v.as_str())
                            .unwrap_or("chibi-tts")
                            .to_string(),
                        voice_id: val
                            .get("voice_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        speech_started_at: val
                            .get("speech_started_at")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                        speech_ended_at: val
                            .get("speech_ended_at")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                        duration_ms: val.get("duration_ms").and_then(|v| v.as_u64()),
                        status: val
                            .get("status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("completed")
                            .to_string(),
                        reason: val
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(|s| s.to_string()),
                        created_at: val
                            .get("created_at")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    };
                    if let Some(post) = posts.iter_mut().find(|p| {
                        (!target_pid.is_empty() && p.post_id == target_pid)
                            || (target_res > 0 && p.res_no == target_res)
                    }) {
                        post.speech_started_at = rec.speech_started_at.clone();
                        post.speech_ended_at = rec.speech_ended_at.clone();
                        post.speech_status = Some(rec.status.clone());
                        post.speech_reason = rec.reason.clone();
                    }
                    speech_results.push(rec);
                }
                "stopped" => {
                    let raw_reason = val
                        .get("reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("host_error");
                    let (norm_reason, norm_sub, default_possible) =
                        normalize_stop_reason(raw_reason);
                    let sub_reason = val
                        .get("sub_reason")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| norm_sub.map(|s| s.to_string()));
                    let possible_sent = val
                        .get("possible_sent")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(default_possible);
                    stopped = Some(StoppedRecord {
                        reason: norm_reason.as_str().to_string(),
                        sub_reason,
                        possible_sent,
                        detail: val
                            .get("detail")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        round: val.get("round").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                        created_at: val
                            .get("created_at")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                }
                _ => {}
            }
        }

        let Some(meta) = meta else {
            return Err("thread_created record missing".to_string());
        };

        Ok(ThreadDetail {
            meta,
            posts,
            presence_events,
            permission_events,
            scene_events,
            retracted_events,
            moderator_events,
            membership_events,
            speech_results,
            stopped,
            last_seq,
            corrupt_lines,
        })
    }

    pub fn list_threads(&self, active_running_thread_id: Option<&str>) -> Vec<ThreadSummary> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(&self.root_dir) else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !is_valid_thread_id(stem) {
                continue;
            }
            if let Ok(detail) = self.load_thread(stem) {
                let completed_rounds = detail.posts.iter().map(|p| p.round).max().unwrap_or(0);
                let running = active_running_thread_id == Some(detail.meta.thread_id.as_str());
                let moderator_id = detail.meta.moderator_id.clone();
                let moderator_name = moderator_id
                    .as_deref()
                    .and_then(|id| detail.meta.display_names.get(id).cloned());
                out.push(ThreadSummary {
                    thread_id: detail.meta.thread_id,
                    mode: detail.meta.mode,
                    title: detail.meta.title,
                    topic: detail.meta.topic,
                    max_rounds: detail.meta.max_rounds,
                    post_count: detail.posts.len(),
                    completed_rounds,
                    running,
                    stop_reason: detail.stopped.map(|s| s.reason),
                    moderator_id,
                    moderator_name,
                    member_count: 0,
                    created_at: detail.meta.created_at,
                });
            }
        }
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        out
    }

    pub fn read_thread_page(
        &self,
        thread_id: &str,
        after_res_no: Option<u32>,
        limit: usize,
        is_running: bool,
    ) -> Result<ThreadPage, String> {
        self.read_thread_page_filtered(thread_id, after_res_no, None, limit, is_running)
    }

    /// `after_res_no` または `since_seq` による差分ページ取得。最新連番（`latest_res_no` / `latest_seq`）を常に返す。
    pub fn read_thread_page_filtered(
        &self,
        thread_id: &str,
        after_res_no: Option<u32>,
        since_seq: Option<u64>,
        limit: usize,
        is_running: bool,
    ) -> Result<ThreadPage, String> {
        let detail = self.load_thread(thread_id)?;
        let clamped_limit = limit.clamp(1, 100);
        let latest_res_no = detail.posts.last().map(|p| p.res_no).unwrap_or(0);
        let latest_seq = detail.last_seq;
        let filtered: Vec<PostRecord> = detail
            .posts
            .into_iter()
            .filter(|p| {
                let res_ok = after_res_no.map(|a| p.res_no > a).unwrap_or(true);
                let seq_ok = since_seq.map(|s| p.seq > s).unwrap_or(true);
                res_ok && seq_ok
            })
            .collect();
        let has_more = filtered.len() > clamped_limit;
        let page_posts: Vec<PostRecord> = filtered.into_iter().take(clamped_limit).collect();
        let next_cursor = page_posts
            .last()
            .map(|p| p.res_no)
            .or(after_res_no)
            .or(if latest_res_no > 0 {
                Some(latest_res_no)
            } else {
                None
            });
        let thread_state = if is_running {
            "running"
        } else if detail.stopped.is_some() {
            "stopped"
        } else {
            "open"
        };
        Ok(ThreadPage {
            meta: detail.meta,
            posts: page_posts,
            has_more,
            next_cursor,
            latest_res_no,
            latest_seq,
            thread_state: thread_state.to_string(),
        })
    }

    /// 途中参加キャッチアップ用：指定スレッドの直近 `limit` 件（最新側）を連番カーソル付きで返す。
    pub fn read_recent_history(
        &self,
        thread_id: &str,
        since_res_no: Option<u32>,
        limit: usize,
        is_running: bool,
    ) -> Result<ThreadPage, String> {
        let detail = self.load_thread(thread_id)?;
        let clamped_limit = limit.clamp(1, 100);
        let latest_res_no = detail.posts.last().map(|p| p.res_no).unwrap_or(0);
        let latest_seq = detail.last_seq;
        let filtered: Vec<PostRecord> = detail
            .posts
            .into_iter()
            .filter(|p| since_res_no.map(|s| p.res_no > s).unwrap_or(true))
            .collect();
        let (has_more, page_posts) = if since_res_no.is_some() {
            // 差分取得時は先頭から昇順で返す
            let more = filtered.len() > clamped_limit;
            (more, filtered.into_iter().take(clamped_limit).collect::<Vec<_>>())
        } else {
            // 初回キャッチアップ時は最新側から直近 N 件を昇順で返す
            let more = filtered.len() > clamped_limit;
            let start = filtered.len().saturating_sub(clamped_limit);
            (more, filtered[start..].to_vec())
        };
        let next_cursor = page_posts
            .last()
            .map(|p| p.res_no)
            .or(since_res_no)
            .or(if latest_res_no > 0 {
                Some(latest_res_no)
            } else {
                None
            });
        let thread_state = if is_running {
            "running"
        } else if detail.stopped.is_some() {
            "stopped"
        } else {
            "open"
        };
        Ok(ThreadPage {
            meta: detail.meta,
            posts: page_posts,
            has_more,
            next_cursor,
            latest_res_no,
            latest_seq,
            thread_state: thread_state.to_string(),
        })
    }

    pub fn read_post(
        &self,
        thread_id: &str,
        post_id: Option<&str>,
        res_no: Option<u32>,
    ) -> Result<PostRecord, String> {
        let detail = self.load_thread(thread_id)?;
        detail
            .posts
            .into_iter()
            .find(|p| {
                if let Some(pid) = post_id {
                    if !pid.is_empty() && p.post_id == pid {
                        return true;
                    }
                }
                if let Some(rn) = res_no {
                    if p.res_no == rn {
                        return true;
                    }
                }
                false
            })
            .ok_or_else(|| "post not found".to_string())
    }

    pub fn search_posts(
        &self,
        query: &str,
        thread_id: Option<&str>,
        speaker: Option<&str>,
        limit: usize,
    ) -> Vec<SearchHit> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let clamped_limit = limit.clamp(1, 50);
        let mut hits = Vec::new();

        let thread_ids: Vec<String> = match thread_id {
            Some(tid) => vec![tid.to_string()],
            None => self
                .list_threads(None)
                .into_iter()
                .take(10)
                .map(|s| s.thread_id)
                .collect(),
        };

        for tid in thread_ids {
            let Ok(detail) = self.load_thread(&tid) else {
                continue;
            };
            for p in detail.posts {
                if p.retracted {
                    continue;
                }
                if let Some(sp) = speaker {
                    if p.speaker != sp {
                        continue;
                    }
                }
                if p.body.to_ascii_lowercase().contains(&q)
                    || p.speaker_name.to_ascii_lowercase().contains(&q)
                {
                    let snippet: String = p.body.chars().take(120).collect();
                    hits.push(SearchHit {
                        thread_id: p.thread_id,
                        post_id: p.post_id,
                        res_no: p.res_no,
                        speaker: p.speaker,
                        speaker_name: p.speaker_name,
                        snippet,
                        created_at: p.created_at,
                    });
                    if hits.len() >= clamped_limit {
                        return hits;
                    }
                }
            }
        }
        hits
    }

    /// 観察日記 UI 向け：スレッド横断で投稿一覧・絞り込み検索を行う（Issue #8）。
    /// - 撤回済み投稿は `load_thread` 時点で既に本文秘匿（`RETRACTED_POST_PLACEHOLDER`）・`raw_text` 空・
    ///   `emotion_tags` 空となっており、`include_retracted=true` でも元本文は絶対に漏れない。
    pub fn query_diary_posts(&self, query: &DiaryQuery) -> DiarySearchResponse {
        let threads: Vec<ThreadSummary> = self
            .list_threads(None)
            .into_iter()
            .take(MAX_DIARY_SCAN_THREADS)
            .collect();
        let scanned_threads = threads.len();

        let filter_participant = query
            .participant_id
            .as_deref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
        let filter_speaker_name = query
            .speaker_name
            .as_deref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
        let filter_keyword = query
            .keyword
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let filter_emotion = query
            .emotion
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty() && s != "all");
        let filter_from = query
            .date_from
            .as_deref()
            .map(|s| s.trim())
            .filter(|s| s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-');
        let filter_to = query
            .date_to
            .as_deref()
            .map(|s| s.trim())
            .filter(|s| s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-');

        let mut participant_map: HashMap<String, DiaryParticipantSummary> = HashMap::new();
        let mut matched: Vec<DiaryPostItem> = Vec::new();
        let mut total_active: usize = 0;
        let mut total_retracted: usize = 0;

        for summary in &threads {
            let Ok(detail) = self.load_thread(&summary.thread_id) else {
                continue;
            };
            let thread_title = detail.meta.title.clone();
            for p in detail.posts {
                let ui_retractable = is_ui_retractable_source_kind(&p.source_kind);
                let p_entry = participant_map
                    .entry(p.speaker.clone())
                    .or_insert_with(|| DiaryParticipantSummary {
                        participant_id: p.speaker.clone(),
                        display_name: if p.speaker_name.trim().is_empty() {
                            p.speaker.clone()
                        } else {
                            p.speaker_name.clone()
                        },
                        active_post_count: 0,
                        retracted_post_count: 0,
                        can_retract_from_ui: ui_retractable,
                    });
                if !p.speaker_name.trim().is_empty() {
                    p_entry.display_name = p.speaker_name.clone();
                }
                if ui_retractable {
                    p_entry.can_retract_from_ui = true;
                }
                if p.retracted {
                    p_entry.retracted_post_count += 1;
                } else {
                    p_entry.active_post_count += 1;
                }

                // 参加者絞り込み（ID厳格一致 または 閲覧用の表示名一致）
                if let Some(pid) = filter_participant {
                    if p.speaker != pid {
                        continue;
                    }
                }
                if let Some(sname) = filter_speaker_name {
                    let effective_name = if p.speaker_name.trim().is_empty() {
                        p.speaker.as_str()
                    } else {
                        p.speaker_name.trim()
                    };
                    if effective_name != sname {
                        continue;
                    }
                }
                // 期間絞り込み（RFC3339 先頭 YYYY-MM-DD の辞書順比較）
                let post_date = p.created_at.get(0..10).unwrap_or("");
                if let Some(df) = filter_from {
                    if post_date.len() < 10 || post_date < df {
                        continue;
                    }
                }
                if let Some(dt) = filter_to {
                    if post_date.len() < 10 || post_date > dt {
                        continue;
                    }
                }
                // 感情タグ絞り込み（撤回済み投稿は emotion_tags が空のため感情検索に一致しない）
                if let Some(ref emo) = filter_emotion {
                    if emo == "neutral" {
                        // タグ無し（既定 neutral）または明示 neutral タグを持つ未撤回投稿
                        if p.retracted
                            || (!p.emotion_tags.is_empty()
                                && !p
                                    .emotion_tags
                                    .iter()
                                    .any(|t| t.eq_ignore_ascii_case("neutral")))
                        {
                            continue;
                        }
                    } else if !p
                        .emotion_tags
                        .iter()
                        .any(|t| t.eq_ignore_ascii_case(emo))
                    {
                        continue;
                    }
                }
                // キーワード絞り込み（撤回済み投稿はプレースホルダ・タイトル・発言者・post_id のみ照合し元本文は照合不能）
                if let Some(ref kw) = filter_keyword {
                    let in_body = p.body.to_ascii_lowercase().contains(kw);
                    let in_title = thread_title.to_ascii_lowercase().contains(kw);
                    let in_speaker = p.speaker_name.to_ascii_lowercase().contains(kw);
                    let in_pid = p.post_id.to_ascii_lowercase().contains(kw);
                    let in_reason = p
                        .retracted_reason
                        .as_deref()
                        .map(|r| r.to_ascii_lowercase().contains(kw))
                        .unwrap_or(false);
                    if !(in_body || in_title || in_speaker || in_pid || in_reason) {
                        continue;
                    }
                }

                if p.retracted {
                    total_retracted += 1;
                    if !query.include_retracted {
                        continue;
                    }
                } else {
                    total_active += 1;
                }

                matched.push(DiaryPostItem {
                    thread_id: p.thread_id,
                    thread_title: thread_title.clone(),
                    post_id: p.post_id,
                    res_no: p.res_no,
                    seq: p.seq,
                    speaker: p.speaker,
                    speaker_name: p.speaker_name,
                    body: if p.retracted {
                        RETRACTED_POST_PLACEHOLDER.to_string()
                    } else {
                        p.body
                    },
                    emotion_tags: if p.retracted {
                        Vec::new()
                    } else {
                        p.emotion_tags
                    },
                    source_kind: p.source_kind,
                    is_demo: p.is_demo,
                    retracted: p.retracted,
                    retracted_at: p.retracted_at,
                    retracted_reason: p.retracted_reason,
                    created_at: p.created_at,
                    can_retract_from_ui: ui_retractable && !p.retracted,
                });
            }
        }

        // 新しい投稿が先頭になるよう決定論的にソート
        matched.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.thread_id.cmp(&a.thread_id))
                .then_with(|| b.res_no.cmp(&a.res_no))
        });

        let total_matched = matched.len();
        let limit = if query.limit == 0 {
            DEFAULT_DIARY_LIMIT
        } else {
            query.limit.clamp(1, MAX_DIARY_LIMIT)
        };
        let offset = query.offset.min(total_matched);
        let end = (offset + limit).min(total_matched);
        let has_more = end < total_matched;
        let items = matched[offset..end].to_vec();

        let mut participants: Vec<DiaryParticipantSummary> = participant_map.into_values().collect();
        participants.sort_by(|a, b| {
            b.can_retract_from_ui
                .cmp(&a.can_retract_from_ui)
                .then_with(|| {
                    (b.active_post_count + b.retracted_post_count)
                        .cmp(&(a.active_post_count + a.retracted_post_count))
                })
                .then_with(|| a.display_name.cmp(&b.display_name))
        });

        DiarySearchResponse {
            items,
            participants,
            total_matched,
            total_active,
            total_retracted,
            scanned_threads,
            has_more,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ai_on_stage_test_{}_{}", tag, Uuid::new_v4().simple()))
    }

    #[test]
    fn persists_posts_and_reloads_across_restart_without_presence_consuming_res_no() {
        let dir = temp_dir("reload");
        let store1 = ConversationStore::new(dir.clone());

        let mut names = HashMap::new();
        names.insert("p_mio".to_string(), "ミオ".to_string());
        names.insert("p_yamato".to_string(), "ヤマト".to_string());

        let meta = store1
            .create_thread(
                "コーヒーと紅茶どっち派？",
                "stage_demo",
                vec!["p_mio".to_string(), "p_yamato".to_string()],
                names,
                5,
                json!({"enabled": true}),
            )
            .unwrap();

        // presence イベントを先に記録しても res_no を消費しない
        store1
            .append_presence(&meta.thread_id, "p_mio", "ミオ", "joined", "online")
            .unwrap();
        store1
            .append_presence(&meta.thread_id, "p_yamato", "ヤマト", "joined", "online")
            .unwrap();

        let p1 = store1
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: Some("p_yamato".to_string()),
                reply_to_post_id: None,
                mentions: vec!["p_yamato".to_string()],
                body: "[happy] 私は断然コーヒー派だよ！".to_string(),
                raw_text: "[happy] 私は断然コーヒー派だよ！".to_string(),
                voice_snapshot: json!({"engine": "chibi-tts", "voice": "mio"}),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();
        assert_eq!(p1.res_no, 1);

        // 再起動を想定して新しい ConversationStore インスタンスから読み戻す
        let store2 = ConversationStore::new(dir.clone());
        let p2 = store2
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_yamato".to_string(),
                speaker_name: "ヤマト".to_string(),
                target: Some("p_mio".to_string()),
                reply_to_post_id: Some(p1.post_id.clone()),
                mentions: vec!["p_mio".to_string()],
                body: "紅茶の香りも負けてないぞ。".to_string(),
                raw_text: "紅茶の香りも負けてないぞ。".to_string(),
                voice_snapshot: json!({"engine": "chibi-tts", "voice": "yamato"}),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: Some("idem-1".to_string()),
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();
        assert_eq!(p2.res_no, 2);

        // 再起動後も同一 (thread_id, speaker, idempotency_key) は重複投稿されない
        let store3 = ConversationStore::new(dir.clone());
        let (dup, is_dup) = store3
            .append_post_idempotent(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_yamato".to_string(),
                speaker_name: "ヤマト".to_string(),
                target: Some("p_mio".to_string()),
                reply_to_post_id: Some(p1.post_id.clone()),
                mentions: vec!["p_mio".to_string()],
                body: "重複送信された本文".to_string(),
                raw_text: "重複送信された本文".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: Some("idem-1".to_string()),
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();
        assert!(is_dup);
        assert_eq!(dup.post_id, p2.post_id);
        assert_eq!(dup.res_no, 2);

        store2
            .append_speech_result(NewSpeechResultInput {
                thread_id: meta.thread_id.clone(),
                post_id: p1.post_id.clone(),
                res_no: p1.res_no,
                speaker: "p_mio".to_string(),
                engine: "chibi-tts".to_string(),
                voice_id: "mio".to_string(),
                speech_started_at: Some("2026-12-22T20:00:00+09:00".to_string()),
                speech_ended_at: Some("2026-12-22T20:00:02+09:00".to_string()),
                duration_ms: Some(1800),
                status: "completed".to_string(),
                reason: None,
            })
            .unwrap();

        let reloaded = store2.load_thread(&meta.thread_id).unwrap();
        assert_eq!(reloaded.posts.len(), 2);
        assert_eq!(reloaded.presence_events.len(), 2);
        assert_eq!(reloaded.posts[0].res_no, 1);
        assert_eq!(reloaded.posts[1].res_no, 2);
        assert_eq!(reloaded.posts[0].emotion_tags, vec!["happy".to_string()]);
        assert_eq!(reloaded.posts[0].speech_status.as_deref(), Some("completed"));

        // 検索とページング確認
        let hits = store2.search_posts("紅茶", None, None, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].res_no, 2);

        let page = store2
            .read_thread_page(&meta.thread_id, Some(1), 10, false)
            .unwrap();
        assert_eq!(page.posts.len(), 1);
        assert_eq!(page.posts[0].res_no, 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tolerates_corrupt_jsonl_lines() {
        let dir = temp_dir("corrupt");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("壊れ行耐性テスト", "stage_demo", vec![], HashMap::new(), 3, json!({}))
            .unwrap();

        let path = store.thread_file_path(&meta.thread_id).unwrap();
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(f, "{{not valid json").unwrap();

        let detail = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(detail.corrupt_lines, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_protocol_limits_on_read_thread_page_and_search() {
        let dir = temp_dir("limits");
        let store = ConversationStore::new(dir.clone());

        // 12 スレッド作成し、うち最新スレッドには 105 件の投稿を入れる
        let long_body = format!("検索対象キーワード:{}", "あ".repeat(150));
        let mut thread_ids = Vec::new();
        for t in 0..12 {
            let meta = store
                .create_thread(
                    &format!("スレッド{:02}", t),
                    "stage_m2",
                    vec![],
                    HashMap::new(),
                    5,
                    json!({}),
                )
                .unwrap();
            // created_at の降順ソートが安定するよう 1ms ずつずらす
            std::thread::sleep(std::time::Duration::from_millis(5));
            let post_count = if t == 11 { 105 } else { 1 };
            for i in 0..post_count {
                store
                    .append_post(NewPostInput {
                        thread_id: meta.thread_id.clone(),
                        speaker: "p_mio".to_string(),
                        speaker_name: "ミオ".to_string(),
                        target: None,
                        reply_to_post_id: None,
                        mentions: vec![],
                        body: if i == 0 {
                            long_body.clone()
                        } else {
                            format!("検索対象キーワード レス{}", i)
                        },
                        raw_text: String::new(),
                        voice_snapshot: json!({}),
                        speech_enabled: false,
                        prefix_decision: "direct_post".to_string(),
                        detected_first_line: String::new(),
                        round: 1,
                        idempotency_key: None,
                        is_demo: false,
                        source_kind: "direct".to_string(),
                    })
                    .unwrap();
            }
            thread_ids.push(meta.thread_id);
        }

        let latest_tid = thread_ids.last().unwrap();
        // board_read_thread: limit=200 指定でも上限 100 件へクランプ
        let page1 = store.read_thread_page(latest_tid, None, 200, false).unwrap();
        assert_eq!(page1.posts.len(), 100);
        assert!(page1.has_more);
        assert_eq!(page1.next_cursor, Some(100));

        let page2 = store
            .read_thread_page(latest_tid, page1.next_cursor, 50, false)
            .unwrap();
        assert_eq!(page2.posts.len(), 5);
        assert!(!page2.has_more);
        assert_eq!(page2.next_cursor, Some(105));

        // board_search: limit=99 指定でも上限 50 件へクランプ、スニペット 120 文字上限
        let hits = store.search_posts("検索対象キーワード", None, None, 99);
        assert_eq!(hits.len(), 50);
        assert!(hits.iter().all(|h| h.snippet.chars().count() <= 120));

        // thread_id 未指定時は直近 10 スレッドまで（最古の 2 スレッドは検索対象外）
        let oldest_hits = store.search_posts("スレッド", None, None, 50);
        let _ = oldest_hits;
        // 最古スレッドに固有キーワードを入れて直近10スレッド外であることを検証
        store
            .append_post(NewPostInput {
                thread_id: thread_ids[0].clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "最古スレッド専用ユニーク語句".to_string(),
                raw_text: String::new(),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();
        assert!(store
            .search_posts("最古スレッド専用ユニーク語句", None, None, 20)
            .is_empty());
        // thread_id を明示指定すれば検索できる
        assert_eq!(
            store
                .search_posts("最古スレッド専用ユニーク語句", Some(&thread_ids[0]), None, 20)
                .len(),
            1
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persists_scene_changed_without_consuming_res_no_and_deduplicates_repeats() {
        let dir = std::env::temp_dir().join(format!("aionstage_scene_{}", Uuid::new_v4().simple()));
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("場面イベント検証", "stage_relay", vec![], HashMap::new(), 3, json!({}))
            .unwrap();

        let (s1, written1) = store
            .append_scene_changed(NewSceneChangeInput {
                thread_id: meta.thread_id.clone(),
                background_kind: "preset".to_string(),
                background_id: "preset_daylight_sky".to_string(),
                dim_override: "auto".to_string(),
                blur_override: "off".to_string(),
                speech_display_mode: "bubble".to_string(),
                layout_preset: "custom".to_string(),
                cast_placements: vec![crate::scene_layouts::CastPlacement {
                    participant_id: "p_mio".to_string(),
                    display_name_hint: Some("ミオ".to_string()),
                    x_pct: 0.32,
                    y_pct: 0.90,
                    scale: 1.15,
                    z_index: 3,
                    display_mode: "circle".to_string(),
                }],
                log_layout: crate::scene_layouts::LogPanelLayout {
                    mode: "dock_left".to_string(),
                    open: true,
                    dock_size: 360,
                    ..Default::default()
                },
                actor: "human".to_string(),
            })
            .unwrap();
        assert!(written1);
        assert_eq!(s1.seq, 2);
        assert_eq!(s1.blur_override, "off");
        assert_eq!(s1.layout_preset, "custom");
        assert_eq!(s1.log_layout.mode, "dock_left");

        // 同一内容の連打は追記スキップされ JSONL が増えない
        let (s1_dup, written_dup) = store
            .append_scene_changed(NewSceneChangeInput {
                thread_id: meta.thread_id.clone(),
                background_kind: "preset".to_string(),
                background_id: "preset_daylight_sky".to_string(),
                dim_override: "auto".to_string(),
                blur_override: "off".to_string(),
                speech_display_mode: "bubble".to_string(),
                layout_preset: "custom".to_string(),
                cast_placements: vec![crate::scene_layouts::CastPlacement {
                    participant_id: "p_mio".to_string(),
                    display_name_hint: Some("ミオ".to_string()),
                    x_pct: 0.32,
                    y_pct: 0.90,
                    scale: 1.15,
                    z_index: 3,
                    display_mode: "circle".to_string(),
                }],
                log_layout: crate::scene_layouts::LogPanelLayout {
                    mode: "dock_left".to_string(),
                    open: true,
                    dock_size: 360,
                    ..Default::default()
                },
                actor: "human".to_string(),
            })
            .unwrap();
        assert!(!written_dup);
        assert_eq!(s1_dup.seq, s1.seq);

        // パストラバーサルや不正な mode は拒否
        assert!(store
            .append_scene_changed(NewSceneChangeInput {
                thread_id: meta.thread_id.clone(),
                background_kind: "user".to_string(),
                background_id: "../etc/passwd".to_string(),
                dim_override: "auto".to_string(),
                blur_override: "off".to_string(),
                speech_display_mode: "bubble".to_string(),
                layout_preset: "auto_even".to_string(),
                cast_placements: vec![],
                log_layout: crate::scene_layouts::LogPanelLayout::default(),
                actor: "human".to_string(),
            })
            .is_err());

        // 投稿は res_no = 1（scene_changed が res_no を消費していないこと）
        let p1 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "テスト".to_string(),
                raw_text: "テスト".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: true,
                source_kind: "local_demo".to_string(),
            })
            .unwrap();
        assert_eq!(p1.res_no, 1);
        assert_eq!(p1.seq, 3);

        let loaded = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(loaded.scene_events.len(), 1);
        assert_eq!(loaded.scene_events[0].background_id, "preset_daylight_sky");
        assert_eq!(loaded.scene_events[0].speech_display_mode, "bubble");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn appends_post_retracted_without_consuming_res_no_and_enforces_owner_only() {
        let dir = temp_dir("retract");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("投稿撤回検証", "stage_relay", vec![], HashMap::new(), 3, json!({}))
            .unwrap();

        let p1 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_alice".to_string(),
                speaker_name: "アリス".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "[happy] 取り消し前の秘密テスト本文".to_string(),
                raw_text: "[happy] 取り消し前の秘密テスト本文".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "mcp_board_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "mcp_board".to_string(),
            })
            .unwrap();
        assert_eq!(p1.res_no, 1);

        // 他者の投稿撤回は fail-closed で拒否
        let err = store
            .append_post_retracted(
                &meta.thread_id,
                Some(&p1.post_id),
                None,
                "p_other",
                Some("悪意の撤回"),
            )
            .unwrap_err();
        assert!(err.contains("FORBIDDEN"));

        // 本人による撤回は成功し、元の post 行は残したまま追記される
        let (ret, newly_written) = store
            .append_post_retracted(
                &meta.thread_id,
                Some(&p1.post_id),
                None,
                "p_alice",
                Some("誤投稿のため"),
            )
            .unwrap();
        assert!(newly_written);
        assert_eq!(ret.res_no, 1);
        assert_eq!(ret.retracted_by, "p_alice");

        // 重複撤回は冪等に既存を返す
        let (ret2, newly_written2) = store
            .append_post_retracted(&meta.thread_id, Some(&p1.post_id), None, "p_alice", None)
            .unwrap();
        assert!(!newly_written2);
        assert_eq!(ret2.seq, ret.seq);

        // 次の投稿は res_no = 2（post_retracted が res_no を消費しないこと）
        let p2 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_alice".to_string(),
                speaker_name: "アリス".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "残る投稿本文".to_string(),
                raw_text: "残る投稿本文".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "mcp_board_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "mcp_board".to_string(),
            })
            .unwrap();
        assert_eq!(p2.res_no, 2);

        // load_thread では撤回済み扱い・本文秘匿、search_posts では非ヒット
        let detail = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(detail.retracted_events.len(), 1);
        assert!(detail.posts[0].retracted);
        assert_eq!(detail.posts[0].body, RETRACTED_POST_PLACEHOLDER);
        assert!(detail.posts[0].raw_text.is_empty());
        assert!(!detail.posts[1].retracted);
        assert!(store
            .search_posts("秘密テスト本文", Some(&meta.thread_id), None, 20)
            .is_empty());

        // タイムラインおよび静的 HTML にも撤回済み本文が漏洩しないこと
        let tl = crate::timeline::build_replay_timeline(&detail, &HashMap::new());
        assert_eq!(tl.cues.len(), 1);
        assert_eq!(tl.cues[0].res_no, 2);
        let rendered = crate::export_html::render_static_html(&detail, &HashMap::new()).unwrap();
        assert!(!rendered.html.contains("秘密テスト本文"));
        assert!(rendered.html.contains("残る投稿本文"));

        // JSONL ファイル自体は追記専用（元の post 行も壊れていないこと）
        let raw_jsonl = fs::read_to_string(store.thread_file_path(&meta.thread_id).unwrap()).unwrap();
        assert!(raw_jsonl.contains("\"type\":\"post\""));
        assert!(raw_jsonl.contains("\"type\":\"post_retracted\""));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn diary_queries_across_threads_and_enforces_ui_retract_ownership_boundary() {
        let dir = temp_dir("diary");
        let store = ConversationStore::new(dir.clone());

        let m1 = store
            .create_thread("朝の雑談", "stage_relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        let m2 = store
            .create_thread("夜の振り返り", "stage_relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();

        let p_mio_1 = store
            .append_post(NewPostInput {
                thread_id: m1.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "[happy] コーヒーがおいしい朝だね！".to_string(),
                raw_text: "[happy] コーヒーがおいしい朝だね！".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();

        let p_lucky = store
            .append_post(NewPostInput {
                thread_id: m1.thread_id.clone(),
                speaker: "m_lucky".to_string(),
                speaker_name: "ラッキー".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "[serious] 外部マスコット本人の発言だよ。".to_string(),
                raw_text: "[serious] 外部マスコット本人の発言だよ。".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "mcp_board_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "mascot_mcp".to_string(),
            })
            .unwrap();

        let _p_mio_2 = store
            .append_post(NewPostInput {
                thread_id: m2.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "[gentle] 紅茶でほっと一息つこう。".to_string(),
                raw_text: "[gentle] 紅茶でほっと一息つこう。".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();

        // UI から他人のローカル投稿撤回は FORBIDDEN
        let err_other = store
            .append_ui_post_retracted(&m1.thread_id, Some(&p_mio_1.post_id), None, "p_yamato", None)
            .unwrap_err();
        assert!(err_other.contains("FORBIDDEN"));

        // UI から外部マスコット本人の投稿撤回は actor 名が一致しても FORBIDDEN
        let err_ext = store
            .append_ui_post_retracted(&m1.thread_id, Some(&p_lucky.post_id), None, "m_lucky", None)
            .unwrap_err();
        assert!(err_ext.contains("FORBIDDEN"));

        // 本人のローカル投稿のみ UI から撤回可能
        let (ret, newly) = store
            .append_ui_post_retracted(
                &m1.thread_id,
                Some(&p_mio_1.post_id),
                None,
                "p_mio",
                Some("言い間違いのため"),
            )
            .unwrap();
        assert!(newly);
        assert_eq!(ret.retracted_by, "p_mio");

        // 既定（include_retracted=false）では未撤回のみ、スレッド横断で 2 件（ラッキー + ミオ2件目）
        let res_active = store.query_diary_posts(&DiaryQuery::default());
        assert_eq!(res_active.scanned_threads, 2);
        assert_eq!(res_active.total_active, 2);
        assert_eq!(res_active.total_retracted, 1);
        assert_eq!(res_active.items.len(), 2);
        assert!(res_active.items.iter().all(|i| !i.retracted));

        // 撤回済み表示 ON でも元本文「コーヒー」は絶対に返らず、プレースホルダ＋理由メタのみ
        let res_all = store.query_diary_posts(&DiaryQuery {
            participant_id: Some("p_mio".to_string()),
            include_retracted: true,
            ..Default::default()
        });
        assert_eq!(res_all.items.len(), 2);
        let retracted_item = res_all.items.iter().find(|i| i.retracted).unwrap();
        assert_eq!(retracted_item.body, RETRACTED_POST_PLACEHOLDER);
        assert!(!retracted_item.body.contains("コーヒー"));
        assert!(retracted_item.emotion_tags.is_empty());
        assert_eq!(retracted_item.retracted_reason.as_deref(), Some("言い間違いのため"));
        assert!(!retracted_item.can_retract_from_ui);

        // 撤回済み元本文キーワード「コーヒー」では検索ヒットしないこと
        let res_kw_secret = store.query_diary_posts(&DiaryQuery {
            keyword: Some("コーヒー".to_string()),
            include_retracted: true,
            ..Default::default()
        });
        assert!(res_kw_secret.items.is_empty());

        // 感情タグ絞り込み（gentle → ミオ2件目のみ、serious → ラッキーのみ）
        let res_gentle = store.query_diary_posts(&DiaryQuery {
            emotion: Some("gentle".to_string()),
            ..Default::default()
        });
        assert_eq!(res_gentle.items.len(), 1);
        assert!(res_gentle.items[0].body.contains("紅茶"));

        // 期間絞り込み（今日の日付範囲ではヒット、未来日では 0 件）
        let today = &p_mio_1.created_at[0..10];
        let res_today = store.query_diary_posts(&DiaryQuery {
            date_from: Some(today.to_string()),
            date_to: Some(today.to_string()),
            ..Default::default()
        });
        assert_eq!(res_today.items.len(), 2);

        let res_future = store.query_diary_posts(&DiaryQuery {
            date_from: Some("2099-01-01".to_string()),
            ..Default::default()
        });
        assert!(res_future.items.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn moderator_change_and_relay_resume_update_events_display_names_and_clear_stopped() {
        let dir = temp_dir("mod_change_resume");
        let store = ConversationStore::new(dir.clone());
        let mut names = HashMap::new();
        names.insert("p_alice".to_string(), "アリス".to_string());
        let meta = store
            .create_thread(
                "司会交代テスト",
                "stage_relay",
                vec!["p_alice".to_string()],
                names,
                10,
                json!({}),
            )
            .unwrap();

        // 1. 初回司会（res_no 0）→ 投稿 1 → 人間停止
        store
            .append_moderator_assigned(&meta.thread_id, "p_alice", "アリス")
            .unwrap();
        store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_alice".to_string(),
                speaker_name: "アリス".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "最初の発言です".to_string(),
                raw_text: "最初の発言です".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: true,
                prefix_decision: "direct".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "mcp_pull".to_string(),
            })
            .unwrap();
        store
            .append_stopped(
                &meta.thread_id,
                StopReason::HumanStop,
                Some("user_stopped"),
                false,
                "停止しました",
                1,
            )
            .unwrap();

        // 2. 停止中に途中参加者（ボブ）へ司会変更
        store
            .append_moderator_assigned(&meta.thread_id, "p_bob", "ボブ")
            .unwrap();
        let d_stopped = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(d_stopped.meta.moderator_id.as_deref(), Some("p_bob"));
        assert_eq!(
            d_stopped.meta.display_names.get("p_bob").map(|s| s.as_str()),
            Some("ボブ")
        );
        assert!(d_stopped.stopped.is_some());
        assert_eq!(d_stopped.moderator_events.len(), 2);
        assert_eq!(d_stopped.moderator_events[0].after_res_no, 0);
        assert_eq!(d_stopped.moderator_events[1].after_res_no, 1);
        assert_eq!(d_stopped.moderator_events[1].moderator_name, "ボブ");

        // 3. リレー再開イベント追記で stopped が解除されること
        store
            .append_relay_resumed(&meta.thread_id, "p_bob", "ボブ")
            .unwrap();
        let d_resumed = store.load_thread(&meta.thread_id).unwrap();
        assert!(d_resumed.stopped.is_none());
        assert_eq!(d_resumed.meta.moderator_id.as_deref(), Some("p_bob"));

        let _ = fs::remove_dir_all(&dir);
    }
}
