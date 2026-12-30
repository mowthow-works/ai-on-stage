pub mod adapter;
pub mod avatar_cache;
pub mod discovery;
pub mod irodori_cpu;
pub mod irodori_voice_registry;
pub mod manifest_import;
pub mod membership;
pub mod relay;
pub mod turn_hub;

pub use membership::{
    AutoJoinPolicy, ThreadJoinOutcome, ThreadLeaveOutcome, ThreadMembershipSnapshot,
    ThreadMembershipStore,
};

use chrono::{DateTime, Duration as ChronoDuration, Local};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

pub const STAGE_PROTOCOL_VERSION: &str = "0.2";
pub const PERSONAL_AI_STAGE_EXTENSION_VERSION: &str = "personal_ai_stage/0.1";
pub const STAGE_PROTOCOL_MAJOR: u32 = 0;
pub const DEFAULT_PRESENCE_TTL_SECS: i64 = 30;
pub const MAX_DISPLAY_NAME_CHARS: usize = 32;
pub const MAX_OWNER_LABEL_CHARS: usize = 32;
pub const MAX_IDENTITY_KEY_CHARS: usize = 64;

/// プロトコルバージョン互換性検査（メジャー不一致は fail-closed 拒否）。
pub fn check_protocol_version(client_version: &str) -> Result<(), String> {
    let trimmed = client_version.trim();
    if trimmed.is_empty() {
        return Err("PROTOCOL_VERSION_UNSUPPORTED: stage_protocol_version is required".to_string());
    }
    let Some((major_str, _minor)) = trimmed.split_once('.') else {
        return Err(format!(
            "PROTOCOL_VERSION_UNSUPPORTED: invalid version format '{}'",
            trimmed
        ));
    };
    let Ok(major) = major_str.parse::<u32>() else {
        return Err(format!(
            "PROTOCOL_VERSION_UNSUPPORTED: invalid major version '{}'",
            trimmed
        ));
    };
    if major != STAGE_PROTOCOL_MAJOR {
        return Err(format!(
            "PROTOCOL_VERSION_UNSUPPORTED: unsupported major version {} (server={})",
            major, STAGE_PROTOCOL_VERSION
        ));
    }
    Ok(())
}

/// 権限 4 分離：参照・投稿・リレー参加・読み上げをすべて独立管理する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParticipantPermissions {
    pub can_read: bool,
    pub can_post: bool,
    pub can_relay: bool,
    pub tts_enabled: bool,
}

impl ParticipantPermissions {
    /// 外部参加者の初回接続時デフォルト（参照のみ・fail-closed）。
    pub fn observer_default() -> Self {
        Self {
            can_read: true,
            can_post: false,
            can_relay: false,
            tts_enabled: false,
        }
    }

    /// M1 ローカル舞台参加者向けの既定権限。
    pub fn local_stage_default() -> Self {
        Self {
            can_read: true,
            can_post: true,
            can_relay: true,
            tts_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    LocalDemo,
    Mascot,
    Agent,
    Human,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceState {
    Online,
    Thinking,
    Speaking,
    Away,
    Offline,
}

impl PresenceState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Thinking => "thinking",
            Self::Speaking => "speaking",
            Self::Away => "away",
            Self::Offline => "offline",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParticipantManifest {
    #[serde(default)]
    pub avatar_label: String,
    #[serde(default)]
    pub accent_color: String,
    #[serde(default)]
    pub voice_id: String,
    #[serde(default)]
    pub voice_engine: String,
    #[serde(default)]
    pub role_tagline: String,
    #[serde(default)]
    pub emotions: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_revision: Option<String>,
    #[serde(default)]
    pub has_avatar_sprites: bool,
    #[serde(default)]
    pub supports_render_voice: bool,
}

impl Default for ParticipantManifest {
    fn default() -> Self {
        Self {
            avatar_label: "AI".to_string(),
            accent_color: "#2563eb".to_string(),
            voice_id: "mio".to_string(),
            voice_engine: "chibi-tts".to_string(),
            role_tagline: String::new(),
            emotions: vec!["neutral".to_string(), "happy".to_string(), "serious".to_string()],
            capabilities: Vec::new(),
            avatar_revision: None,
            has_avatar_sprites: false,
            supports_render_voice: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredMascotEndpoint {
    pub endpoint_url: String,
    #[serde(default)]
    pub tool_prefix: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredCapabilitiesRecord {
    /// `"none"` | `"pending_approval"` | `"approved"` | `"rejected"` | `"fallback"`
    pub status: String,
    #[serde(default)]
    pub extension_version: String,
    #[serde(default)]
    pub voice_mode: String,
    #[serde(default)]
    pub voice_fallback: String,
    #[serde(default)]
    pub avatar_mode: String,
    #[serde(default)]
    pub lease_supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mascot_mcp: Option<DeclaredMascotEndpoint>,
    #[serde(default)]
    pub approved_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    pub declared_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
    pub participant_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub display_name: String,
    /// 自己申告の帰属ラベル（UI上では必ず「自己申告」と明示する）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_label: Option<String>,
    /// 任意のクライアント識別子（権限の自動復元・自動承認には絶対に使用しない）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_key: Option<String>,
    pub client_kind: ClientKind,
    pub permissions: ParticipantPermissions,
    pub presence: PresenceState,
    pub manifest: ParticipantManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_capabilities: Option<DeclaredCapabilitiesRecord>,
    pub last_seen_at: String,
}

/// 任意の短いラベル文字列から制御文字・ゼロ幅・方向制御文字を除去し、文字数上限を適用する。
pub fn sanitize_optional_label(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let raw = raw?;
    let cleaned: String = raw
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200B}'..='\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{FEFF}'
                )
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(max_chars).collect())
    }
}

/// 表示名の制御文字・ゼロ幅文字・方向制御文字を除去し、文字数上限を適用する。
pub fn sanitize_display_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200B}'..='\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{FEFF}'
                )
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "Guest".to_string();
    }
    trimmed.chars().take(MAX_DISPLAY_NAME_CHARS).collect()
}

#[derive(Debug, Default)]
pub struct ParticipantRegistry {
    order: Vec<String>,
    participants: HashMap<String, Participant>,
    session_to_participant: HashMap<String, String>,
    last_seen_times: HashMap<String, DateTime<Local>>,
}

impl ParticipantRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// M1 縦切り用の既定 2 名（chibi-tts の標準 2 声 `mio` / `yamato` に対応）を登録する。
    pub fn with_m1_default_duo() -> Self {
        let mut reg = Self::new();
        reg.register_local_participant(
            "p_mio",
            "ミオ",
            ParticipantManifest {
                avatar_label: "M".to_string(),
                accent_color: "#15803d".to_string(),
                voice_id: "mio".to_string(),
                voice_engine: "chibi-tts".to_string(),
                role_tagline: "明るくテンポよく話題を広げる司会役".to_string(),
                emotions: vec![
                    "neutral".to_string(),
                    "happy".to_string(),
                    "surprised".to_string(),
                    "gentle".to_string(),
                ],
                ..ParticipantManifest::default()
            },
        );
        reg.register_local_participant(
            "p_yamato",
            "ヤマト",
            ParticipantManifest {
                avatar_label: "Y".to_string(),
                accent_color: "#0369a1".to_string(),
                voice_id: "yamato".to_string(),
                voice_engine: "chibi-tts".to_string(),
                role_tagline: "落ち着いた視点でツッコミと整理を入れる相方".to_string(),
                emotions: vec![
                    "neutral".to_string(),
                    "happy".to_string(),
                    "serious".to_string(),
                    "thinking".to_string(),
                ],
                ..ParticipantManifest::default()
            },
        );
        reg
    }

    pub fn register_local_participant(
        &mut self,
        participant_id: &str,
        display_name: &str,
        manifest: ParticipantManifest,
    ) -> Participant {
        let now = Local::now();
        let resolved_name = self.deduplicate_display_name(&sanitize_display_name(display_name));
        let p = Participant {
            participant_id: participant_id.to_string(),
            session_id: None,
            display_name: resolved_name,
            owner_label: None,
            identity_key: None,
            client_kind: ClientKind::LocalDemo,
            permissions: ParticipantPermissions::local_stage_default(),
            presence: PresenceState::Online,
            manifest,
            declared_capabilities: None,
            last_seen_at: now.to_rfc3339(),
        };
        if !self.participants.contains_key(participant_id) {
            self.order.push(participant_id.to_string());
        }
        self.participants.insert(participant_id.to_string(), p.clone());
        self.last_seen_times.insert(participant_id.to_string(), now);
        p
    }

    /// UI 自体をクライアントとして舞台へ対等参加する人間参加者（`p_human`）を登録する。
    /// `session_id` は常に `None` であり、外部 MCP（`/mcp`）からは絶対に操作・なりすましできない。
    pub fn register_human_participant(
        &mut self,
        participant_id: &str,
        raw_display_name: &str,
    ) -> Participant {
        let now = Local::now();
        let resolved_name = sanitize_display_name(raw_display_name);
        let p = Participant {
            participant_id: participant_id.to_string(),
            session_id: None,
            display_name: resolved_name,
            owner_label: None,
            identity_key: None,
            client_kind: ClientKind::Human,
            permissions: ParticipantPermissions {
                can_read: true,
                can_post: true,
                can_relay: true,
                tts_enabled: false,
            },
            presence: PresenceState::Online,
            manifest: ParticipantManifest {
                avatar_label: "あなた".to_string(),
                accent_color: "#2563eb".to_string(),
                voice_id: "yamato".to_string(),
                voice_engine: "chibi-tts".to_string(),
                role_tagline: "人間参加者".to_string(),
                ..ParticipantManifest::default()
            },
            declared_capabilities: None,
            last_seen_at: now.to_rfc3339(),
        };
        if !self.participants.contains_key(participant_id) {
            self.order.insert(0, participant_id.to_string());
        }
        self.participants.insert(participant_id.to_string(), p.clone());
        self.last_seen_times.insert(participant_id.to_string(), now);
        p
    }

    pub fn register_mascot_participant(
        &mut self,
        participant_id: Option<&str>,
        raw_display_name: &str,
        manifest: ParticipantManifest,
    ) -> Participant {
        let now = Local::now();
        let pid = participant_id
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("m_{}", &Uuid::new_v4().simple().to_string()[..10]));
        let resolved_name = if self.participants.contains_key(&pid) {
            sanitize_display_name(raw_display_name)
        } else {
            self.deduplicate_display_name(&sanitize_display_name(raw_display_name))
        };
        let p = Participant {
            participant_id: pid.clone(),
            session_id: None,
            display_name: resolved_name,
            owner_label: None,
            identity_key: None,
            client_kind: ClientKind::Mascot,
            permissions: ParticipantPermissions::local_stage_default(),
            presence: PresenceState::Online,
            manifest,
            declared_capabilities: None,
            last_seen_at: now.to_rfc3339(),
        };
        if !self.participants.contains_key(&pid) {
            self.order.push(pid.clone());
        }
        self.participants.insert(pid.clone(), p.clone());
        self.last_seen_times.insert(pid, now);
        p
    }

    pub fn remove_participant(&mut self, participant_id: &str) -> Option<Participant> {
        self.order.retain(|id| id != participant_id);
        self.last_seen_times.remove(participant_id);
        if let Some(p) = self.participants.remove(participant_id) {
            if let Some(ref sid) = p.session_id {
                self.session_to_participant.remove(sid);
            }
            return Some(p);
        }
        None
    }

    /// 外部参加者の `board_hello`（後方互換）を受理する。
    pub fn register_external_hello(
        &mut self,
        protocol_version: &str,
        raw_display_name: &str,
        client_kind: ClientKind,
        manifest: ParticipantManifest,
    ) -> Result<Participant, String> {
        self.register_external_join(
            protocol_version,
            raw_display_name,
            client_kind,
            None,
            None,
            manifest,
        )
    }

    /// 外部参加者の統一入口 `board_join` を受理する。
    /// `participant_id` / `session_id` / 権限はすべてサーバー側で決定し、`identity_key` の有無にかかわらず初回・再接続ともに必ず observer（参照のみ）。
    pub fn register_external_join(
        &mut self,
        protocol_version: &str,
        raw_display_name: &str,
        client_kind: ClientKind,
        raw_owner_label: Option<&str>,
        raw_identity_key: Option<&str>,
        manifest: ParticipantManifest,
    ) -> Result<Participant, String> {
        check_protocol_version(protocol_version)?;
        let now = Local::now();
        let participant_id = format!("p_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let session_id = format!("sess_{}", Uuid::new_v4().simple());
        let resolved_name = self.deduplicate_display_name(&sanitize_display_name(raw_display_name));
        let owner_label = sanitize_optional_label(raw_owner_label, MAX_OWNER_LABEL_CHARS);
        let identity_key = sanitize_optional_label(raw_identity_key, MAX_IDENTITY_KEY_CHARS);

        let p = Participant {
            participant_id: participant_id.clone(),
            session_id: Some(session_id.clone()),
            display_name: resolved_name,
            owner_label,
            identity_key,
            client_kind,
            permissions: ParticipantPermissions::observer_default(),
            presence: PresenceState::Online,
            manifest,
            declared_capabilities: None,
            last_seen_at: now.to_rfc3339(),
        };

        self.order.push(participant_id.clone());
        self.participants.insert(participant_id.clone(), p.clone());
        self.session_to_participant.insert(session_id, participant_id.clone());
        self.last_seen_times.insert(participant_id, now);
        Ok(p)
    }

    pub fn set_declared_capabilities(
        &mut self,
        participant_id: &str,
        record: Option<DeclaredCapabilitiesRecord>,
    ) -> Result<Participant, String> {
        let Some(p) = self.participants.get_mut(participant_id) else {
            return Err("participant not found".to_string());
        };
        p.declared_capabilities = record;
        Ok(p.clone())
    }

    fn deduplicate_display_name(&self, base: &str) -> String {
        let exists = |cand: &str| self.participants.values().any(|p| p.display_name == cand);
        if !exists(base) {
            return base.to_string();
        }
        for idx in 2..=999 {
            let suffix = format!(" #{}", idx);
            let max_base_chars = MAX_DISPLAY_NAME_CHARS.saturating_sub(suffix.chars().count());
            let truncated: String = base.chars().take(max_base_chars).collect();
            let candidate = format!("{}{}", truncated, suffix);
            if !exists(&candidate) {
                return candidate;
            }
        }
        format!("Guest-{}", &Uuid::new_v4().simple().to_string()[..4])
    }

    pub fn list(&self) -> Vec<Participant> {
        self.order
            .iter()
            .filter_map(|id| self.participants.get(id).cloned())
            .collect()
    }

    pub fn get(&self, participant_id: &str) -> Option<&Participant> {
        self.participants.get(participant_id)
    }

    pub fn get_by_session(&self, session_id: &str) -> Option<&Participant> {
        let pid = self.session_to_participant.get(session_id)?;
        self.participants.get(pid)
    }

    /// 本人セッション（`session_id`）に紐づく参加者を明示退出させ、セッションを即失効・アクティブ参加者から除去する。
    pub fn leave_by_session(&mut self, session_id: &str) -> Option<Participant> {
        let pid = self.session_to_participant.remove(session_id)?;
        self.order.retain(|id| id != &pid);
        self.last_seen_times.remove(&pid);
        self.participants.remove(&pid)
    }

    pub fn touch_session(&mut self, session_id: &str) -> Option<Participant> {
        let pid = self.session_to_participant.get(session_id)?.clone();
        let now = Local::now();
        self.last_seen_times.insert(pid.clone(), now);
        if let Some(p) = self.participants.get_mut(&pid) {
            p.last_seen_at = now.to_rfc3339();
            if p.presence == PresenceState::Offline {
                p.presence = PresenceState::Online;
            }
            return Some(p.clone());
        }
        None
    }

    pub fn update_permissions(
        &mut self,
        participant_id: &str,
        permissions: ParticipantPermissions,
    ) -> Result<Participant, String> {
        let Some(p) = self.participants.get_mut(participant_id) else {
            return Err("participant not found".to_string());
        };
        p.permissions = permissions;
        Ok(p.clone())
    }

    pub fn update_presence(
        &mut self,
        participant_id: &str,
        state: PresenceState,
    ) -> Result<Participant, String> {
        let Some(p) = self.participants.get_mut(participant_id) else {
            return Err("participant not found".to_string());
        };
        let now = Local::now();
        p.presence = state;
        p.last_seen_at = now.to_rfc3339();
        self.last_seen_times.insert(participant_id.to_string(), now);
        Ok(p.clone())
    }

    pub fn update_manifest(
        &mut self,
        participant_id: &str,
        updater: impl FnOnce(&mut ParticipantManifest),
    ) -> Result<Participant, String> {
        let Some(p) = self.participants.get_mut(participant_id) else {
            return Err("participant not found".to_string());
        };
        updater(&mut p.manifest);
        Ok(p.clone())
    }

    pub fn sweep_stale_presence(&mut self, now: DateTime<Local>, ttl_secs: i64) -> Vec<Participant> {
        let mut transitioned = Vec::new();
        let ttl = ChronoDuration::seconds(ttl_secs.max(1));
        for (pid, p) in self.participants.iter_mut() {
            // 外部から board_hello したインバウンドセッション（session_id あり）のみ TTL 監視する。
            // ローカルデモ参加者および AI on Stage 側から呼び出す MascotMcpAdapter は対象外。
            if p.session_id.is_none() || p.presence == PresenceState::Offline {
                continue;
            }
            if let Some(&last) = self.last_seen_times.get(pid) {
                if now.signed_duration_since(last) > ttl {
                    p.presence = PresenceState::Offline;
                    transitioned.push(p.clone());
                }
            }
        }
        transitioned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_version_check_is_fail_closed_on_major_mismatch() {
        assert!(check_protocol_version("0.1").is_ok());
        assert!(check_protocol_version("0.2").is_ok());
        assert!(check_protocol_version("1.0").is_err());
        assert!(check_protocol_version("").is_err());
        assert!(check_protocol_version("invalid").is_err());
    }

    #[test]
    fn external_hello_starts_as_observer_and_deduplicates_and_sanitizes_names() {
        let mut reg = ParticipantRegistry::new();
        let p1 = reg
            .register_external_hello(
                "0.1",
                "  Muse\u{200B}\n\t ",
                ClientKind::Mascot,
                ParticipantManifest::default(),
            )
            .unwrap();
        assert_eq!(p1.display_name, "Muse");
        assert!(p1.permissions.can_read);
        assert!(!p1.permissions.can_post);
        assert!(!p1.permissions.can_relay);
        assert!(!p1.permissions.tts_enabled);

        // 同名なりすましはサーバー側で #2 を付与
        let p2 = reg
            .register_external_hello(
                "0.1",
                "Muse",
                ClientKind::Agent,
                ParticipantManifest::default(),
            )
            .unwrap();
        assert_eq!(p2.display_name, "Muse #2");
        assert_ne!(p1.participant_id, p2.participant_id);
    }

    #[test]
    fn permissions_are_separated_into_four_independent_flags() {
        let mut reg = ParticipantRegistry::new();
        let p = reg
            .register_external_hello("0.1", "AgentA", ClientKind::Agent, ParticipantManifest::default())
            .unwrap();
        // 投稿だけ許可してもリレーや読み上げは OFF のまま
        let updated = reg
            .update_permissions(
                &p.participant_id,
                ParticipantPermissions {
                    can_read: true,
                    can_post: true,
                    can_relay: false,
                    tts_enabled: false,
                },
            )
            .unwrap();
        assert!(updated.permissions.can_post);
        assert!(!updated.permissions.can_relay);
        assert!(!updated.permissions.tts_enabled);
    }

    #[test]
    fn mascot_adapter_participant_is_not_marked_offline_by_inbound_ttl_sweep() {
        let mut reg = ParticipantRegistry::new();
        let mascot = reg.register_mascot_participant(None, "ラッキー", ParticipantManifest::default());
        let ext = reg
            .register_external_hello("0.1", "ExtAgent", ClientKind::Agent, ParticipantManifest::default())
            .unwrap();

        let future = Local::now() + ChronoDuration::seconds(120);
        let swept = reg.sweep_stale_presence(future, 30);
        assert_eq!(swept.len(), 1);
        assert_eq!(swept[0].participant_id, ext.participant_id);
        assert_eq!(reg.get(&mascot.participant_id).unwrap().presence, PresenceState::Online);
        assert_eq!(reg.get(&ext.participant_id).unwrap().presence, PresenceState::Offline);
    }
}
