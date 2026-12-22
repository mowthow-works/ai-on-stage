//! 参加者アダプタ層（`MascotMcpAdapter` / `LocalDemoRelayAdapter`）
//!
//! 境界原則：
//! - Desktop Mascot 本体のコード変更・設定直読み・単体表示直接命令（`/internal/conversation/enter|exit`）は行わない。
//! - 外部接続先は SSRF 防止のため `127.0.0.1` / `localhost` のみに制限する（fail-closed）。
//! - 送信開始後の失敗・タイムアウト・途中停止はすべて `possible_sent: true` とし自動再送を禁止する。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use stage_core::stop_reason::{classify_send_error_text, StopReason};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::watch;

pub const MCP_SEND_TIMEOUT_SECS: u64 = 25;
pub const MCP_REPLY_POLL_WAIT_SECS: u64 = 15;
pub const MCP_REPLY_TOTAL_TIMEOUT_SECS: u64 = 300;
const MAX_HTTP_HEADER_BYTES: usize = 32 * 1024;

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

/// SSRF 防止：`http://127.0.0.1:<port>/...` または `http://localhost:<port>/...` のみ許可する（fail-closed）。
pub fn validate_local_endpoint_url(raw: &str) -> Result<ParsedLocalEndpoint, String> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return Err("エンドポイントは http://127.0.0.1:<port>/... または http://localhost:<port>/... のみ許可されています".to_string());
    };
    let (host_port, path_part) = match rest.split_once('/') {
        Some((hp, p)) => (hp, format!("/{}", p)),
        None => (rest, "/mcp".to_string()),
    };
    if host_port.contains('@') || host_port.contains('?') || host_port.contains('#') {
        return Err("エンドポイント URL に不正な文字が含まれています".to_string());
    }
    let Some((host_raw, port_str)) = host_port.split_once(':') else {
        return Err("ポート番号を指定してください（例: http://127.0.0.1:18765/mcp）".to_string());
    };
    let host = host_raw.trim().to_ascii_lowercase();
    if host != "127.0.0.1" && host != "localhost" {
        return Err(format!(
            "SSRF 防止のためローカルホスト以外（{}）へは接続できません",
            host_raw
        ));
    }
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
        }
    }
}

#[derive(Debug, Clone)]
pub struct MascotMcpAdapter {
    pub config: MascotMcpAdapterConfig,
    pub endpoint: ParsedLocalEndpoint,
    pub send_timeout: Duration,
    pub reply_poll_wait_secs: u64,
    pub reply_total_timeout: Duration,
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
        })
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

    /// 既存マスコット MCP へ `initialize` → `{prefix}_send_message` → `{prefix}_get_reply` ポーリングを実行する。
    /// 送信リクエスト開始後の失敗・中断はすべて `possible_sent = true` とし自動再送を禁止する。
    pub async fn send_and_get_reply(
        &self,
        prompt: &str,
        mut stop_rx: watch::Receiver<bool>,
    ) -> Result<String, AdapterSendFailure> {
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
                "[happy] いいアイデアだね！（{}往復目）もう一歩だけ掘り下げてみようか。",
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

#[derive(Debug, Clone)]
pub enum ParticipantAdapter {
    MascotMcp(MascotMcpAdapter),
    LocalDemo(LocalDemoRelayAdapter),
}

impl ParticipantAdapter {
    pub fn is_demo(&self) -> bool {
        matches!(self, Self::LocalDemo(_))
    }

    pub fn source_kind(&self) -> &'static str {
        match self {
            Self::MascotMcp(_) => "mascot_mcp",
            Self::LocalDemo(_) => "local_demo",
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

    pub fn list_mascot_public_info(&self) -> Vec<MascotAdapterPublicInfo> {
        self.adapters
            .values()
            .filter_map(|a| match a {
                ParticipantAdapter::MascotMcp(m) => Some(m.config.to_public_info()),
                ParticipantAdapter::LocalDemo(_) => None,
            })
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
        if cl > 0 {
            body.resize(cl, 0);
            reader
                .read_exact(&mut body)
                .await
                .map_err(|e| format!("body read error: {}", e))?;
        }
    } else {
        let _ = reader.read_to_end(&mut body).await;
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
    let addr = format!("127.0.0.1:{}", endpoint.port);
    let body_bytes = serde_json::to_vec(payload).map_err(|e| format!("json error: {}", e))?;
    let mut req = format!(
        "POST {} HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        endpoint.path,
        endpoint.host,
        endpoint.port,
        token,
        body_bytes.len()
    );
    if let Some(sid) = session_id {
        req.push_str(&format!("Mcp-Session-Id: {}\r\n", sid));
    }
    req.push_str("\r\n");

    let fut = async {
        let mut stream = TcpStream::connect(&addr)
            .await
            .map_err(|e| format!("MCP connect {} failed: {}", addr, e))?;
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
        let (code, headers, resp_body) = read_http_response_raw(&mut stream).await?;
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
}
