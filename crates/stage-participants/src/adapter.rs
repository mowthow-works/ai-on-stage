//! 参加者アダプタ層（`MascotMcpAdapter` / `LocalDemoRelayAdapter`）
//!
//! 境界原則：
//! - Desktop Mascot 本体のコード変更・設定直読み・単体表示直接命令（`/internal/conversation/enter|exit`）は行わない。
//! - 外部接続先は SSRF 防止のため `127.0.0.1` / `localhost` のみに制限する（fail-closed）。
//! - 送信開始後の失敗・タイムアウト・途中停止はすべて `possible_sent: true` とし自動再送を禁止する。

use crate::avatar_cache::{decode_base64_bounded, AvatarSpriteInput};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use stage_core::rate_pacer::{ParticipantRatePacer, RatePacerConfig};
use stage_core::stop_reason::{classify_send_error_text, StopReason};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{watch, Semaphore};

pub const MCP_SEND_TIMEOUT_SECS: u64 = 25;
pub const MCP_REPLY_POLL_WAIT_SECS: u64 = 15;
pub const MCP_REPLY_TOTAL_TIMEOUT_SECS: u64 = 300;
pub const MCP_STAGE_PROFILE_TIMEOUT_SECS: u64 = 15;
pub const MCP_RENDER_SPEECH_TIMEOUT_SECS: u64 = 20;
pub const MAX_RENDER_TEXT_CHARS: usize = 500;
pub const MAX_RENDER_DURATION_SECS: u64 = 30;
pub const MAX_RENDER_AUDIO_BYTES: usize = 10 * 1024 * 1024; // 10 MB
pub const DEFAULT_STAGE_LEASE_TTL_SECS: u64 = 45;
pub const STAGE_LEASE_RENEW_INTERVAL_SECS: u64 = 5;
const MAX_HTTP_HEADER_BYTES: usize = 32 * 1024;
const MAX_DEFAULT_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_ASSET_HTTP_BODY_BYTES: usize = 24 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterSendFailure {
    /// 送信リクエスト発行前の中断（再送懸念なし）
    UserStopped,
    /// 送信リクエスト発行後または返信待ち中の中断（相手へ送信済みの可能性あり＝自動再送禁止）
    UserStoppedDuringSend { target_name: String },
    /// 8 分類済みエラー
    Classified {
        reason: StopReason,
        sub_reason: Option<&'static str>,
        possible_sent: bool,
        detail: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLocalEndpoint {
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// SSRF 防止：`http://127.0.0.1:<port>/...`、`http://localhost:<port>/...`、または `http://[::1]:<port>/...` のみ許可する（fail-closed）。
pub fn validate_local_endpoint_url(raw: &str) -> Result<ParsedLocalEndpoint, String> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return Err("エンドポイントは http://127.0.0.1:<port>/... / http://localhost:<port>/... / http://[::1]:<port>/... のみ許可されています".to_string());
    };
    let (host_port, path_part) = match rest.split_once('/') {
        Some((hp, p)) => (hp, format!("/{}", p)),
        None => (rest, "/mcp".to_string()),
    };
    if host_port.contains('@') || host_port.contains('?') || host_port.contains('#') {
        return Err("エンドポイント URL に不正な文字が含まれています".to_string());
    }
    let (host, port_str) = if let Some(after_bracket) = host_port.strip_prefix("[::1]:") {
        ("::1".to_string(), after_bracket)
    } else {
        let Some((host_raw, port_str)) = host_port.split_once(':') else {
            return Err("ポート番号を指定してください（例: http://127.0.0.1:18765/mcp）".to_string());
        };
        let h = host_raw.trim().to_ascii_lowercase();
        if h != "127.0.0.1" && h != "localhost" {
            return Err(format!(
                "SSRF 防止のためローカルホスト以外（{}）へは接続できません",
                host_raw
            ));
        }
        (h, port_str)
    };
    let port = port_str
        .trim()
        .parse::<u16>()
        .map_err(|_| format!("ポート番号が不正です: {}", port_str))?;
    if port == 0 {
        return Err("ポート番号 0 は指定できません".to_string());
    }
    Ok(ParsedLocalEndpoint {
        host,
        port,
        path: if path_part.is_empty() {
            "/mcp".to_string()
        } else {
            path_part
        },
    })
}

pub fn validate_tool_prefix(prefix: &str) -> Result<String, String> {
    let trimmed = prefix.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Ok(String::new());
    }
    if trimmed.len() > 32 {
        return Err("tool_prefix は 32 文字以内で指定してください（例: muse / gemini）".to_string());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("tool_prefix には英数字・_・- のみ使用できます".to_string());
    }
    Ok(trimmed.to_string())
}

/// `tools/list` の一覧から `{prefix}_send_message` と `{prefix}_get_reply` のペアを自動検出する。
pub fn detect_tool_prefix_from_tools(tools: &[String]) -> Option<String> {
    for t in tools {
        if let Some(prefix) = t.strip_suffix("_send_message") {
            let reply_name = format!("{}_get_reply", prefix);
            if !prefix.is_empty() && tools.iter().any(|x| x == &reply_name) {
                return Some(prefix.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MascotMcpAdapterConfig {
    pub participant_id: String,
    pub display_name: String,
    pub endpoint_url: String,
    pub auth_token: String,
    pub tool_prefix: String,
    pub voice_id: String,
    pub accent_color: String,
    #[serde(default)]
    pub persist_token: bool,
    #[serde(default)]
    pub supports_stage_profile: bool,
    #[serde(default)]
    pub supports_render_voice: bool,
    #[serde(default)]
    pub supports_stage_participation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_revision: Option<String>,
    /// 能力申告承認時に固定された許可ツール一覧（空でない場合は未申告ツール呼出を fail-closed 拒否）。
    #[serde(default)]
    pub approved_tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MascotAdapterPublicInfo {
    pub participant_id: String,
    pub display_name: String,
    pub endpoint_url: String,
    pub token_masked: String,
    pub tool_prefix: String,
    pub voice_id: String,
    pub accent_color: String,
    pub persist_token: bool,
    #[serde(default)]
    pub supports_stage_profile: bool,
    #[serde(default)]
    pub supports_render_voice: bool,
    #[serde(default)]
    pub supports_stage_participation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_revision: Option<String>,
    /// 能力申告承認時に固定された許可ツール一覧（空でない場合は未申告ツール呼出を fail-closed 拒否）。
    #[serde(default)]
    pub approved_tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StageParticipationResponse {
    pub active: bool,
    #[serde(default)]
    pub lease_id: Option<String>,
    #[serde(default)]
    pub expires_in_secs: u64,
    #[serde(default)]
    pub mascot_hidden: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MascotStageProfilePayload {
    #[serde(default)]
    pub profile_revision: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub accent_color: Option<String>,
    #[serde(default)]
    pub role_tagline: Option<String>,
    #[serde(default)]
    pub voice_hint: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub avatar_sprites: Vec<AvatarSpriteInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderedMascotSpeech {
    pub mime: String,
    pub audio_base64: String,
    #[serde(default)]
    pub sample_rate: Option<u32>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub lip_sync_envelope: Option<Vec<f32>>,
}

impl MascotMcpAdapterConfig {
    pub fn to_public_info(&self) -> MascotAdapterPublicInfo {
        let masked = if self.auth_token.len() >= 8 {
            format!(
                "{}••••{}",
                &self.auth_token[..4],
                &self.auth_token[self.auth_token.len() - 4..]
            )
        } else if self.auth_token.is_empty() {
            "（未設定）".to_string()
        } else {
            "••••••••".to_string()
        };
        MascotAdapterPublicInfo {
            participant_id: self.participant_id.clone(),
            display_name: self.display_name.clone(),
            endpoint_url: self.endpoint_url.clone(),
            token_masked: masked,
            tool_prefix: self.tool_prefix.clone(),
            voice_id: self.voice_id.clone(),
            accent_color: self.accent_color.clone(),
            persist_token: self.persist_token,
            supports_stage_profile: self.supports_stage_profile,
            supports_render_voice: self.supports_render_voice,
            supports_stage_participation: self.supports_stage_participation,
            avatar_revision: self.avatar_revision.clone(),
            approved_tools: self.approved_tools.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct MascotWakeTarget {
    job_id: String,
    expires_at: Instant,
    handled: bool,
}

struct MascotWakePoll<'a> {
    target: &'a std::sync::Mutex<Option<MascotWakeTarget>>,
    keep_unknown: bool,
}

impl Drop for MascotWakePoll<'_> {
    fn drop(&mut self) {
        if !self.keep_unknown {
            if let Ok(mut target) = self.target.lock() {
                *target = None;
            }
        }
    }
}

fn mascot_wake_state(response: &Value, job_id: &str) -> Option<&'static str> {
    let state = response.pointer("/result/structuredContent")?;
    if state["job_id"].as_str() != Some(job_id) || state["wake_available"].as_bool() != Some(true) {
        return None;
    }
    match state["wait_state"].as_str()? {
        "stalled_suspect" => Some("stalled_suspect"),
        "unknown" => Some("unknown"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct MascotMcpAdapter {
    pub config: MascotMcpAdapterConfig,
    pub endpoint: ParsedLocalEndpoint,
    pub send_timeout: Duration,
    pub reply_poll_wait_secs: u64,
    pub reply_total_timeout: Duration,
    wake_target: std::sync::Arc<std::sync::Mutex<Option<MascotWakeTarget>>>,
}

impl MascotMcpAdapter {
    pub fn new(mut config: MascotMcpAdapterConfig) -> Result<Self, String> {
        let endpoint = validate_local_endpoint_url(&config.endpoint_url)?;
        config.tool_prefix = validate_tool_prefix(&config.tool_prefix)?;
        config.auth_token = config.auth_token.trim().to_string();
        if config.auth_token.is_empty() {
            return Err("Bearer トークンを入力してください".to_string());
        }
        Ok(Self {
            config,
            endpoint,
            send_timeout: Duration::from_secs(MCP_SEND_TIMEOUT_SECS),
            reply_poll_wait_secs: MCP_REPLY_POLL_WAIT_SECS,
            reply_total_timeout: Duration::from_secs(MCP_REPLY_TOTAL_TIMEOUT_SECS),
            wake_target: Default::default(),
        })
    }

    /// 能力申告承認時に固定されたツール許可リストを検証する（空の場合は従来手動接続のため全許可）。
    pub fn verify_tool_allowed(&self, tool_name: &str) -> Result<(), String> {
        if self.config.approved_tools.is_empty() {
            return Ok(());
        }
        if self.config.approved_tools.iter().any(|t| t == tool_name) {
            Ok(())
        } else {
            Err(format!(
                "未承認またはツール構成ドリフト検知により {} の呼び出しを拒否しました（再承認が必要です）",
                tool_name
            ))
        }
    }

    /// 能力申告承認用：任意機能ツール（`*_get_stage_profile` / `*_render_speech` / `*_stage_participation` / `*_send_message`）を `tools/list` から検証する。
    pub async fn probe_optional_mascot_tools(&self) -> Result<(String, Vec<String>), String> {
        let init_payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "ai-on-stage", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        let (code, headers, _) = post_mcp_jsonrpc(
            &self.endpoint,
            &self.config.auth_token,
            None,
            &init_payload,
            Duration::from_secs(5),
        )
        .await?;
        if code != 200 {
            return Err(format!("MCP initialize failed with HTTP {}", code));
        }
        let sid = headers.get("mcp-session-id").cloned();

        let list_payload = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        });
        let (code2, _, list_val) = post_mcp_jsonrpc(
            &self.endpoint,
            &self.config.auth_token,
            sid.as_deref(),
            &list_payload,
            Duration::from_secs(5),
        )
        .await?;
        if code2 != 200 {
            return Err(format!("MCP tools/list failed with HTTP {}", code2));
        }

        let tools: Vec<String> = list_val
            .get("result")
            .and_then(|r| r.get("tools"))
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("name").and_then(|n| n.as_str()).map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let resolved_prefix = if !self.config.tool_prefix.is_empty() {
            self.config.tool_prefix.clone()
        } else {
            detect_tool_prefix_from_tools(&tools)
                .or_else(|| {
                    for suffix in ["_get_stage_profile", "_render_speech", "_stage_participation"] {
                        for t in &tools {
                            if let Some(p) = t.strip_suffix(suffix) {
                                if !p.is_empty() {
                                    return Some(p.to_string());
                                }
                            }
                        }
                    }
                    None
                })
                .ok_or_else(|| {
                    format!(
                        "対応するマスコット拡張ツールが見つかりませんでした（検出: {}）",
                        if tools.is_empty() {
                            "なし".to_string()
                        } else {
                            tools.join(", ")
                        }
                    )
                })?
        };

        Ok((resolved_prefix, tools))
    }

    /// 接続テストを実行し、確定した `tool_prefix`（自動検出含む）と検出ツール一覧を返す。
    pub async fn health_check(&self) -> Result<(String, Vec<String>), String> {
        let init_payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "ai-on-stage", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        let (code, headers, _) = post_mcp_jsonrpc(
            &self.endpoint,
            &self.config.auth_token,
            None,
            &init_payload,
            Duration::from_secs(5),
        )
        .await?;
        if code != 200 {
            return Err(format!("MCP initialize failed with HTTP {}", code));
        }
        let sid = headers.get("mcp-session-id").cloned();

        let list_payload = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        });
        let (code2, _, list_val) = post_mcp_jsonrpc(
            &self.endpoint,
            &self.config.auth_token,
            sid.as_deref(),
            &list_payload,
            Duration::from_secs(5),
        )
        .await?;
        if code2 != 200 {
            return Err(format!("MCP tools/list failed with HTTP {}", code2));
        }

        let tools: Vec<String> = list_val
            .get("result")
            .and_then(|r| r.get("tools"))
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("name").and_then(|n| n.as_str()).map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let resolved_prefix = if self.config.tool_prefix.is_empty() {
            detect_tool_prefix_from_tools(&tools).ok_or_else(|| {
                format!(
                    "マスコット用の *_send_message / *_get_reply ツールを自動検出できませんでした（検出: {}）",
                    if tools.is_empty() { "なし".to_string() } else { tools.join(", ") }
                )
            })?
        } else {
            let send_tool = format!("{}_send_message", self.config.tool_prefix);
            let reply_tool = format!("{}_get_reply", self.config.tool_prefix);
            if !tools.is_empty() && (!tools.contains(&send_tool) || !tools.contains(&reply_tool)) {
                return Err(format!(
                    "必要なツール（{} / {}）が見つかりません（検出: {}）",
                    send_tool,
                    reply_tool,
                    tools.join(", ")
                ));
            }
            self.config.tool_prefix.clone()
        };

        Ok((resolved_prefix, tools))
    }

    pub fn clear_wake_target(&self) {
        if let Ok(mut target) = self.wake_target.lock() {
            *target = None;
        }
    }

    pub fn wake_job_id(&self) -> Option<String> {
        self.wake_target.lock().ok()?.as_ref()
            .filter(|target| !target.handled && target.expires_at > Instant::now())
            .map(|target| target.job_id.clone())
    }

    pub async fn open_stalled_session(&self, job_id: &str, lease_id: &str) -> Result<String, String> {
        if self.wake_job_id().as_deref() != Some(job_id) {
            return Err("この送信の画面確認は終了しました。".to_string());
        }
        let provider = &self.config.tool_prefix;
        let mut endpoint = self.endpoint.clone();
        endpoint.path = "/internal/stage/wake_session".to_string();
        let payload = json!({
            "job_id": job_id,
            "provider": provider,
            "participant_id": format!("{provider}_stage_bridge"),
            "lease_id": lease_id,
        });
        let (code, _, response) = post_mcp_jsonrpc(
            &endpoint, &self.config.auth_token, None, &payload, Duration::from_secs(5),
        ).await?;
        if response["provider"].as_str() != Some(provider.as_str()) {
            return Err("対象マスコットから画面確認結果を取得できませんでした。".to_string());
        }
        let message = response["next_action_text"].as_str()
            .ok_or_else(|| format!("画面確認結果がありません（HTTP {code}）。"))?;
        if matches!(response["next_action_code"].as_str(), Some("opened_foreground" | "already_focused" | "target_unavailable")) {
            let mut target = self.wake_target.lock().map_err(|_| "画面確認の状態を取得できませんでした。".to_string())?;
            if let Some(target) = target.as_mut().filter(|target| target.job_id == job_id) {
                target.handled = true;
            }
        }
        Ok(message.to_string())
    }

    /// 既存マスコット MCP へ `initialize` → `{prefix}_send_message` → `{prefix}_get_reply` ポーリングを実行する。
    /// 送信リクエスト開始後の失敗・中断はすべて `possible_sent = true` とし自動再送を禁止する。
    pub async fn send_and_get_reply(
        &self,
        prompt: &str,
        mut stop_rx: watch::Receiver<bool>,
        supports_wake: bool,
    ) -> Result<String, AdapterSendFailure> {
        self.clear_wake_target();
        let mut wake_poll = MascotWakePoll { target: &self.wake_target, keep_unknown: false };
        if *stop_rx.borrow() {
            return Err(AdapterSendFailure::UserStopped);
        }

        // 1. initialize（送信前なので中断時 possible_sent=false）
        let init_payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "ai-on-stage", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        let (code, headers, _) = tokio::select! {
            biased;
            _ = wait_for_stop(&mut stop_rx) => return Err(AdapterSendFailure::UserStopped),
            res = post_mcp_jsonrpc(&self.endpoint, &self.config.auth_token, None, &init_payload, Duration::from_secs(10)) => {
                res.map_err(|e| AdapterSendFailure::Classified {
                    reason: StopReason::HostError,
                    sub_reason: Some("mcp_initialize_failed"),
                    possible_sent: false,
                    detail: format!("{} への MCP 初期化に失敗しました: {}", self.config.display_name, e),
                })?
            }
        };
        if code != 200 {
            return Err(AdapterSendFailure::Classified {
                reason: StopReason::HostError,
                sub_reason: Some("mcp_initialize_http_error"),
                possible_sent: false,
                detail: format!("{} の MCP 初期化が HTTP {} を返しました", self.config.display_name, code),
            });
        }
        let sid = headers.get("mcp-session-id").cloned();

        if *stop_rx.borrow() {
            return Err(AdapterSendFailure::UserStopped);
        }

        // 2. {prefix}_send_message（ここから先は中断・失敗時 possible_sent = true）
        let send_tool = format!("{}_send_message", self.config.tool_prefix);
        let send_payload = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": send_tool,
                "arguments": { "text": prompt }
            }
        });

        let (send_code, _, send_rpc) = tokio::select! {
            biased;
            _ = wait_for_stop(&mut stop_rx) => {
                return Err(AdapterSendFailure::UserStoppedDuringSend {
                    target_name: self.config.display_name.clone(),
                });
            }
            res = post_mcp_jsonrpc(&self.endpoint, &self.config.auth_token, sid.as_deref(), &send_payload, self.send_timeout) => {
                res.map_err(|e| {
                    let (reason, possible_sent, sub) = classify_send_error_text(&e);
                    AdapterSendFailure::Classified {
                        reason,
                        sub_reason: sub,
                        possible_sent: possible_sent || reason == StopReason::Timeout || reason == StopReason::SendUncertain,
                        detail: format!("{} への送信に失敗しました: {}", self.config.display_name, e),
                    }
                })?
            }
        };
        if send_code != 200 {
            return Err(AdapterSendFailure::Classified {
                reason: StopReason::SendUncertain,
                sub_reason: Some("send_http_error"),
                possible_sent: true,
                detail: format!(
                    "{} への送信が HTTP {} を返しました（自動再送しません）",
                    self.config.display_name, send_code
                ),
            });
        }

        let (send_text, send_is_err) = parse_mcp_tool_result(&send_rpc).map_err(|e| {
            AdapterSendFailure::Classified {
                reason: StopReason::SendUncertain,
                sub_reason: Some("send_parse_error"),
                possible_sent: true,
                detail: e,
            }
        })?;

        if send_is_err {
            let (reason, possible_sent, sub) = classify_send_error_text(&send_text);
            return Err(AdapterSendFailure::Classified {
                reason,
                sub_reason: sub,
                possible_sent,
                detail: send_text,
            });
        }

        let Some(job_id) = extract_mcp_job_id(&send_text) else {
            return Err(AdapterSendFailure::Classified {
                reason: StopReason::SendUncertain,
                sub_reason: Some("missing_job_id"),
                possible_sent: true,
                detail: format!(
                    "{} の送信応答から job_id を取得できませんでした（自動再送しません）: {}",
                    self.config.display_name,
                    send_text.chars().take(120).collect::<String>()
                ),
            });
        };

        // 3. {prefix}_get_reply ポーリング（最大 reply_total_timeout、中断・失敗時はすべて possible_sent = true）
        let reply_tool = format!("{}_get_reply", self.config.tool_prefix);
        let wake_expires_at = Instant::now() + Duration::from_secs(300);
        let deadline = Instant::now() + self.reply_total_timeout;
        let mut req_id: u64 = 10;

        loop {
            if *stop_rx.borrow() {
                return Err(AdapterSendFailure::UserStoppedDuringSend {
                    target_name: self.config.display_name.clone(),
                });
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(AdapterSendFailure::Classified {
                    reason: StopReason::Timeout,
                    sub_reason: Some("reply_total_timeout"),
                    possible_sent: true,
                    detail: format!(
                        "{} からの返信待ちが上限（{}秒）を超過しました（自動再送しません）",
                        self.config.display_name,
                        self.reply_total_timeout.as_secs()
                    ),
                });
            }

            let wait_secs = self
                .reply_poll_wait_secs
                .min(if supports_wake { 2 } else { u64::MAX })
                .min(remaining.as_secs().max(1))
                .max(1);
            let rpc_timeout = Duration::from_secs(wait_secs + 15);
            req_id += 1;

            let reply_payload = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "tools/call",
                "params": {
                    "name": reply_tool,
                    "arguments": {
                        "job_id": job_id,
                        "wait_seconds": wait_secs
                    }
                }
            });

            let (r_code, _, r_rpc) = tokio::select! {
                biased;
                _ = wait_for_stop(&mut stop_rx) => {
                    return Err(AdapterSendFailure::UserStoppedDuringSend {
                        target_name: self.config.display_name.clone(),
                    });
                }
                res = post_mcp_jsonrpc(&self.endpoint, &self.config.auth_token, sid.as_deref(), &reply_payload, rpc_timeout) => {
                    res.map_err(|e| AdapterSendFailure::Classified {
                        reason: StopReason::SendUncertain,
                        sub_reason: Some("reply_transport_error"),
                        possible_sent: true,
                        detail: format!("{} の返信取得に失敗しました（自動再送しません）: {}", self.config.display_name, e),
                    })?
                }
            };

            if r_code != 200 {
                return Err(AdapterSendFailure::Classified {
                    reason: StopReason::SendUncertain,
                    sub_reason: Some("reply_http_error"),
                    possible_sent: true,
                    detail: format!(
                        "{} の返信取得が HTTP {} を返しました（自動再送しません）",
                        self.config.display_name, r_code
                    ),
                });
            }

            let (reply_text, is_err) = parse_mcp_tool_result(&r_rpc).map_err(|e| {
                AdapterSendFailure::Classified {
                    reason: StopReason::SendUncertain,
                    sub_reason: Some("reply_parse_error"),
                    possible_sent: true,
                    detail: e,
                }
            })?;

            if supports_wake {
                let wake_state = mascot_wake_state(&r_rpc, &job_id);
                if let Ok(mut target) = self.wake_target.lock() {
                    let handled = target.as_ref().is_some_and(|target| target.job_id == job_id && target.handled);
                    *target = wake_state.or(handled.then_some("handled")).map(|_| MascotWakeTarget {
                        job_id: job_id.clone(),
                        expires_at: wake_expires_at,
                        handled,
                    });
                }
                wake_poll.keep_unknown = wake_state == Some("unknown") && is_err;
            }
            match classify_mcp_reply_response(&reply_text, is_err) {
                McpReplyClass::Pending => continue,
                McpReplyClass::Completed(text) => return Ok(text),
                McpReplyClass::Error { reason, detail } => {
                    return Err(AdapterSendFailure::Classified {
                        reason,
                        sub_reason: Some("reply_tool_error"),
                        possible_sent: true,
                        detail,
                    });
                }
            }
        }
    }

    /// 公開プロトコル `{prefix}_get_stage_profile` を呼び出し、立ち絵・口パク画像と公開プロフィールを取得する。
    pub async fn fetch_stage_profile(&self) -> Result<MascotStageProfilePayload, String> {
        let tool_name = format!("{}_get_stage_profile", self.config.tool_prefix);
        self.verify_tool_allowed(&tool_name)?;
        let init_payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "ai-on-stage", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        let (code, headers, _) = post_mcp_jsonrpc_bounded(
            &self.endpoint,
            &self.config.auth_token,
            None,
            &init_payload,
            Duration::from_secs(5),
            MAX_DEFAULT_HTTP_BODY_BYTES,
        )
        .await?;
        if code != 200 {
            return Err(format!("MCP initialize failed with HTTP {}", code));
        }
        let sid = headers.get("mcp-session-id").cloned();

        let tool_name = format!("{}_get_stage_profile", self.config.tool_prefix);
        let call_payload = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": {}
            }
        });
        let (code2, _, rpc_val) = post_mcp_jsonrpc_bounded(
            &self.endpoint,
            &self.config.auth_token,
            sid.as_deref(),
            &call_payload,
            Duration::from_secs(MCP_STAGE_PROFILE_TIMEOUT_SECS),
            MAX_ASSET_HTTP_BODY_BYTES,
        )
        .await?;
        if code2 != 200 {
            return Err(format!("{} failed with HTTP {}", tool_name, code2));
        }
        let (text, is_err) = parse_mcp_tool_result(&rpc_val)?;
        if is_err {
            return Err(format!("{} error: {}", tool_name, text));
        }
        serde_json::from_str::<MascotStageProfilePayload>(text.trim())
            .map_err(|e| format!("{} JSON 解析エラー: {}", tool_name, e))
    }

    /// 公開プロトコル `{prefix}_render_speech` を呼び出し、合成済み WAV 音声のみを取得する（参照音声は非移転）。
    /// 濫用防止としてテキスト長上限・再生時間上限・同時実行数 1（直列）・参加者別レート制限・10MB サイズ上限を強制する。
    pub async fn render_speech(
        &self,
        text: &str,
        emotion: &str,
        max_duration_secs: u64,
        concurrency_limiter: &Semaphore,
        rate_pacer: &Mutex<ParticipantRatePacer>,
        rate_cfg: RatePacerConfig,
    ) -> Result<RenderedMascotSpeech, String> {
        self.render_speech_with_timeout(
            text,
            emotion,
            max_duration_secs,
            Duration::from_secs(MCP_RENDER_SPEECH_TIMEOUT_SECS),
            concurrency_limiter,
            rate_pacer,
            rate_cfg,
        )
        .await
    }

    pub async fn render_speech_with_timeout(
        &self,
        text: &str,
        emotion: &str,
        max_duration_secs: u64,
        request_timeout: Duration,
        concurrency_limiter: &Semaphore,
        rate_pacer: &Mutex<ParticipantRatePacer>,
        rate_cfg: RatePacerConfig,
    ) -> Result<RenderedMascotSpeech, String> {
        let trimmed: String = text.trim().chars().take(MAX_RENDER_TEXT_CHARS).collect();
        if trimmed.is_empty() {
            return Err("render_speech 対象テキストが空です".to_string());
        }
        let clamped_dur = max_duration_secs.clamp(1, MAX_RENDER_DURATION_SECS);
        let safe_emotion: String = emotion
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_lowercase() || *c == '_' || *c == '-')
            .take(24)
            .collect();
        let safe_emotion = if safe_emotion.is_empty() {
            "neutral".to_string()
        } else {
            safe_emotion
        };

        // 1. 許可リスト検証・参加者別レート制限チェック
        let tool_name = format!("{}_render_speech", self.config.tool_prefix);
        self.verify_tool_allowed(&tool_name)?;
        {
            let wait = {
                let mut pacer = rate_pacer
                    .lock()
                    .map_err(|_| "render_pacer lock poisoned".to_string())?;
                let now = Instant::now();
                let w = pacer.compute_wait(&self.config.participant_id, now, rate_cfg);
                if w.is_zero() {
                    pacer.record_send(&self.config.participant_id, now);
                }
                w
            };
            if !wait.is_zero() {
                // 文単位先読みの高速連続呼び出しによる微小間隔（<= 250ms）のみ平滑待機し、窓上限超過は即拒否する
                if wait <= Duration::from_millis(250) {
                    tokio::time::sleep(wait).await;
                    let mut pacer = rate_pacer
                        .lock()
                        .map_err(|_| "render_pacer lock poisoned".to_string())?;
                    let now2 = Instant::now();
                    let w2 = pacer.compute_wait(&self.config.participant_id, now2, rate_cfg);
                    if !w2.is_zero() {
                        return Err(format!(
                            "render_speech レート上限超過（{}ms 後に再試行可能）",
                            w2.as_millis()
                        ));
                    }
                    pacer.record_send(&self.config.participant_id, now2);
                } else {
                    return Err(format!(
                        "render_speech レート上限超過（{}ms 後に再試行可能）",
                        wait.as_millis()
                    ));
                }
            }
        }

        // 2. 同時実行数 1 の直列化セマフォ（待機上限 2 秒で超過時は即フォールバック可能にする）
        let _permit = tokio::time::timeout(Duration::from_secs(2), concurrency_limiter.acquire())
            .await
            .map_err(|_| "render_speech 同時実行上限（1）でビジーのためフォールバックします".to_string())?
            .map_err(|_| "render_speech limiter closed".to_string())?;

        // 3. initialize → tools/call {prefix}_render_speech
        let init_payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "ai-on-stage", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        let (code, headers, _) = post_mcp_jsonrpc_bounded(
            &self.endpoint,
            &self.config.auth_token,
            None,
            &init_payload,
            Duration::from_secs(5),
            MAX_DEFAULT_HTTP_BODY_BYTES,
        )
        .await?;
        if code != 200 {
            return Err(format!("MCP initialize failed with HTTP {}", code));
        }
        let sid = headers.get("mcp-session-id").cloned();

        let tool_name = format!("{}_render_speech", self.config.tool_prefix);
        let call_payload = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": {
                    "text": trimmed,
                    "emotion": safe_emotion,
                    "max_duration_secs": clamped_dur
                }
            }
        });
        let clamped_req_timeout = request_timeout.clamp(
            Duration::from_secs(2),
            Duration::from_secs(MCP_RENDER_SPEECH_TIMEOUT_SECS),
        );
        let (code2, _, rpc_val) = post_mcp_jsonrpc_bounded(
            &self.endpoint,
            &self.config.auth_token,
            sid.as_deref(),
            &call_payload,
            clamped_req_timeout,
            MAX_ASSET_HTTP_BODY_BYTES,
        )
        .await?;
        if code2 != 200 {
            return Err(format!("{} failed with HTTP {}", tool_name, code2));
        }
        let (resp_text, is_err) = parse_mcp_tool_result(&rpc_val)?;
        if is_err {
            return Err(format!("{} error: {}", tool_name, resp_text));
        }
        let parsed: RenderedMascotSpeech = serde_json::from_str(resp_text.trim())
            .map_err(|e| format!("{} JSON 解析エラー: {}", tool_name, e))?;

        // 4. 音声サイズ上限（10MB）および WAV マジックバイト検証（RIFF....WAVE）
        let decoded = decode_base64_bounded(&parsed.audio_base64, MAX_RENDER_AUDIO_BYTES)?;
        if decoded.len() < 12 || &decoded[0..4] != b"RIFF" || &decoded[8..12] != b"WAVE" {
            return Err("render_speech 応答が有効な WAV データではありません".to_string());
        }

        Ok(RenderedMascotSpeech {
            mime: "audio/wav".to_string(),
            audio_base64: parsed.audio_base64,
            sample_rate: parsed.sample_rate,
            duration_ms: parsed.duration_ms,
            lip_sync_envelope: parsed.lip_sync_envelope,
        })
    }

    /// 公開プロトコル `{prefix}_stage_participation` へ舞台参加リース（enter / renew / leave）を通知する。
    /// 単体マスコットの非表示・吹き出し/読み上げ抑止・復帰はマスコット側の自律制御に委ねる。
    pub async fn stage_participation(
        &self,
        action: &str,
        lease_id: Option<&str>,
        ttl_secs: u64,
        stage_name: &str,
    ) -> Result<StageParticipationResponse, String> {
        let tool_name = format!("{}_stage_participation", self.config.tool_prefix);
        self.verify_tool_allowed(&tool_name)?;
        let init_payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "ai-on-stage", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        let (code, headers, _) = post_mcp_jsonrpc_bounded(
            &self.endpoint,
            &self.config.auth_token,
            None,
            &init_payload,
            Duration::from_secs(3),
            MAX_DEFAULT_HTTP_BODY_BYTES,
        )
        .await?;
        if code != 200 {
            return Err(format!("MCP initialize failed with HTTP {}", code));
        }
        let sid = headers.get("mcp-session-id").cloned();

        let tool_name = format!("{}_stage_participation", self.config.tool_prefix);
        let mut args = serde_json::Map::new();
        args.insert("action".to_string(), json!(action));
        args.insert("ttl_secs".to_string(), json!(ttl_secs));
        args.insert("stage_name".to_string(), json!(stage_name));
        if let Some(lid) = lease_id {
            args.insert("lease_id".to_string(), json!(lid));
        }

        let call_payload = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": Value::Object(args)
            }
        });
        let (code2, _, rpc_val) = post_mcp_jsonrpc_bounded(
            &self.endpoint,
            &self.config.auth_token,
            sid.as_deref(),
            &call_payload,
            Duration::from_secs(4),
            MAX_DEFAULT_HTTP_BODY_BYTES,
        )
        .await?;
        if code2 != 200 {
            return Err(format!("{} failed with HTTP {}", tool_name, code2));
        }
        let (resp_text, is_err) = parse_mcp_tool_result(&rpc_val)?;
        if is_err {
            return Err(format!("{} error: {}", tool_name, resp_text));
        }
        serde_json::from_str::<StageParticipationResponse>(resp_text.trim())
            .map_err(|e| format!("{} JSON 解析エラー: {}", tool_name, e))
    }
}

/// ローカルデモ参加者用のリレーアダプタ（実 AI と誤認されないよう `is_demo = true` を明示する）。
#[derive(Debug, Clone)]
pub struct LocalDemoRelayAdapter {
    pub participant_id: String,
    pub display_name: String,
    pub delay: Duration,
}

impl LocalDemoRelayAdapter {
    pub fn new(participant_id: impl Into<String>, display_name: impl Into<String>) -> Self {
        Self {
            participant_id: participant_id.into(),
            display_name: display_name.into(),
            delay: Duration::from_millis(350),
        }
    }

    pub async fn generate_reply(
        &self,
        next_partner_name: Option<&str>,
        topic: &str,
        round: u32,
        max_rounds: u32,
        mut stop_rx: watch::Receiver<bool>,
    ) -> Result<String, AdapterSendFailure> {
        if *stop_rx.borrow() {
            return Err(AdapterSendFailure::UserStopped);
        }
        if !self.delay.is_zero() {
            tokio::select! {
                biased;
                _ = wait_for_stop(&mut stop_rx) => return Err(AdapterSendFailure::UserStopped),
                _ = tokio::time::sleep(self.delay) => {}
            }
        }
        let body = if round == 1 {
            format!(
                "[happy] 「{}」について話そう！{}としての最初の意見を出してみるよ。",
                topic, self.display_name
            )
        } else if round >= max_rounds {
            format!(
                "[gentle] なるほど、面白い視点だったね！お題「{}」のまとめとして、このあたりで一区切りにしよう。",
                topic
            )
        } else {
            format!(
                "[happy] いいアイデアだね！（{}巡目）もう一歩だけ掘り下げてみようか。",
                round
            )
        };

        if let Some(partner) = next_partner_name {
            Ok(format!("{}に返信して\n{}", partner, body))
        } else {
            Ok(body)
        }
    }
}

/// 掲示板 MCP 一本化（Issue #7）経由で参加する外部 AI / マスコット用のプル型リレーアダプタ。
/// ターン配布は `PullTurnHub`（`board_wait_for_turn` + `board_post`）で行い、
/// 人間が能力申告を承認した場合のみ `mascot_enhancement` で実声・立ち絵・舞台参加リースを強化利用する。
#[derive(Debug, Clone)]
pub struct PullTurnAdapter {
    pub participant_id: String,
    pub display_name: String,
    pub mascot_enhancement: Option<MascotMcpAdapter>,
}

#[derive(Debug, Clone)]
pub enum ParticipantAdapter {
    MascotMcp(MascotMcpAdapter),
    LocalDemo(LocalDemoRelayAdapter),
    PullTurn(PullTurnAdapter),
}

impl ParticipantAdapter {
    pub fn is_demo(&self) -> bool {
        matches!(self, Self::LocalDemo(_))
    }

    pub fn source_kind(&self) -> &'static str {
        match self {
            Self::MascotMcp(_) => "mascot_mcp",
            Self::LocalDemo(_) => "local_demo",
            Self::PullTurn(_) => "mcp_pull",
        }
    }

    pub fn mascot_adapter(&self) -> Option<&MascotMcpAdapter> {
        match self {
            Self::MascotMcp(m) => Some(m),
            Self::PullTurn(p) => p.mascot_enhancement.as_ref(),
            Self::LocalDemo(_) => None,
        }
    }
}

#[derive(Default)]
pub struct AdapterStore {
    adapters: HashMap<String, ParticipantAdapter>,
}

impl AdapterStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_m1_demo_duo() -> Self {
        let mut s = Self::new();
        s.insert(
            "p_mio".to_string(),
            ParticipantAdapter::LocalDemo(LocalDemoRelayAdapter::new("p_mio", "ミオ")),
        );
        s.insert(
            "p_yamato".to_string(),
            ParticipantAdapter::LocalDemo(LocalDemoRelayAdapter::new("p_yamato", "ヤマト")),
        );
        s
    }

    pub fn insert(&mut self, participant_id: String, adapter: ParticipantAdapter) {
        self.adapters.insert(participant_id, adapter);
    }

    pub fn remove(&mut self, participant_id: &str) -> Option<ParticipantAdapter> {
        self.adapters.remove(participant_id)
    }

    pub fn get(&self, participant_id: &str) -> Option<ParticipantAdapter> {
        self.adapters.get(participant_id).cloned()
    }

    pub fn has_adapter(&self, participant_id: &str) -> bool {
        self.adapters.contains_key(participant_id)
    }

    pub fn get_mascot_adapter(&self, participant_id: &str) -> Option<MascotMcpAdapter> {
        self.adapters
            .get(participant_id)
            .and_then(|a| a.mascot_adapter().cloned())
    }

    pub fn attach_mascot_enhancement(
        &mut self,
        participant_id: &str,
        mascot: MascotMcpAdapter,
    ) -> bool {
        if let Some(ParticipantAdapter::PullTurn(p)) = self.adapters.get_mut(participant_id) {
            p.mascot_enhancement = Some(mascot);
            return true;
        }
        false
    }

    pub fn clear_mascot_enhancement(&mut self, participant_id: &str) -> bool {
        if let Some(ParticipantAdapter::PullTurn(p)) = self.adapters.get_mut(participant_id) {
            let had = p.mascot_enhancement.take().is_some();
            return had;
        }
        false
    }

    pub fn list_mascot_public_info(&self) -> Vec<MascotAdapterPublicInfo> {
        self.adapters
            .values()
            .filter_map(|a| a.mascot_adapter().map(|m| m.config.to_public_info()))
            .collect()
    }

    /// `persist_token == true` のマスコット接続のみを `adapters.json` へ保存する（既定オフ）。
    pub fn save_persisted_adapters(&self, path: &Path) -> Result<(), String> {
        let items: Vec<&MascotMcpAdapterConfig> = self
            .adapters
            .values()
            .filter_map(|a| match a {
                ParticipantAdapter::MascotMcp(m) if m.config.persist_token => Some(&m.config),
                _ => None,
            })
            .collect();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create_dir_all error: {}", e))?;
        }
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let body =
            serde_json::to_string_pretty(&items).map_err(|e| format!("serialize error: {}", e))?;
        fs::write(&tmp, body).map_err(|e| format!("write error: {}", e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("rename error: {}", e)
        })
    }

    pub fn load_persisted_configs(path: &Path) -> Vec<MascotMcpAdapterConfig> {
        let Ok(raw) = fs::read_to_string(path) else {
            return Vec::new();
        };
        serde_json::from_str::<Vec<MascotMcpAdapterConfig>>(&raw).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpReplyClass {
    Pending,
    Completed(String),
    Error { reason: StopReason, detail: String },
}

pub fn extract_mcp_job_id(text: &str) -> Option<String> {
    let idx = text.find("job_id:")?;
    let rest = text[idx + "job_id:".len()..].trim_start();
    let token: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    if token.len() >= 8 {
        Some(token)
    } else {
        None
    }
}

pub fn classify_mcp_reply_response(text: &str, is_error: bool) -> McpReplyClass {
    if is_error {
        let lower = text.to_ascii_lowercase();
        let reason = if text.contains("[DELIVERY_UNCONFIRMED]")
            || text.contains("[SEND_STALLED_IDLE]")
        {
            StopReason::SendUncertain
        } else if text.contains("確認画面")
            || text.contains("CAPTCHA")
            || text.contains("チャレンジ")
            || text.contains("未ログイン")
            || text.contains("ログイン")
            || lower.contains("challenge")
        {
            StopReason::LoginRequired
        } else if text.contains("タイムアウト") || lower.contains("timeout") {
            StopReason::Timeout
        } else if text.contains("レート上限") || lower.contains("rate_limit") {
            StopReason::RateLimited
        } else {
            StopReason::SendUncertain
        };
        return McpReplyClass::Error {
            reason,
            detail: text.trim().to_string(),
        };
    }
    let trimmed = text.trim();
    if trimmed.starts_with("status: pending") {
        return McpReplyClass::Pending;
    }
    McpReplyClass::Completed(text.to_string())
}

async fn wait_for_stop(stop_rx: &mut watch::Receiver<bool>) {
    while !*stop_rx.borrow() {
        if stop_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

fn parse_mcp_tool_result(rpc_val: &Value) -> Result<(String, bool), String> {
    if let Some(err) = rpc_val.get("error") {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("JSON-RPC error");
        return Ok((msg.to_string(), true));
    }
    let Some(res) = rpc_val.get("result") else {
        return Err("MCP response missing result".to_string());
    };
    let is_error = res.get("isError").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut texts = Vec::new();
    if let Some(arr) = res.get("content").and_then(|c| c.as_array()) {
        for item in arr {
            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                texts.push(t.to_string());
            }
        }
    }
    Ok((texts.join("\n"), is_error))
}

async fn read_http_response_raw(
    stream: &mut TcpStream,
    max_body_bytes: usize,
) -> Result<(u16, HashMap<String, String>, Vec<u8>), String> {
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    let n = reader
        .read_line(&mut status_line)
        .await
        .map_err(|e| format!("read status error: {}", e))?;
    if n == 0 {
        return Err("connection closed before status line".to_string());
    }
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid HTTP status line: {}", status_line.trim()))?;

    let mut headers = HashMap::new();
    let mut total_head = status_line.len();
    loop {
        let mut line = String::new();
        let bytes = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("read header error: {}", e))?;
        if bytes == 0 {
            break;
        }
        total_head += bytes;
        if total_head > MAX_HTTP_HEADER_BYTES {
            return Err("response headers too large".to_string());
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let mut body = Vec::new();
    if headers
        .get("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false)
    {
        loop {
            let mut size_line = String::new();
            let b = reader
                .read_line(&mut size_line)
                .await
                .map_err(|e| format!("chunk size error: {}", e))?;
            if b == 0 {
                break;
            }
            let size_hex = size_line.trim().split(';').next().unwrap_or("0");
            let chunk_len = usize::from_str_radix(size_hex, 16)
                .map_err(|_| format!("invalid chunk size: {}", size_hex))?;
            if chunk_len == 0 {
                break;
            }
            if body.len().saturating_add(chunk_len) > max_body_bytes {
                return Err(format!(
                    "HTTP response body exceeds max size ({} bytes)",
                    max_body_bytes
                ));
            }
            let mut chunk = vec![0u8; chunk_len];
            reader
                .read_exact(&mut chunk)
                .await
                .map_err(|e| format!("chunk body error: {}", e))?;
            body.extend_from_slice(&chunk);
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf).await;
        }
    } else if let Some(cl_str) = headers.get("content-length") {
        let cl = cl_str
            .trim()
            .parse::<usize>()
            .map_err(|_| "invalid content-length".to_string())?;
        if cl > max_body_bytes {
            return Err(format!(
                "HTTP response Content-Length {} exceeds max size ({} bytes)",
                cl, max_body_bytes
            ));
        }
        if cl > 0 {
            body.resize(cl, 0);
            reader
                .read_exact(&mut body)
                .await
                .map_err(|e| format!("body read error: {}", e))?;
        }
    } else {
        let mut limited = reader.take((max_body_bytes + 1) as u64);
        let _ = limited.read_to_end(&mut body).await;
        if body.len() > max_body_bytes {
            return Err(format!(
                "HTTP response body exceeds max size ({} bytes)",
                max_body_bytes
            ));
        }
    }

    Ok((status_code, headers, body))
}

async fn post_mcp_jsonrpc(
    endpoint: &ParsedLocalEndpoint,
    token: &str,
    session_id: Option<&str>,
    payload: &Value,
    timeout: Duration,
) -> Result<(u16, HashMap<String, String>, Value), String> {
    post_mcp_jsonrpc_bounded(
        endpoint,
        token,
        session_id,
        payload,
        timeout,
        MAX_DEFAULT_HTTP_BODY_BYTES,
    )
    .await
}

async fn post_mcp_jsonrpc_bounded(
    endpoint: &ParsedLocalEndpoint,
    token: &str,
    session_id: Option<&str>,
    payload: &Value,
    timeout: Duration,
    max_body_bytes: usize,
) -> Result<(u16, HashMap<String, String>, Value), String> {
    let host_header = if endpoint.host.contains(':') {
        format!("[{}]:{}", endpoint.host, endpoint.port)
    } else {
        format!("{}:{}", endpoint.host, endpoint.port)
    };
    let body_bytes = serde_json::to_vec(payload).map_err(|e| format!("json error: {}", e))?;
    let mut req = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        endpoint.path,
        host_header,
        token,
        body_bytes.len()
    );
    if let Some(sid) = session_id {
        req.push_str(&format!("Mcp-Session-Id: {}\r\n", sid));
    }
    req.push_str("\r\n");

    let fut = async {
        // 解決先アドレスが確実にループバック（127.0.0.1 / ::1）であることを接続前に検証（DNS リバインディング対策）
        let resolved: Vec<std::net::SocketAddr> =
            tokio::net::lookup_host((endpoint.host.as_str(), endpoint.port))
                .await
                .map_err(|e| format!("MCP resolve {} failed: {}", host_header, e))?
                .collect();
        if resolved.is_empty() {
            return Err(format!("MCP resolve {} returned no addresses", host_header));
        }
        if resolved.iter().any(|addr| !addr.ip().is_loopback()) {
            return Err(format!(
                "SSRF 防止のため非ループバック IP へ解決される接続先（{}）は拒否されました",
                host_header
            ));
        }
        let target_addr = resolved
            .iter()
            .find(|a| a.is_ipv4())
            .copied()
            .unwrap_or(resolved[0]);

        let mut stream = TcpStream::connect(target_addr)
            .await
            .map_err(|e| format!("MCP connect {} failed: {}", target_addr, e))?;
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| format!("write head error: {}", e))?;
        stream
            .write_all(&body_bytes)
            .await
            .map_err(|e| format!("write body error: {}", e))?;
        stream
            .flush()
            .await
            .map_err(|e| format!("flush error: {}", e))?;
        let (code, headers, resp_body) = read_http_response_raw(&mut stream, max_body_bytes).await?;
        if (300..=399).contains(&code) {
            return Err(format!(
                "セキュリティ上 HTTP リダイレクト（HTTP {}）は禁止されています",
                code
            ));
        }
        let json_val: Value = serde_json::from_slice(&resp_body).map_err(|e| {
            format!(
                "invalid MCP JSON (status {}): {}",
                code, e
            )
        })?;
        Ok((code, headers, json_val))
    };

    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| format!("MCP request timeout ({}s)", timeout.as_secs()))?
}

#[cfg(test)]
mod tests {
    #[test]
    fn stage_wake_requires_structured_state_and_matching_job() {
        let payload = |state, available| json!({"result": {"structuredContent": {
            "wait_state": state, "wake_available": available, "job_id": "current"
        }}});
        assert_eq!(mascot_wake_state(&payload("stalled_suspect", true), "current"), Some("stalled_suspect"));
        assert_eq!(mascot_wake_state(&payload("unknown", true), "current"), Some("unknown"));
        assert_eq!(mascot_wake_state(&payload("pending", true), "current"), None);
        assert_eq!(mascot_wake_state(&payload("unknown", false), "current"), None);
        assert_eq!(mascot_wake_state(&payload("stalled_suspect", true), "old"), None);
        assert_eq!(mascot_wake_state(&json!({"result": {"content": [{"text": "wait_state: stalled_suspect"}]}}), "current"), None);
    }


    use super::*;

    #[test]
    fn rejects_non_local_endpoints_for_ssrf_safety() {
        assert!(validate_local_endpoint_url("http://127.0.0.1:18765/mcp").is_ok());
        assert!(validate_local_endpoint_url("http://localhost:18766/mcp").is_ok());
        assert!(validate_local_endpoint_url("http://192.168.1.10:18765/mcp").is_err());
        assert!(validate_local_endpoint_url("https://example.com:443/mcp").is_err());
        assert!(validate_local_endpoint_url("http://127.0.0.1:0/mcp").is_err());
    }

    #[test]
    fn auto_detects_tool_prefix_from_tools_list() {
        let muse_tools = vec![
            "muse_send_message".to_string(),
            "muse_get_reply".to_string(),
        ];
        assert_eq!(detect_tool_prefix_from_tools(&muse_tools), Some("muse".to_string()));

        let gemini_tools = vec![
            "gemini_send_message".to_string(),
            "gemini_get_reply".to_string(),
        ];
        assert_eq!(
            detect_tool_prefix_from_tools(&gemini_tools),
            Some("gemini".to_string())
        );

        assert_eq!(
            detect_tool_prefix_from_tools(&["other_tool".to_string()]),
            None
        );
    }

    #[tokio::test]
    async fn mock_mcp_stage_profile_and_render_speech_with_abuse_guards() {
        use crate::avatar_cache::{encode_base64, AvatarCacheStore};
        use stage_core::rate_pacer::RatePacerConfig;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        // 最小有効 PNG (64x64) と 最小有効 WAV ヘッダーを作成
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&64u32.to_be_bytes());
        png.extend_from_slice(&64u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 1, 2, 3, 4]);
        let png_b64 = encode_base64(&png);

        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&36u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&[1, 0, 1, 0, 0x80, 0x3e, 0, 0, 0, 0x7d, 0, 0, 2, 0, 16, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&0u32.to_le_bytes());
        let wav_b64 = encode_base64(&wav);

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let png_b64 = png_b64.clone();
                let wav_b64 = wav_b64.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = req.split("\r\n\r\n").nth(1).unwrap_or("{}");
                    let val: Value = serde_json::from_str(body).unwrap_or_else(|_| json!({}));
                    let method = val.get("method").and_then(|v| v.as_str()).unwrap_or("");
                    let resp_json = if method == "initialize" {
                        json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26"}})
                    } else if method == "tools/list" {
                        json!({"jsonrpc":"2.0","id":2,"result":{"tools":[
                            {"name":"muse_send_message"},
                            {"name":"muse_get_reply"},
                            {"name":"muse_get_stage_profile"},
                            {"name":"muse_render_speech"},
                            {"name":"muse_stage_participation"}
                        ]}})
                    } else if method == "tools/call" {
                        let name = val["params"]["name"].as_str().unwrap_or("");
                        if name == "muse_get_stage_profile" {
                            let inner = json!({
                                "profile_revision": "rev_1",
                                "display_name": "ラッキー",
                                "accent_color": "#7c3aed",
                                "avatar_sprites": [
                                    {"emotion": "neutral", "mouth": "closed", "data_base64": png_b64},
                                    {"emotion": "happy", "mouth": "open", "data_base64": png_b64}
                                ]
                            })
                            .to_string();
                            json!({"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":inner}]}})
                        } else if name == "muse_render_speech" {
                            let text_arg = val["params"]["arguments"]["text"].as_str().unwrap_or("");
                            let inner = if text_arg.contains("BAD_WAV") {
                                json!({"mime":"audio/wav","audio_base64": encode_base64(b"NOT_A_WAV_FILE")}).to_string()
                            } else {
                                json!({"mime":"audio/wav","audio_base64": wav_b64, "sample_rate": 16000, "duration_ms": 800}).to_string()
                            };
                            json!({"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":inner}]}})
                        } else if name == "muse_stage_participation" {
                            let action = val["params"]["arguments"]["action"].as_str().unwrap_or("");
                            let inner = match action {
                                "enter" | "renew" => json!({"active":true,"lease_id":"lease_mock_1","expires_in_secs":45,"mascot_hidden":true}).to_string(),
                                _ => json!({"active":false,"lease_id":null,"expires_in_secs":0,"mascot_hidden":false,"reason":"stage_leave"}).to_string(),
                            };
                            json!({"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":inner}]}})
                        } else {
                            json!({"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"not found"}})
                        }
                    } else {
                        json!({"jsonrpc":"2.0","id":1,"result":{}})
                    };
                    let body_str = resp_json.to_string();
                    let http = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: s1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body_str.len(),
                        body_str
                    );
                    let _ = sock.write_all(http.as_bytes()).await;
                });
            }
        });

        let adapter = MascotMcpAdapter::new(MascotMcpAdapterConfig {
            participant_id: "m_mock".to_string(),
            display_name: "ラッキー".to_string(),
            endpoint_url: format!("http://127.0.0.1:{}/mcp", port),
            auth_token: "test_token_12345".to_string(),
            tool_prefix: "auto".to_string(),
            voice_id: "mio".to_string(),
            accent_color: "#7c3aed".to_string(),
            persist_token: false,
            supports_stage_profile: false,
            supports_render_voice: false,
            supports_stage_participation: false,
            avatar_revision: None,
            approved_tools: vec![],
        })
        .unwrap();

        let (prefix, tools) = adapter.health_check().await.unwrap();
        assert_eq!(prefix, "muse");
        assert!(tools.contains(&"muse_get_stage_profile".to_string()));
        assert!(tools.contains(&"muse_render_speech".to_string()));
        assert!(tools.contains(&"muse_stage_participation".to_string()));

        let mut ready_cfg = adapter.config.clone();
        ready_cfg.tool_prefix = prefix;
        ready_cfg.supports_stage_profile = true;
        ready_cfg.supports_render_voice = true;
        ready_cfg.supports_stage_participation = true;
        let ready = MascotMcpAdapter::new(ready_cfg).unwrap();

        // 舞台参加リース enter -> renew -> leave の往復検証
        let ent = ready
            .stage_participation("enter", None, 45, "AI on Stage")
            .await
            .unwrap();
        assert!(ent.active && ent.mascot_hidden);
        let lid = ent.lease_id.unwrap();
        let ren = ready
            .stage_participation("renew", Some(&lid), 45, "AI on Stage")
            .await
            .unwrap();
        assert!(ren.active);
        let lv = ready
            .stage_participation("leave", Some(&lid), 45, "AI on Stage")
            .await
            .unwrap();
        assert!(!lv.active && !lv.mascot_hidden);

        // プロフィール取得 → 安全アバターキャッシュ保存
        let prof = ready.fetch_stage_profile().await.unwrap();
        assert_eq!(prof.avatar_sprites.len(), 2);
        let cache_dir =
            std::env::temp_dir().join(format!("aionstage_mock_av_{}", uuid::Uuid::new_v4().simple()));
        let cache = AvatarCacheStore::new(cache_dir.clone());
        let saved = cache
            .store_sprites("m_mock", prof.profile_revision.as_deref(), &prof.avatar_sprites)
            .unwrap();
        assert_eq!(saved.sprites.len(), 2);

        // render_speech 成功 + WAV マジックバイト検証 + レート制限確認
        let limiter = Semaphore::new(1);
        let pacer = Mutex::new(ParticipantRatePacer::default());
        let rate_cfg = RatePacerConfig {
            min_interval: Duration::from_millis(500),
            window: Duration::from_secs(60),
            max_per_window: 10,
        };
        let speech = ready
            .render_speech("テスト発話", "happy", 60, &limiter, &pacer, rate_cfg)
            .await
            .unwrap();
        assert_eq!(speech.mime, "audio/wav");
        assert_eq!(speech.duration_ms, Some(800));

        // 連打はレート制限で fail-closed 拒否
        assert!(ready
            .render_speech("連打テスト", "neutral", 10, &limiter, &pacer, rate_cfg)
            .await
            .is_err());

        // 間隔を空けて不正 WAV はマジックバイト検証で拒否
        tokio::time::sleep(Duration::from_millis(550)).await;
        assert!(ready
            .render_speech("BAD_WAV", "neutral", 10, &limiter, &pacer, rate_cfg)
            .await
            .is_err());

        server.abort();
        let _ = fs::remove_dir_all(&cache_dir);
    }
}
