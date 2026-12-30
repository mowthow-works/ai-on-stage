//! ローカル自動発見 MCP ブリッジ（`stdio → HTTP` 中継）
//!
//! - `%LOCALAPPDATA%\AIonStage\mcp_server.json`（ユーザー専用ディレクトリ）から最新ポート・トークンを自動取得
//! - `127.0.0.1` / `localhost` ループバック限定・リダイレクト禁止・トークン非露出
//! - NDJSON（改行区切り JSON）および `Content-Length` ヘッダ方式の両方を自動判別して同一形式で応答
//! - AI on Stage 再起動によるポート・トークン変更時は最大 1 回だけ自動再読込して追従

use crate::server::McpServerInfo;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const MAX_CONSECUTIVE_BRIDGE_HEARTBEAT_ERRORS: u32 = 3;
const DEFAULT_BRIDGE_HEARTBEAT_INTERVAL_SECS: u64 = 10;

pub const MAX_INFO_FILE_BYTES: u64 = 16 * 1024;
pub const MAX_BRIDGE_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
const HTTP_CONNECT_TIMEOUT_SECS: u64 = 3;
const HTTP_IO_TIMEOUT_SECS: u64 = 60; // board_wait_for_turn 最大45秒を余裕をもって許容

pub const ERR_CODE_AUTH_FAILED: i64 = -32001;
pub const ERR_CODE_NOT_RUNNING: i64 = -32002;
pub const ERR_CODE_BRIDGE_SECURITY: i64 = -32003;
pub const ERR_CODE_POSSIBLE_SENT: i64 = -32004;

pub const MSG_NOT_RUNNING: &str =
    "AI on Stage が起動していません。アプリを起動してから再度お試しください";
pub const MSG_AUTH_MISMATCH: &str =
    "認証トークンが一致しません。AI on Stage を再起動するか、画面から接続状態を確認してください";
pub const MSG_POSSIBLE_SENT_NO_RETRY: &str =
    "通信が途中で切れました。二重送信防止のため自動再送は行っていません。スレッドの最新状態を確認してください";

/// 応答途切れ（`IoError`）時に 1 回だけ自動再送して安全か判定する（fail-closed）。
/// - `ConnectFailed` / `401` はサーバー側の JSON-RPC 処理に到達していないため全メソッド再送可。
/// - `IoError`（送信後に応答が途切れた）は読み取り・待機系のみ再送可とし、`board_post` 等の書き込み系や未知ツールは二重送信防止のため再送しない。
pub fn is_safe_to_retry_on_io_error(rpc: &Value) -> bool {
    let method = rpc.get("method").and_then(|v| v.as_str()).unwrap_or("");
    match method {
        "initialize"
        | "ping"
        | "tools/list"
        | "resources/list"
        | "resources/templates/list"
        | "prompts/list" => true,
        "tools/call" => {
            let tool_name = rpc
                .get("params")
                .and_then(|p| p.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            matches!(
                tool_name,
                "board_read_thread"
                    | "board_read_post"
                    | "board_search"
                    | "board_heartbeat"
                    | "board_wait_for_turn"
            )
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdioFraming {
    Ndjson,
    ContentLength,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedMcpTarget {
    pub pid: u32,
    pub port: u16,
    pub auth_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InfoLoadError {
    NotFound,
    SecurityViolation(String),
    InvalidFormat(String),
}

/// `endpoint_url` が厳密に `http://127.0.0.1:<port>/mcp` または `http://localhost:<port>/mcp` であることを検証し、ポート番号を返す。
pub fn parse_verified_loopback_mcp_endpoint(url: &str) -> Result<u16, String> {
    let trimmed = url.trim();
    if trimmed.contains('@') || trimmed.contains('?') || trimmed.contains('#') {
        return Err("endpoint_url に許可されない文字が含まれています".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("http://127.0.0.1:") {
        r
    } else if let Some(r) = lower.strip_prefix("http://localhost:") {
        r
    } else {
        return Err("endpoint_url はループバック HTTP (127.0.0.1 / localhost) のみ許可されています".to_string());
    };
    let Some(port_str) = rest.strip_suffix("/mcp") else {
        return Err("endpoint_url のパスは /mcp のみ許可されています".to_string());
    };
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("endpoint_url のポート番号が不正です".to_string());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| "endpoint_url のポート番号が範囲外です".to_string())?;
    if port == 0 {
        return Err("endpoint_url のポート番号 0 は許可されていません".to_string());
    }
    Ok(port)
}

/// `mcp_server.json` のアクセス権限を現在ユーザー限定に制限する（書き出し側で呼び出す）。
pub fn restrict_info_file_permissions(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod 0600 error: {}", e))?;
        Ok(())
    }
    #[cfg(windows)]
    {
        win_acl::set_current_user_only_dacl(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

/// `mcp_server.json` がシンボリックリンク・リパースポイントでなく、サイズ上限以内かつ
/// 現在ユーザー所有・ユーザー限定権限であることを検証する（置き換え攻撃対策・fail-closed）。
pub fn verify_info_file_security(path: &Path) -> Result<(), InfoLoadError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(InfoLoadError::NotFound),
        Err(e) => {
            return Err(InfoLoadError::SecurityViolation(format!(
                "mcp_server.json のメタデータ取得に失敗しました: {}",
                e
            )));
        }
    };

    if meta.file_type().is_symlink() {
        return Err(InfoLoadError::SecurityViolation(
            "mcp_server.json にシンボリックリンクは許可されていません".to_string(),
        ));
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(InfoLoadError::SecurityViolation(
                "mcp_server.json にリパースポイントは許可されていません".to_string(),
            ));
        }
    }

    if !meta.is_file() {
        return Err(InfoLoadError::SecurityViolation(
            "mcp_server.json が通常ファイルではありません".to_string(),
        ));
    }

    if meta.len() == 0 || meta.len() > MAX_INFO_FILE_BYTES {
        return Err(InfoLoadError::SecurityViolation(
            "mcp_server.json のファイルサイズが許容範囲外です".to_string(),
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = meta.mode() & 0o777;
        if (mode & 0o077) != 0 {
            return Err(InfoLoadError::SecurityViolation(format!(
                "mcp_server.json の権限が緩すぎます (mode={:o})",
                mode
            )));
        }
    }

    #[cfg(windows)]
    {
        win_acl::verify_current_user_only_acl(path).map_err(InfoLoadError::SecurityViolation)?;
    }

    Ok(())
}

/// `mcp_server.json` を検証済み安全チェック付きで読み込み、ループバック宛先とトークンを取り出す。
pub fn load_verified_mcp_server_info(path: &Path) -> Result<VerifiedMcpTarget, InfoLoadError> {
    verify_info_file_security(path)?;
    let raw = fs::read_to_string(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            InfoLoadError::NotFound
        } else {
            InfoLoadError::InvalidFormat(format!("mcp_server.json の読み込みに失敗しました: {}", e))
        }
    })?;
    let info: McpServerInfo = serde_json::from_str(&raw)
        .map_err(|_| InfoLoadError::InvalidFormat("mcp_server.json の形式が不正です".to_string()))?;

    let port = parse_verified_loopback_mcp_endpoint(&info.endpoint_url)
        .map_err(InfoLoadError::SecurityViolation)?;
    if info.port != port {
        return Err(InfoLoadError::SecurityViolation(
            "mcp_server.json の port と endpoint_url が一致しません".to_string(),
        ));
    }

    let token = info.auth_token.trim().to_string();
    if token.is_empty()
        || token.bytes().any(|b| b < 0x20 || b == 0x7f)
        || token.contains('\r')
        || token.contains('\n')
    {
        return Err(InfoLoadError::SecurityViolation(
            "mcp_server.json の認証トークン形式が不正です".to_string(),
        ));
    }

    Ok(VerifiedMcpTarget {
        pid: info.pid,
        port,
        auth_token: token,
    })
}

/// `stdin` から次の MCP JSON-RPC メッセージを 1 件読み取る。
/// NDJSON（改行区切り JSON）と `Content-Length` ヘッダ方式の両方を自動判別する。
pub async fn read_stdio_message<R: AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<Option<(Vec<u8>, StdioFraming)>, String> {
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("stdin read error: {}", e))?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Content-Length ヘッダ方式（LSP / 旧 MCP stdio クライアント互換）
        if trimmed.to_ascii_lowercase().starts_with("content-length:") {
            let mut content_length = parse_content_length_header(trimmed)?;
            // 空行 (\r\n or \n) まで残りのヘッダを読み飛ばす
            loop {
                let mut hdr = String::new();
                let hn = reader
                    .read_line(&mut hdr)
                    .await
                    .map_err(|e| format!("stdin header read error: {}", e))?;
                if hn == 0 {
                    return Ok(None);
                }
                let htrim = hdr.trim();
                if htrim.is_empty() {
                    break;
                }
                if htrim.to_ascii_lowercase().starts_with("content-length:") {
                    content_length = parse_content_length_header(htrim)?;
                }
            }
            if content_length == 0 || content_length > MAX_BRIDGE_MESSAGE_BYTES {
                return Err("Content-Length が許容範囲外です".to_string());
            }
            let mut buf = vec![0u8; content_length];
            reader
                .read_exact(&mut buf)
                .await
                .map_err(|e| format!("stdin body read error: {}", e))?;
            return Ok(Some((buf, StdioFraming::ContentLength)));
        }

        // NDJSON（改行区切り JSON、MCP stdio 2025-03-26 標準）
        if trimmed.len() > MAX_BRIDGE_MESSAGE_BYTES {
            return Err("JSON-RPC メッセージサイズが上限を超えています".to_string());
        }
        return Ok(Some((trimmed.as_bytes().to_vec(), StdioFraming::Ndjson)));
    }
}

fn parse_content_length_header(line: &str) -> Result<usize, String> {
    let (_, val) = line
        .split_once(':')
        .ok_or_else(|| "Content-Length ヘッダ形式が不正です".to_string())?;
    val.trim()
        .parse::<usize>()
        .map_err(|_| "Content-Length の数値が不正です".to_string())
}

/// 受信時と同じフレーミング形式で `stdout` へ JSON-RPC 応答を書き出す。
pub async fn write_stdio_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    payload: &[u8],
    framing: StdioFraming,
) -> Result<(), String> {
    match framing {
        StdioFraming::Ndjson => {
            // NDJSON 仕様に従い 1 行 JSON として出力（改行を含まない）
            let compact: Vec<u8> = if payload.contains(&b'\n') || payload.contains(&b'\r') {
                serde_json::from_slice::<Value>(payload)
                    .and_then(|v| serde_json::to_vec(&v))
                    .unwrap_or_else(|_| {
                        payload
                            .iter()
                            .copied()
                            .filter(|&b| b != b'\n' && b != b'\r')
                            .collect()
                    })
            } else {
                payload.to_vec()
            };
            writer
                .write_all(&compact)
                .await
                .map_err(|e| format!("stdout write error: {}", e))?;
            writer
                .write_all(b"\n")
                .await
                .map_err(|e| format!("stdout write newline error: {}", e))?;
        }
        StdioFraming::ContentLength => {
            let head = format!("Content-Length: {}\r\n\r\n", payload.len());
            writer
                .write_all(head.as_bytes())
                .await
                .map_err(|e| format!("stdout write header error: {}", e))?;
            writer
                .write_all(payload)
                .await
                .map_err(|e| format!("stdout write body error: {}", e))?;
        }
    }
    writer
        .flush()
        .await
        .map_err(|e| format!("stdout flush error: {}", e))
}

#[derive(Debug)]
enum HttpPostOutcome {
    Response { status: u16, body: Vec<u8> },
    ConnectFailed,
    IoError(String),
}

pub const BRIDGE_VERSION: &str = env!("CARGO_PKG_VERSION");

async fn post_to_loopback_mcp(target: &VerifiedMcpTarget, raw_json: &[u8]) -> HttpPostOutcome {
    let connect_res = tokio::time::timeout(
        Duration::from_secs(HTTP_CONNECT_TIMEOUT_SECS),
        TcpStream::connect(("127.0.0.1", target.port)),
    )
    .await;

    let mut stream = match connect_res {
        Ok(Ok(s)) => s,
        Ok(Err(_)) | Err(_) => return HttpPostOutcome::ConnectFailed,
    };

    let req_head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nX-Bridge-Version: {}\r\nContent-Type: application/json; charset=utf-8\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        target.port,
        target.auth_token,
        BRIDGE_VERSION,
        raw_json.len()
    );

    let io_res = tokio::time::timeout(Duration::from_secs(HTTP_IO_TIMEOUT_SECS), async {
        stream.write_all(req_head.as_bytes()).await?;
        stream.write_all(raw_json).await?;
        stream.flush().await?;
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).await?;
        Ok::<Vec<u8>, std::io::Error>(resp)
    })
    .await;

    let raw_resp = match io_res {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => return HttpPostOutcome::IoError(format!("HTTP I/O error: {}", e)),
        Err(_) => return HttpPostOutcome::IoError("HTTP response timeout".to_string()),
    };

    parse_http_response(&raw_resp)
}

fn parse_http_response(raw: &[u8]) -> HttpPostOutcome {
    let Some(split_pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return HttpPostOutcome::IoError("不正な HTTP レスポンスです".to_string());
    };
    let head_str = String::from_utf8_lossy(&raw[..split_pos]);
    let status = head_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    if status == 0 {
        return HttpPostOutcome::IoError("HTTP ステータスコードの解析に失敗しました".to_string());
    }
    // リダイレクト (3xx) は明示的に拒否（リダイレクト禁止境界）
    if (300..400).contains(&status) {
        return HttpPostOutcome::IoError("HTTP リダイレクトはセキュリティ上禁止されています".to_string());
    }
    let body = raw[split_pos + 4..].to_vec();
    HttpPostOutcome::Response { status, body }
}

fn jsonrpc_error_bytes(id: Value, code: i64, message: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    }))
    .unwrap_or_else(|_| b"{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32603,\"message\":\"Internal error\"}}".to_vec())
}

#[derive(Debug, Clone)]
struct ActiveBridgeSession {
    participant_id: String,
    session_id: String,
    interval: Duration,
    next_due: tokio::time::Instant,
    consecutive_errors: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeartbeatOutcomeAction {
    ResetAndContinue,
    RetryTransient,
    StopSession,
}

fn classify_bridge_heartbeat_outcome(
    outcome: &HttpPostOutcome,
    consecutive_errors: &mut u32,
) -> HeartbeatOutcomeAction {
    match outcome {
        HttpPostOutcome::Response { status: 200, body } => {
            if let Ok(val) = serde_json::from_slice::<Value>(body) {
                let has_rpc_error = val.get("error").is_some();
                let is_tool_error = val
                    .get("result")
                    .and_then(|r| r.get("isError"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if has_rpc_error || is_tool_error {
                    // セッション失効・強制退出・参加者不在などは即停止（自動再参加は行わない）
                    *consecutive_errors = 0;
                    return HeartbeatOutcomeAction::StopSession;
                }
            }
            *consecutive_errors = 0;
            HeartbeatOutcomeAction::ResetAndContinue
        }
        HttpPostOutcome::Response { status: 401, .. } => {
            // 認証不一致（サーバー再起動等）は即停止（自動再参加は行わない）
            *consecutive_errors = 0;
            HeartbeatOutcomeAction::StopSession
        }
        HttpPostOutcome::ConnectFailed
        | HttpPostOutcome::IoError(_)
        | HttpPostOutcome::Response { .. } => {
            *consecutive_errors = consecutive_errors.saturating_add(1);
            if *consecutive_errors >= MAX_CONSECUTIVE_BRIDGE_HEARTBEAT_ERRORS {
                HeartbeatOutcomeAction::StopSession
            } else {
                HeartbeatOutcomeAction::RetryTransient
            }
        }
    }
}

pub struct McpStdioBridge {
    info_file_path: PathBuf,
    cached_target: Option<VerifiedMcpTarget>,
    active_sessions: HashMap<String, ActiveBridgeSession>,
    heartbeat_req_seq: u64,
    pending_tools_list_changed: bool,
}

impl McpStdioBridge {
    pub fn new(info_file_path: PathBuf) -> Self {
        Self {
            info_file_path,
            cached_target: None,
            active_sessions: HashMap::new(),
            heartbeat_req_seq: 1,
            pending_tools_list_changed: false,
        }
    }

    /// `board_join` / `board_hello` / `board_leave` の結果を監視し、
    /// 複数 `participant_id` の自動ハートビート対象を安全に更新する（`session_id` は一切ログ出力しない）。
    fn update_active_sessions_from_exchange(&mut self, rpc: &Value, response_body: &[u8]) {
        if rpc.get("method").and_then(|v| v.as_str()) != Some("tools/call") {
            return;
        }
        let tool_name = rpc
            .get("params")
            .and_then(|p| p.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let leaving = tool_name == "board_leave"
            || (tool_name == "board_heartbeat"
                && rpc.pointer("/params/arguments/leave").and_then(Value::as_bool) == Some(true));
        if !leaving && tool_name != "board_join" && tool_name != "board_hello" {
            return;
        }

        let Ok(resp) = serde_json::from_slice::<Value>(response_body) else {
            return;
        };
        if resp.get("error").is_some() {
            return;
        }
        let Some(result) = resp.get("result") else {
            return;
        };
        if result
            .get("isError")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return;
        }
        let Some(sc) = result.get("structuredContent") else {
            return;
        };
        let Some(pid) = sc.get("participant_id").and_then(|v| v.as_str()) else {
            return;
        };
        if leaving {
            let session_id = rpc.pointer("/params/arguments/session_id").and_then(Value::as_str);
            if self.active_sessions.get(pid).is_some_and(|session| Some(session.session_id.as_str()) == session_id) {
                self.active_sessions.remove(pid);
            }
            return;
        }
        let Some(sid) = sc.get("session_id").and_then(|v| v.as_str()) else {
            return;
        };
        if pid.trim().is_empty() || sid.trim().is_empty() {
            return;
        }
        let ttl_secs = sc
            .get("presence_ttl_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(30);
        let interval_secs = (ttl_secs / 3).clamp(5, 20);
        let interval = Duration::from_secs(if interval_secs == 0 {
            DEFAULT_BRIDGE_HEARTBEAT_INTERVAL_SECS
        } else {
            interval_secs
        });
        let now = tokio::time::Instant::now();
        self.active_sessions.insert(
            pid.to_string(),
            ActiveBridgeSession {
                participant_id: pid.to_string(),
                session_id: sid.to_string(),
                interval,
                next_due: now + interval,
                consecutive_errors: 0,
            },
        );
    }

    fn next_heartbeat_deadline(&self) -> Option<tokio::time::Instant> {
        self.active_sessions.values().map(|s| s.next_due).min()
    }

    /// 期限に達した参加セッションへ presence 維持専用 `board_heartbeat` を送信する。
    async fn send_due_heartbeats(&mut self) {
        let now = tokio::time::Instant::now();
        let due_pids: Vec<String> = self
            .active_sessions
            .iter()
            .filter(|(_, s)| s.next_due <= now)
            .map(|(pid, _)| pid.clone())
            .collect();
        if due_pids.is_empty() {
            return;
        }

        let target = match self.cached_target.clone() {
            Some(t) => t,
            None => match load_verified_mcp_server_info(&self.info_file_path) {
                Ok(t) => {
                    self.cached_target = Some(t.clone());
                    t
                }
                Err(_) => {
                    for pid in due_pids {
                        if let Some(sess) = self.active_sessions.get_mut(&pid) {
                            sess.consecutive_errors = sess.consecutive_errors.saturating_add(1);
                            if sess.consecutive_errors >= MAX_CONSECUTIVE_BRIDGE_HEARTBEAT_ERRORS {
                                self.active_sessions.remove(&pid);
                            } else {
                                sess.next_due = now + sess.interval;
                            }
                        }
                    }
                    return;
                }
            },
        };

        for pid in due_pids {
            let Some(sess_snapshot) = self.active_sessions.get(&pid).cloned() else {
                continue;
            };
            let req_id = format!("bridge_hb_{}", self.heartbeat_req_seq);
            self.heartbeat_req_seq = self.heartbeat_req_seq.saturating_add(1);
            let payload = match serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "tools/call",
                "params": {
                    "name": "board_heartbeat",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "participant_id": sess_snapshot.participant_id,
                        "session_id": sess_snapshot.session_id
                    }
                }
            })) {
                Ok(b) => b,
                Err(_) => continue,
            };

            let outcome = tokio::time::timeout(
                Duration::from_secs(3),
                post_to_loopback_mcp(&target, &payload),
            ).await.unwrap_or_else(|_| HttpPostOutcome::IoError("heartbeat timeout".into()));
            if let Some(sess) = self.active_sessions.get_mut(&pid) {
                match classify_bridge_heartbeat_outcome(&outcome, &mut sess.consecutive_errors) {
                    HeartbeatOutcomeAction::ResetAndContinue
                    | HeartbeatOutcomeAction::RetryTransient => {
                        sess.next_due = tokio::time::Instant::now() + sess.interval;
                    }
                    HeartbeatOutcomeAction::StopSession => {
                        self.active_sessions.remove(&pid);
                    }
                }
            }
        }
    }

    /// 受信した JSON-RPC 生バイト列を `127.0.0.1:<port>/mcp` へ中継し、
    /// 応答が必要な場合のみレスポンスバイト列を返す（通知や HTTP 202 は `None`）。
    pub async fn handle_raw_message(&mut self, raw: &[u8]) -> Option<Vec<u8>> {
        let rpc: Value = match serde_json::from_slice(raw) {
            Ok(v) => v,
            Err(_) => {
                return Some(jsonrpc_error_bytes(
                    Value::Null,
                    -32700,
                    "Parse error: invalid JSON-RPC payload",
                ));
            }
        };

        let has_id = rpc.get("id").is_some();
        let id = rpc.get("id").cloned().unwrap_or(Value::Null);
        let method = rpc.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let is_notification = method.starts_with("notifications/") || !has_id;

        // 1. キャッシュ未取得なら mcp_server.json を読み込み
        let mut reloaded_this_turn = false;
        if self.cached_target.is_none() {
            reloaded_this_turn = true;
            match load_verified_mcp_server_info(&self.info_file_path) {
                Ok(t) => self.cached_target = Some(t),
                Err(err) => {
                    return if is_notification {
                        None
                    } else {
                        Some(self.error_for_load_failure(id, err))
                    };
                }
            }
        }

        // 2. HTTP POST 送信
        // - ConnectFailed / 401 は JSON-RPC 処理未到達が確実なため全メソッドで最大 1 回だけ再読込リトライ可
        // - IoError（送信後の応答途切れ）は読み取り・待機系のみ再送可。書き込み系（board_post 等）は二重送信防止のため再送しない
        let first_target = self.cached_target.clone().unwrap();
        let mut outcome = post_to_loopback_mcp(&first_target, raw).await;

        let io_retry_allowed = is_safe_to_retry_on_io_error(&rpc);
        let needs_reload_retry = match &outcome {
            HttpPostOutcome::ConnectFailed => true,
            HttpPostOutcome::Response { status: 401, .. } => true,
            HttpPostOutcome::IoError(_) => io_retry_allowed,
            _ => false,
        };
        let mut target_changed_on_reload = false;
        if needs_reload_retry && !reloaded_this_turn {
            match load_verified_mcp_server_info(&self.info_file_path) {
                Ok(new_target) => {
                    let changed = new_target != first_target;
                    self.cached_target = Some(new_target.clone());
                    // 401 / IoError は新しいポート・トークンへ変わった場合のみ 1 回再送（同一サーバーへの重複送信を防止）
                    if changed || matches!(outcome, HttpPostOutcome::ConnectFailed) {
                        if changed {
                            target_changed_on_reload = true;
                        }
                        outcome = post_to_loopback_mcp(&new_target, raw).await;
                    }
                }
                Err(InfoLoadError::NotFound) => {
                    self.cached_target = None;
                    return if is_notification {
                        None
                    } else {
                        Some(jsonrpc_error_bytes(id, ERR_CODE_NOT_RUNNING, MSG_NOT_RUNNING))
                    };
                }
                Err(err) => {
                    self.cached_target = None;
                    return if is_notification {
                        None
                    } else {
                        Some(self.error_for_load_failure(id, err))
                    };
                }
            }
        }

        match outcome {
            HttpPostOutcome::Response { status: 202, .. } => {
                if target_changed_on_reload {
                    self.pending_tools_list_changed = true;
                }
                None
            }
            HttpPostOutcome::Response { status: 200, body } => {
                if target_changed_on_reload {
                    self.pending_tools_list_changed = true;
                }
                if is_notification {
                    None
                } else if body.is_empty() {
                    Some(jsonrpc_error_bytes(
                        id,
                        -32603,
                        "AI on Stage MCP サーバーから空の応答が返りました",
                    ))
                } else {
                    Some(body)
                }
            }
            HttpPostOutcome::Response { status: 401, .. } => {
                self.cached_target = None;
                if is_notification {
                    None
                } else {
                    Some(jsonrpc_error_bytes(id, ERR_CODE_AUTH_FAILED, MSG_AUTH_MISMATCH))
                }
            }
            HttpPostOutcome::Response { status, .. } => {
                if is_notification {
                    None
                } else {
                    Some(jsonrpc_error_bytes(
                        id,
                        -32603,
                        &format!(
                            "AI on Stage MCP サーバーが HTTP {} を返しました",
                            status
                        ),
                    ))
                }
            }
            HttpPostOutcome::ConnectFailed => {
                self.cached_target = None;
                if is_notification {
                    None
                } else {
                    Some(jsonrpc_error_bytes(id, ERR_CODE_NOT_RUNNING, MSG_NOT_RUNNING))
                }
            }
            HttpPostOutcome::IoError(msg) => {
                self.cached_target = None;
                if is_notification {
                    None
                } else if !io_retry_allowed {
                    Some(jsonrpc_error_bytes(
                        id,
                        ERR_CODE_POSSIBLE_SENT,
                        MSG_POSSIBLE_SENT_NO_RETRY,
                    ))
                } else {
                    Some(jsonrpc_error_bytes(id, -32603, &msg))
                }
            }
        }
    }

    fn error_for_load_failure(&self, id: Value, err: InfoLoadError) -> Vec<u8> {
        match err {
            InfoLoadError::NotFound => {
                jsonrpc_error_bytes(id, ERR_CODE_NOT_RUNNING, MSG_NOT_RUNNING)
            }
            InfoLoadError::SecurityViolation(msg) => {
                jsonrpc_error_bytes(id, ERR_CODE_BRIDGE_SECURITY, &msg)
            }
            InfoLoadError::InvalidFormat(msg) => jsonrpc_error_bytes(id, -32603, &msg),
        }
    }

    /// 任意の `AsyncBufRead` / `AsyncWrite` 対に対して stdio ブリッジループを実行する。
    /// `board_join` / `board_hello` 済みのセッションがある間は自動で `board_heartbeat` を維持し、
    /// `board_leave`・セッション失効・stdio 切断（EOF）時に停止する。
    pub async fn run_io_loop<R, W>(&mut self, reader: R, mut writer: W) -> Result<(), String>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut heartbeat = Self::new(self.info_file_path.clone());
        heartbeat.cached_target = self.cached_target.clone();
        heartbeat.active_sessions = std::mem::take(&mut self.active_sessions);
        let (updates_tx, updates_rx) = tokio::sync::mpsc::unbounded_channel();
        let requests = async {
            let mut reader = reader;
            while let Some((raw, framing)) = read_stdio_message(&mut reader).await? {
                if let Some(response) = self.handle_raw_message(&raw).await {
                    if let Ok(rpc) = serde_json::from_slice::<Value>(&raw) {
                        if matches!(rpc.pointer("/params/name").and_then(Value::as_str),
                            Some("board_join" | "board_hello" | "board_leave"))
                            || (rpc.pointer("/params/name").and_then(Value::as_str) == Some("board_heartbeat")
                                && rpc.pointer("/params/arguments/leave").and_then(Value::as_bool) == Some(true))
                        {
                            let _ = updates_tx.send((rpc, response.clone(), self.cached_target.clone()));
                        }
                    }
                    write_stdio_message(&mut writer, &response, framing).await?;
                }
                if self.pending_tools_list_changed {
                    self.pending_tools_list_changed = false;
                    let notif = br#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#;
                    write_stdio_message(&mut writer, notif, framing).await?;
                }
            }
            Ok(())
        };
        tokio::select! {
            result = requests => result,
            () = heartbeat.run_heartbeat_loop(updates_rx) => Ok(()),
        }
    }

    async fn run_heartbeat_loop(
        &mut self,
        mut updates: tokio::sync::mpsc::UnboundedReceiver<(Value, Vec<u8>, Option<VerifiedMcpTarget>)>,
    ) {
        loop {
            let update = match self.next_heartbeat_deadline() {
                Some(deadline) => tokio::select! {
                    update = updates.recv() => update,
                    _ = tokio::time::sleep_until(deadline) => {
                        self.send_due_heartbeats().await;
                        continue;
                    }
                },
                None => updates.recv().await,
            };
            let Some((rpc, response, target)) = update else { break };
            if let Some(target) = target {
                self.cached_target = Some(target);
            }
            self.update_active_sessions_from_exchange(&rpc, &response);
        }
    }

}

/// 本番バイナリ `ai-on-stage-bridge` のエントリポイント（標準入出力 ↔ ローカル HTTP MCP）。
pub async fn run_stdio_bridge() -> Result<(), String> {
    let info_path = stage_core::default_mcp_info_path();
    let mut bridge = McpStdioBridge::new(info_path);
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    bridge.run_io_loop(stdin, stdout).await
}

#[cfg(windows)]
mod win_acl {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;

    const SE_FILE_OBJECT: u32 = 1;
    const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER_CLASS: u32 = 1;
    const ACL_REVISION: u32 = 2;
    const ACL_SIZE_INFORMATION_CLASS: u32 = 2;
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const WIN_LOCAL_SYSTEM_SID: i32 = 22;
    const WIN_BUILTIN_ADMINISTRATORS_SID: i32 = 26;
    const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    const SECURITY_MAX_SID_SIZE: u32 = 68;

    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[repr(C)]
    struct TokenUser {
        user: SidAndAttributes,
    }

    #[repr(C)]
    struct AclSizeInformation {
        ace_count: u32,
        acl_bytes_in_use: u32,
        acl_bytes_free: u32,
    }

    #[repr(C)]
    struct AccessAllowedAce {
        ace_type: u8,
        ace_flags: u8,
        ace_size: u16,
        mask: u32,
        sid_start: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn LocalFree(hmem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(
            process_handle: *mut c_void,
            desired_access: u32,
            token_handle: *mut *mut c_void,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: *mut c_void,
            token_information_class: u32,
            token_information: *mut c_void,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
        fn CreateWellKnownSid(
            well_known_sid_type: i32,
            domain_sid: *mut c_void,
            p_sid: *mut c_void,
            cb_sid: *mut u32,
        ) -> i32;
        fn EqualSid(p_sid1: *mut c_void, p_sid2: *mut c_void) -> i32;
        fn IsWellKnownSid(p_sid: *mut c_void, well_known_sid_type: i32) -> i32;
        fn InitializeAcl(p_acl: *mut c_void, n_acl_length: u32, dw_acl_revision: u32) -> i32;
        fn AddAccessAllowedAce(
            p_acl: *mut c_void,
            dw_ace_revision: u32,
            access_mask: u32,
            p_sid: *mut c_void,
        ) -> i32;
        fn SetNamedSecurityInfoW(
            p_object_name: *mut u16,
            object_type: u32,
            security_info: u32,
            psid_owner: *mut c_void,
            psid_group: *mut c_void,
            p_dacl: *mut c_void,
            p_sacl: *mut c_void,
        ) -> u32;
        fn GetNamedSecurityInfoW(
            p_object_name: *const u16,
            object_type: u32,
            security_info: u32,
            ppsid_owner: *mut *mut c_void,
            ppsid_group: *mut *mut c_void,
            pp_dacl: *mut *mut c_void,
            pp_sacl: *mut *mut c_void,
            pp_security_descriptor: *mut *mut c_void,
        ) -> u32;
        fn GetAclInformation(
            p_acl: *mut c_void,
            p_acl_information: *mut c_void,
            n_acl_information_length: u32,
            dw_acl_information_class: u32,
        ) -> i32;
        fn GetAce(p_acl: *mut c_void, dw_ace_index: u32, p_ace: *mut *mut c_void) -> i32;
    }

    fn current_user_token_buf() -> Result<Vec<u8>, String> {
        unsafe {
            let mut token: *mut c_void = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err("現在プロセスのトークン取得に失敗しました".to_string());
            }
            let mut needed: u32 = 0;
            GetTokenInformation(token, TOKEN_USER_CLASS, ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                CloseHandle(token);
                return Err("現在ユーザーの SID サイズ取得に失敗しました".to_string());
            }
            let mut buf = vec![0u8; needed as usize];
            let ok = GetTokenInformation(
                token,
                TOKEN_USER_CLASS,
                buf.as_mut_ptr() as *mut c_void,
                needed,
                &mut needed,
            );
            CloseHandle(token);
            if ok == 0 {
                return Err("現在ユーザーの SID 取得に失敗しました".to_string());
            }
            Ok(buf)
        }
    }

    fn to_wide_null(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// 対象ファイルへ「現在ユーザー・SYSTEM・Administrators のみ」の保護 DACL を適用する。
    pub fn set_current_user_only_dacl(path: &Path) -> Result<(), String> {
        let user_buf = current_user_token_buf()?;
        let user_sid = unsafe { (*(user_buf.as_ptr() as *const TokenUser)).user.sid };

        let mut system_sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut system_len = SECURITY_MAX_SID_SIZE;
        let mut admin_sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut admin_len = SECURITY_MAX_SID_SIZE;

        unsafe {
            if CreateWellKnownSid(
                WIN_LOCAL_SYSTEM_SID,
                ptr::null_mut(),
                system_sid.as_mut_ptr() as *mut c_void,
                &mut system_len,
            ) == 0
            {
                return Err("SYSTEM SID 作成に失敗しました".to_string());
            }
            if CreateWellKnownSid(
                WIN_BUILTIN_ADMINISTRATORS_SID,
                ptr::null_mut(),
                admin_sid.as_mut_ptr() as *mut c_void,
                &mut admin_len,
            ) == 0
            {
                return Err("Administrators SID 作成に失敗しました".to_string());
            }

            // 4バイト整列のバッファへ ACL を構築（3 ACE で 256 バイト未満のため 1024 バイトで十分）
            let mut acl_words = vec![0u32; 256];
            let acl_bytes = (acl_words.len() * std::mem::size_of::<u32>()) as u32;
            let acl_ptr = acl_words.as_mut_ptr() as *mut c_void;
            if InitializeAcl(acl_ptr, acl_bytes, ACL_REVISION) == 0 {
                return Err("ACL 初期化に失敗しました".to_string());
            }
            if AddAccessAllowedAce(acl_ptr, ACL_REVISION, FILE_ALL_ACCESS, user_sid) == 0
                || AddAccessAllowedAce(
                    acl_ptr,
                    ACL_REVISION,
                    FILE_ALL_ACCESS,
                    system_sid.as_mut_ptr() as *mut c_void,
                ) == 0
                || AddAccessAllowedAce(
                    acl_ptr,
                    ACL_REVISION,
                    FILE_ALL_ACCESS,
                    admin_sid.as_mut_ptr() as *mut c_void,
                ) == 0
            {
                return Err("ACE 追加に失敗しました".to_string());
            }

            let mut wide = to_wide_null(path);
            let rc = SetNamedSecurityInfoW(
                wide.as_mut_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                acl_ptr,
                ptr::null_mut(),
            );
            if rc != 0 {
                return Err(format!("SetNamedSecurityInfoW failed: code={}", rc));
            }
        }
        Ok(())
    }

    /// 対象ファイルの所有者が現在ユーザー（または Administrators）であり、
    /// DACL の許可対象が現在ユーザー・SYSTEM・Administrators のみであることを検証する。
    pub fn verify_current_user_only_acl(path: &Path) -> Result<(), String> {
        let user_buf = current_user_token_buf()?;
        let current_sid = unsafe { (*(user_buf.as_ptr() as *const TokenUser)).user.sid };
        let wide = to_wide_null(path);

        unsafe {
            let mut owner_sid: *mut c_void = ptr::null_mut();
            let mut dacl: *mut c_void = ptr::null_mut();
            let mut sd: *mut c_void = ptr::null_mut();
            let rc = GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner_sid,
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut sd,
            );
            if rc != 0 {
                return Err(format!(
                    "mcp_server.json のセキュリティ記述子取得に失敗しました (code={})",
                    rc
                ));
            }

            let check_result = (|| -> Result<(), String> {
                if owner_sid.is_null() {
                    return Err("mcp_server.json の所有者 SID が取得できません".to_string());
                }
                let owner_ok = EqualSid(owner_sid, current_sid) != 0
                    || IsWellKnownSid(owner_sid, WIN_BUILTIN_ADMINISTRATORS_SID) != 0;
                if !owner_ok {
                    return Err(
                        "mcp_server.json の所有者が現在ユーザーではありません（置き換え防止のため拒否）"
                            .to_string(),
                    );
                }

                if dacl.is_null() {
                    return Err(
                        "mcp_server.json に NULL DACL（全員アクセス許可）が設定されています"
                            .to_string(),
                    );
                }

                let mut info = AclSizeInformation {
                    ace_count: 0,
                    acl_bytes_in_use: 0,
                    acl_bytes_free: 0,
                };
                if GetAclInformation(
                    dacl,
                    &mut info as *mut AclSizeInformation as *mut c_void,
                    std::mem::size_of::<AclSizeInformation>() as u32,
                    ACL_SIZE_INFORMATION_CLASS,
                ) == 0
                {
                    return Err("mcp_server.json の ACL 情報取得に失敗しました".to_string());
                }

                for idx in 0..info.ace_count {
                    let mut ace_ptr: *mut c_void = ptr::null_mut();
                    if GetAce(dacl, idx, &mut ace_ptr) == 0 || ace_ptr.is_null() {
                        return Err("mcp_server.json の ACE 取得に失敗しました".to_string());
                    }
                    let ace = &*(ace_ptr as *const AccessAllowedAce);
                    if ace.ace_type == ACCESS_ALLOWED_ACE_TYPE {
                        let trustee_sid = (&ace.sid_start as *const u32) as *mut c_void;
                        let allowed = EqualSid(trustee_sid, current_sid) != 0
                            || IsWellKnownSid(trustee_sid, WIN_LOCAL_SYSTEM_SID) != 0
                            || IsWellKnownSid(trustee_sid, WIN_BUILTIN_ADMINISTRATORS_SID) != 0;
                        if !allowed {
                            return Err(
                                "mcp_server.json に現在ユーザー以外のアクセス許可が設定されています（安全のため拒否）"
                                    .to_string(),
                            );
                        }
                    }
                }
                Ok(())
            })();

            if !sd.is_null() {
                LocalFree(sd);
            }
            check_result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{start_mcp_http_server, McpServerConfig};
    use stage_core::rate_pacer::RatePacerConfig;
    use stage_core::store::ConversationStore;
    use stage_participants::ParticipantRegistry;
    use std::sync::{Arc, Mutex};
    use tokio::io::BufReader;
    use uuid::Uuid;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ai_on_stage_bridge_{}_{}",
            tag,
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn endpoint_validation_allows_only_loopback_mcp() {
        assert_eq!(
            parse_verified_loopback_mcp_endpoint("http://127.0.0.1:18870/mcp").unwrap(),
            18870
        );
        assert_eq!(
            parse_verified_loopback_mcp_endpoint("http://localhost:19000/mcp").unwrap(),
            19000
        );
        for bad in [
            "https://127.0.0.1:18870/mcp",
            "http://example.com:18870/mcp",
            "http://127.0.0.1:18870/other",
            "http://127.0.0.1:0/mcp",
            "http://user@127.0.0.1:18870/mcp",
            "http://127.0.0.1:18870/mcp?x=1",
            "http://192.168.1.5:18870/mcp",
        ] {
            assert!(
                parse_verified_loopback_mcp_endpoint(bad).is_err(),
                "must reject: {}",
                bad
            );
        }
    }

    #[tokio::test]
    async fn bridge_handles_not_running_both_framings_restart_reload_and_401_cap() {
        let dir = temp_dir("full_flow");
        let info_path = dir.join("mcp_server.json");

        // 1. 未起動時（mcp_server.json なし）は安全な案内エラー（-32002）を返す
        let mut bridge = McpStdioBridge::new(info_path.clone());
        let init_req = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "test", "version": "1.0" } }
        }))
        .unwrap();
        let not_running_resp = bridge.handle_raw_message(&init_req).await.unwrap();
        let not_running_val: Value = serde_json::from_slice(&not_running_resp).unwrap();
        assert_eq!(not_running_val["error"]["code"], ERR_CODE_NOT_RUNNING);
        assert!(not_running_val["error"]["message"]
            .as_str()
            .unwrap()
            .contains("起動していません"));

        // 2. 実サーバー #1 を起動（write_info_atomic によりユーザー限定 ACL が自動適用される）
        let store = ConversationStore::new(dir.join("threads"));
        let registry = Arc::new(Mutex::new(ParticipantRegistry::new()));
        let handle1 = start_mcp_http_server(
            store.clone(),
            Arc::clone(&registry),
            McpServerConfig {
                preferred_port: 0,
                info_file_path: Some(info_path.clone()),
                background_cache_dir: Some(dir.join("bg")),
                avatar_cache_dir: Some(dir.join("av")),
                scene_layouts_path: Some(dir.join("layouts.json")),
                pacer_config: RatePacerConfig::disabled_for_test(),
                ..McpServerConfig::default()
            },
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
        let tok1 = handle1.auth_token().to_string();

        // 2a. NDJSON 形式で initialize + notifications/initialized(無出力) + tools/list を検証
        let (mut client_w, server_r) = tokio::io::duplex(64 * 1024);
        let (server_w, client_r) = tokio::io::duplex(64 * 1024);
        let info_clone = info_path.clone();
        let loop_task = tokio::spawn(async move {
            let mut b = McpStdioBridge::new(info_clone);
            b.run_io_loop(BufReader::new(server_r), server_w)
                .await
                .unwrap();
        });

        write_stdio_message(&mut client_w, &init_req, StdioFraming::Ndjson)
            .await
            .unwrap();
        let notif_req = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }))
        .unwrap();
        write_stdio_message(&mut client_w, &notif_req, StdioFraming::Ndjson)
            .await
            .unwrap();
        let tools_req = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        }))
        .unwrap();
        // Content-Length 形式も混在テスト（同一セッションでも受信形式に合わせて応答）
        write_stdio_message(&mut client_w, &tools_req, StdioFraming::ContentLength)
            .await
            .unwrap();
        drop(client_w);

        let mut reader = BufReader::new(client_r);
        let (resp1_bytes, f1) = read_stdio_message(&mut reader).await.unwrap().unwrap();
        assert_eq!(f1, StdioFraming::Ndjson);
        let resp1: Value = serde_json::from_slice(&resp1_bytes).unwrap();
        assert_eq!(resp1["id"], 1);
        assert_eq!(resp1["result"]["serverInfo"]["name"], "ai-on-stage");

        // notifications/initialized には応答が出ず、すぐ次の tools/list (Content-Length) が返る
        let (resp2_bytes, f2) = read_stdio_message(&mut reader).await.unwrap().unwrap();
        assert_eq!(f2, StdioFraming::ContentLength);
        let resp2: Value = serde_json::from_slice(&resp2_bytes).unwrap();
        assert_eq!(resp2["id"], 2);
        assert_eq!(resp2["result"]["tools"].as_array().unwrap().len(), 12);
        assert!(read_stdio_message(&mut reader).await.unwrap().is_none());
        loop_task.await.unwrap();

        // 3. サーバー #1 に接続済みキャッシュを持ったブリッジで、サーバー再起動（新ポート＋新トークン）へ自動追従
        let ok_before = bridge.handle_raw_message(&tools_req).await.unwrap();
        let ok_before_v: Value = serde_json::from_slice(&ok_before).unwrap();
        assert_eq!(ok_before_v["result"]["tools"].as_array().unwrap().len(), 12);

        handle1.shutdown();
        let handle2 = start_mcp_http_server(
            store.clone(),
            Arc::clone(&registry),
            McpServerConfig {
                preferred_port: 0,
                info_file_path: Some(info_path.clone()),
                background_cache_dir: Some(dir.join("bg")),
                avatar_cache_dir: Some(dir.join("av")),
                scene_layouts_path: Some(dir.join("layouts.json")),
                pacer_config: RatePacerConfig::disabled_for_test(),
                ..McpServerConfig::default()
            },
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
        assert_ne!(handle2.auth_token(), tok1);

        // ブリッジを再起動せずそのまま呼び出すと、1 回再読込して新サーバーへ自動追従する
        let ok_after = bridge.handle_raw_message(&tools_req).await.unwrap();
        let ok_after_v: Value = serde_json::from_slice(&ok_after).unwrap();
        assert_eq!(ok_after_v["result"]["tools"].as_array().unwrap().len(), 12);

        // 4. 再読込しても 401 が続く場合は無限リトライせず -32001 案内エラーを返し、トークンを絶対に含めない
        let bogus_token = "SECRET_BOGUS_TOKEN_MUST_NOT_LEAK_999";
        let bad_info = McpServerInfo {
            pid: std::process::id(),
            port: handle2.info.port,
            endpoint_url: handle2.info.endpoint_url.clone(),
            auth_token: bogus_token.to_string(),
            stage_protocol_version: "0.2".to_string(),
            started_at: "2026-12-26T00:00:00+09:00".to_string(),
        };
        fs::write(&info_path, serde_json::to_string(&bad_info).unwrap()).unwrap();
        restrict_info_file_permissions(&info_path).unwrap();
        // キャッシュ側も古い無効トークンにして「再読込→それでも401」を再現
        bridge.cached_target = Some(VerifiedMcpTarget {
            pid: std::process::id(),
            port: handle2.info.port,
            auth_token: "OLD_STALE_TOKEN_000".to_string(),
        });
        let auth_fail_bytes = bridge.handle_raw_message(&tools_req).await.unwrap();
        let auth_fail_str = String::from_utf8_lossy(&auth_fail_bytes);
        assert!(!auth_fail_str.contains(bogus_token));
        assert!(!auth_fail_str.contains("OLD_STALE_TOKEN_000"));
        assert!(!auth_fail_str.contains(handle2.auth_token()));
        let auth_fail_v: Value = serde_json::from_slice(&auth_fail_bytes).unwrap();
        assert_eq!(auth_fail_v["error"]["code"], ERR_CODE_AUTH_FAILED);
        assert!(auth_fail_v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("認証トークンが一致しません"));

        // 5. 16KB 超過の不正ファイルはセキュリティ拒否
        fs::write(&info_path, "x".repeat((MAX_INFO_FILE_BYTES + 10) as usize)).unwrap();
        restrict_info_file_permissions(&info_path).unwrap();
        assert!(matches!(
            load_verified_mcp_server_info(&info_path),
            Err(InfoLoadError::SecurityViolation(_))
        ));

        handle2.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn io_error_retry_policy_blocks_all_mutating_and_unknown_tools() {
        for safe in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"ping"}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"board_read_thread","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"board_wait_for_turn","arguments":{}}}),
        ] {
            assert!(is_safe_to_retry_on_io_error(&safe), "expected safe: {}", safe);
        }

        for unsafe_req in [
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"board_post","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"board_join","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"board_leave","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"board_retract_post","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"board_declare_capabilities","arguments":{}}}),
            json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"unknown_future_tool","arguments":{}}}),
        ] {
            assert!(
                !is_safe_to_retry_on_io_error(&unsafe_req),
                "must NOT retry mutating/unknown tool on IoError: {}",
                unsafe_req
            );
        }
    }

    #[tokio::test]
    async fn mutating_post_never_auto_retries_on_io_error_after_save_and_restart() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::net::TcpListener;

        let dir = temp_dir("codex_io_no_dup");
        let info_path = dir.join("mcp_server.json");

        // 1. 「投稿を受信・保存した直後に応答を返さず切断する」旧サーバーを模擬
        let listener1 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port1 = listener1.local_addr().unwrap().port();
        let server1_hits = Arc::new(AtomicUsize::new(0));
        let server1_hits_c = Arc::clone(&server1_hits);

        // 2. 再起動先の新サーバー（別ポート・別トークン）を起動し mcp_server.json を指す
        let listener2 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port2 = listener2.local_addr().unwrap().port();
        let server2_post_hits = Arc::new(AtomicUsize::new(0));
        let server2_post_hits_c = Arc::clone(&server2_post_hits);

        let info2 = McpServerInfo {
            pid: std::process::id(),
            port: port2,
            endpoint_url: format!("http://127.0.0.1:{}/mcp", port2),
            auth_token: "new_server_token_after_restart".to_string(),
            stage_protocol_version: "0.2".to_string(),
            started_at: "2026-12-26T09:45:00+09:00".to_string(),
        };
        fs::write(&info_path, serde_json::to_string(&info2).unwrap()).unwrap();
        restrict_info_file_permissions(&info_path).unwrap();

        let task1 = tokio::spawn(async move {
            if let Ok((mut s, _)) = listener1.accept().await {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                // 投稿を保存した直後に応答を返さず即切断（IoError を発生させる）
                server1_hits_c.fetch_add(1, Ordering::SeqCst);
                drop(s);
            }
        });

        let task2 = tokio::spawn(async move {
            if let Ok((mut s, _)) = listener2.accept().await {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                if text.contains("board_post") {
                    server2_post_hits_c.fetch_add(1, Ordering::SeqCst);
                }
                let body = br#"{"jsonrpc":"2.0","id":2,"result":{"tools":[]}}"#;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(body).await;
            }
        });

        // ブリッジは旧サーバー（port1）をキャッシュしている状態
        let mut bridge = McpStdioBridge::new(info_path.clone());
        bridge.cached_target = Some(VerifiedMcpTarget {
            pid: std::process::id(),
            port: port1,
            auth_token: "old_server_token_before_restart".to_string(),
        });

        // idempotency_key なしの board_post が旧サーバー保存直後に切断された場合：
        // 新サーバー（port2）へ自動再送せず ERR_CODE_POSSIBLE_SENT を返すこと！
        let post_req = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "board_post",
                "arguments": {
                    "stage_protocol_version": "0.2",
                    "session_id": "s1",
                    "thread_id": "t1",
                    "body": "二重送信されてはいけない投稿"
                }
            }
        }))
        .unwrap();
        let resp_bytes = bridge.handle_raw_message(&post_req).await.unwrap();
        let resp: Value = serde_json::from_slice(&resp_bytes).unwrap();
        assert_eq!(resp["error"]["code"], ERR_CODE_POSSIBLE_SENT);
        assert!(resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("二重送信防止"));

        task1.await.unwrap();
        assert_eq!(server1_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            server2_post_hits.load(Ordering::SeqCst),
            0,
            "board_post must NOT be auto-retried to restarted server on IoError"
        );

        // 直後の読み取り系（tools/list）はキャッシュ破棄済みなので新サーバー（port2）へ正常復帰する
        let tools_req = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        }))
        .unwrap();
        let tools_resp_bytes = bridge.handle_raw_message(&tools_req).await.unwrap();
        let tools_resp: Value = serde_json::from_slice(&tools_resp_bytes).unwrap();
        assert_eq!(tools_resp["id"], 2);
        assert_eq!(tools_resp["result"]["tools"], json!([]));
        task2.await.unwrap();

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bridge_sends_heartbeats_while_waiting_for_mcp_response() {
        use tokio::net::TcpListener;

        async fn read_request(stream: &mut TcpStream) -> Value {
            let mut reader = BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.split_once(':')
                    .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .map(|(_, value)| value)
                {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).await.unwrap();
            serde_json::from_slice(&body).unwrap()
        }

        async fn reply(stream: &mut TcpStream, body: Value) {
            let body = serde_json::to_vec(&body).unwrap();
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(&body).await.unwrap();
        }

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mut bridge = McpStdioBridge::new(PathBuf::from("unused"));
        bridge.cached_target = Some(VerifiedMcpTarget {
            pid: std::process::id(),
            port: listener.local_addr().unwrap().port(),
            auth_token: "test-token".to_string(),
        });
        let interval = Duration::from_millis(100);
        bridge.active_sessions.insert("p_test".into(), ActiveBridgeSession {
            participant_id: "p_test".into(),
            session_id: "test-session".into(),
            interval,
            next_due: tokio::time::Instant::now() + interval,
            consecutive_errors: 0,
        });

        let (mut client_w, bridge_r) = tokio::io::duplex(8192);
        let (bridge_w, client_r) = tokio::io::duplex(8192);
        let bridge_task = tokio::spawn(async move {
            bridge.run_io_loop(BufReader::new(bridge_r), bridge_w).await.unwrap();
        });
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"board_wait_for_turn","arguments":{"wait_seconds":20}
        }});
        write_stdio_message(&mut client_w, &serde_json::to_vec(&request).unwrap(), StdioFraming::Ndjson).await.unwrap();
        tokio::time::timeout(Duration::from_secs(4), async {
            let mut waiting = None;
            let mut heartbeats = 0;
            while waiting.is_none() || heartbeats < 2 {
                let (mut conn, _) = listener.accept().await.unwrap();
                let rpc = read_request(&mut conn).await;
                match rpc["params"]["name"].as_str().unwrap() {
                    "board_wait_for_turn" => waiting = Some(conn),
                    "board_heartbeat" => {
                        assert_eq!(rpc["params"]["arguments"]["session_id"], "test-session");
                        if waiting.is_some() {
                            heartbeats += 1;
                        }
                        reply(&mut conn, json!({"jsonrpc":"2.0","id":rpc["id"],"result":{}})).await;
                    }
                    name => panic!("unexpected tool: {name}"),
                }
            }
            reply(&mut waiting.unwrap(), json!({"jsonrpc":"2.0","id":1,"result":{}})).await;
            let (raw, _) = read_stdio_message(&mut BufReader::new(client_r)).await.unwrap().unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap()["id"], 1);
        }).await.expect("heartbeats must continue while the tool response is held");

        drop(client_w);
        tokio::time::timeout(Duration::from_secs(2), bridge_task).await.unwrap().unwrap();
    }

    #[test]
    fn bridge_tracks_multiple_sessions_and_clears_only_left_participant() {
        let mut bridge = McpStdioBridge::new(PathBuf::from("dummy_mcp_server.json"));

        let join_req_1 = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "board_join", "arguments": { "display_name": "Codex" } }
        });
        let join_resp_1 = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "isError": false,
                "structuredContent": {
                    "participant_id": "p_codex",
                    "session_id": "sess_1",
                    "presence_ttl_secs": 30
                }
            }
        }))
        .unwrap();
        bridge.update_active_sessions_from_exchange(&join_req_1, &join_resp_1);

        let join_req_2 = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "board_join", "arguments": { "display_name": "Claude" } }
        });
        let join_resp_2 = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {
                "isError": false,
                "structuredContent": {
                    "participant_id": "p_claude",
                    "session_id": "sess_2",
                    "presence_ttl_secs": 24
                }
            }
        }))
        .unwrap();
        bridge.update_active_sessions_from_exchange(&join_req_2, &join_resp_2);

        assert_eq!(bridge.active_sessions.len(), 2);
        assert_eq!(
            bridge.active_sessions.get("p_codex").unwrap().interval,
            Duration::from_secs(10)
        );
        assert_eq!(
            bridge.active_sessions.get("p_claude").unwrap().interval,
            Duration::from_secs(8)
        );

        let leave_req_1 = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "board_leave", "arguments": { "participant_id": "p_codex", "session_id": "sess_1" } }
        });
        bridge.update_active_sessions_from_exchange(
            &leave_req_1,
            br#"{"result":{"structuredContent":{"participant_id":"p_codex","left":true}}}"#,
        );
        assert!(!bridge.active_sessions.contains_key("p_codex"));
        assert!(bridge.active_sessions.contains_key("p_claude"));
    }

    #[test]
    fn bridge_heartbeat_retries_transient_errors_and_stops_on_session_error() {
        let mut errs = 0u32;
        let ok_resp = HttpPostOutcome::Response {
            status: 200,
            body: br#"{"jsonrpc":"2.0","id":"1","result":{"isError":false}}"#.to_vec(),
        };
        assert_eq!(
            classify_bridge_heartbeat_outcome(&ok_resp, &mut errs),
            HeartbeatOutcomeAction::ResetAndContinue
        );
        assert_eq!(errs, 0);

        // 一時的な接続不能は 2 回目までリトライ、3 回目で停止
        assert_eq!(
            classify_bridge_heartbeat_outcome(&HttpPostOutcome::ConnectFailed, &mut errs),
            HeartbeatOutcomeAction::RetryTransient
        );
        assert_eq!(errs, 1);
        assert_eq!(
            classify_bridge_heartbeat_outcome(&HttpPostOutcome::IoError("timeout".to_string()), &mut errs),
            HeartbeatOutcomeAction::RetryTransient
        );
        assert_eq!(errs, 2);
        assert_eq!(
            classify_bridge_heartbeat_outcome(&HttpPostOutcome::ConnectFailed, &mut errs),
            HeartbeatOutcomeAction::StopSession
        );

        // セッション失効（isError: true）や 401 は 1 回で即停止（自動再参加しない）
        let mut errs2 = 0u32;
        let expired_resp = HttpPostOutcome::Response {
            status: 200,
            body: br#"{"jsonrpc":"2.0","id":"2","result":{"isError":true}}"#.to_vec(),
        };
        assert_eq!(
            classify_bridge_heartbeat_outcome(&expired_resp, &mut errs2),
            HeartbeatOutcomeAction::StopSession
        );
        let unauth_resp = HttpPostOutcome::Response {
            status: 401,
            body: Vec::new(),
        };
        assert_eq!(
            classify_bridge_heartbeat_outcome(&unauth_resp, &mut errs2),
            HeartbeatOutcomeAction::StopSession
        );
    }

    #[tokio::test]
    async fn issue37_bridge_sends_version_header_and_emits_tools_list_changed_on_restart() {
        use tokio::net::TcpListener;
        let dir = std::env::temp_dir().join(format!(
            "aionstage_issue37_bridge_{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        let info_path = dir.join("mcp_server.json");

        // 1つ目のモックサーバー（1回目は X-Bridge-Version 確認＋200、2回目は 401 で再読込を促す）
        let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port1 = listener1.local_addr().unwrap().port();
        let seen_ver_hdr = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let seen_ver_hdr_c = std::sync::Arc::clone(&seen_ver_hdr);
        let srv1 = tokio::spawn(async move {
            for attempt in 0..2 {
                if let Ok((mut s, _)) = listener1.accept().await {
                    let mut buf = vec![0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if attempt == 0 {
                        let req = String::from_utf8_lossy(&buf[..n]).to_string();
                        *seen_ver_hdr_c.lock().unwrap() = req;
                        let body = br#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                        let _ = s.write_all(body).await;
                    } else {
                        let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = s.write_all(resp.as_bytes()).await;
                    }
                    let _ = s.shutdown().await;
                }
            }
        });

        // 2つ目のモックサーバー（再起動後の新ポート・新トークン）
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port2 = listener2.local_addr().unwrap().port();
        let srv2 = tokio::spawn(async move {
            if let Ok((mut s, _)) = listener2.accept().await {
                let mut buf = vec![0u8; 4096];
                let _ = s.read(&mut buf).await;
                let body = br#"{"jsonrpc":"2.0","id":2,"result":{"ok":true}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.write_all(body).await;
                let _ = s.shutdown().await;
            }
        });

        // 1回目用の mcp_server.json を書き出し
        let info1 = json!({
            "pid": 1001,
            "port": port1,
            "endpoint_url": format!("http://127.0.0.1:{}/mcp", port1),
            "auth_token": "tok_old_1",
            "stage_protocol_version": "0.2",
            "started_at": "2026-12-29T00:00:00Z"
        });
        fs::write(&info_path, serde_json::to_vec(&info1).unwrap()).unwrap();
        #[cfg(windows)]
        let _ = win_acl::set_current_user_only_dacl(&info_path);

        let mut bridge = McpStdioBridge::new(info_path.clone());
        let resp1 = bridge
            .handle_raw_message(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&resp1).contains("\"ok\":true"),
            "unexpected resp1: {}",
            String::from_utf8_lossy(&resp1)
        );
        assert!(!bridge.pending_tools_list_changed);
        let raw_hdr = seen_ver_hdr.lock().unwrap().clone();
        assert!(
            raw_hdr.contains(&format!("X-Bridge-Version: {}", BRIDGE_VERSION)),
            "expected X-Bridge-Version header, got: {}",
            raw_hdr
        );

        // サーバー再起動を模擬（mcp_server.json を新ポート・新トークンへ更新）
        let info2 = json!({
            "pid": 2002,
            "port": port2,
            "endpoint_url": format!("http://127.0.0.1:{}/mcp", port2),
            "auth_token": "tok_new_2",
            "stage_protocol_version": "0.2",
            "started_at": "2026-12-29T00:01:00Z"
        });
        fs::write(&info_path, serde_json::to_vec(&info2).unwrap()).unwrap();
        #[cfg(windows)]
        let _ = win_acl::set_current_user_only_dacl(&info_path);

        // run_io_loop 経由で 2 回目を送ると、401→再読込→新サーバー応答直後に notifications/tools/list_changed が出力される
        let input = b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n";
        let mut out_buf: Vec<u8> = Vec::new();
        bridge
            .run_io_loop(BufReader::new(&input[..]), &mut out_buf)
            .await
            .unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(3), srv1).await;
        let _ = tokio::time::timeout(Duration::from_secs(3), srv2).await;

        let out_str = String::from_utf8_lossy(&out_buf);
        let lines: Vec<&str> = out_str.lines().collect();
        assert_eq!(lines.len(), 2, "expected response + tools/list_changed, got: {}", out_str);
        assert!(lines[0].contains("\"id\":2"));
        assert!(lines[1].contains("notifications/tools/list_changed"));

        let _ = fs::remove_dir_all(&dir);
    }
}
