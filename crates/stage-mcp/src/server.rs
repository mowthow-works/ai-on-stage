use crate::{
    authorize_board_post, authorize_board_read, handle_board_join,
    BoardDeclareCapabilitiesRequest, BoardHeartbeatRequest, BoardJoinRequest,
    BoardJoinThreadRequest, BoardLeaveRequest, BoardLeaveThreadRequest, BoardPostRequest,
    BoardReadPostRequest, BoardReadThreadRequest, BoardRetractPostRequest, BoardSearchRequest,
    BoardUploadAvatarRequest, BoardWaitForTurnRequest, ProtocolError, DEFAULT_MCP_PORT,
    ERR_CONFLICT, ERR_FORBIDDEN, ERR_INVALID_REQUEST, ERR_NOT_FOUND, ERR_NOT_THREAD_MEMBER,
    ERR_POST_APPROVAL_REQUIRED, ERR_PROTOCOL_VERSION_UNSUPPORTED, ERR_RATE_LIMITED,
    ERR_SESSION_NOT_FOUND, ERR_TURN_CANCELLED, MCP_HEALTH_SERVICE_ID, MCP_PROTOCOL_VERSION,
    STAGE_UNTRUSTED_DATA_NOTICE,
};
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use stage_core::background_cache::{
    BackgroundCacheStore, MAX_BACKGROUND_BYTES, MAX_BACKGROUND_VIDEO_BYTES,
    MAX_BACKGROUND_VIDEO_DURATION_SECS, MAX_BACKGROUND_VIDEO_HEIGHT, MAX_BACKGROUND_VIDEO_WIDTH,
};
use stage_core::pushed_audio::{validate_pushed_audio_segments, PushedAudioSegment};
use stage_core::rate_pacer::{ParticipantRatePacer, RatePacerConfig};
use stage_core::scene_layouts::{
    CastPlacement, LogPanelLayout, SavedSceneLayout, SceneLayoutStore,
};
use stage_core::store::{
    ConversationStore, DiaryQuery, NewPostInput, NewSceneChangeInput, PostRecord,
    PostRetractedRecord, SceneChangedRecord,
};
use stage_participants::adapter::{
    validate_local_endpoint_url, validate_tool_prefix, AdapterStore, ParticipantAdapter,
    PullTurnAdapter,
};
use stage_participants::avatar_cache::{
    decode_base64_bounded, inspect_image_header, AvatarCacheStore, AvatarSpriteInput,
    MAX_AVATAR_BYTES,
};
use stage_participants::relay::RelayRuntimeStatus;
use stage_participants::turn_hub::{
    PullTurnHub, TurnRoutingDirective, TurnSubmitError, WaitTurnOutcome,
    DEFAULT_WAIT_FOR_TURN_SECS, MAX_WAIT_FOR_TURN_SECS,
};
use stage_participants::{
    check_protocol_version, AutoJoinPolicy, DeclaredCapabilitiesRecord, DeclaredMascotEndpoint,
    Participant, ParticipantRegistry, PresenceState, ThreadJoinOutcome, ThreadLeaveOutcome,
    ThreadMembershipSnapshot, ThreadMembershipStore, DEFAULT_PRESENCE_TTL_SECS,
    PERSONAL_AI_STAGE_EXTENSION_VERSION, STAGE_PROTOCOL_VERSION,
};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

const RELAY_TURN_NOTICE: &str = "リレーへの返答には board_wait_for_turn で受け取った turn_id を board_post に指定してください。turn_id なしの通常投稿は発言順を進めません。";
const NORMAL_POST_TURN_WARNING: &str = "通常投稿として保存済みです。リレーの発言順は進んでいません。";
const MODERATOR_WAIT_NOTICE: &str = "あなたは司会です。action='close' で閉会するかリレー停止を確認するまで、投稿後もチャット応答を終えず board_wait_for_turn を続けてください。";
const MODERATOR_CONTINUE_NEXT_ACTION_NOTICE: &str = "司会ターンを継続中です。action='close' で閉会するかリレー停止を確認するまで、続けて board_wait_for_turn で次の発言順を待ってください。";
const ERR_MODERATOR_LEAVE_CONFIRMATION_REQUIRED: &str = "MODERATOR_LEAVE_CONFIRMATION_REQUIRED";
const MODERATOR_LEAVE_WARNING: &str = "あなたは現在アクティブなリレーの司会です。途中で退出すると会議が停止します。必ず人間に確認したうえで、閉会（action='close'）してから退出するか、確認済みなら confirm_leave_as_moderator: true を指定して再送してください。";

const MAX_HTTP_HEADER_BYTES: usize = 32 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 256 * 1024;
const MAX_MCP_BODY_BYTES: usize = 48 * 1024 * 1024; // Push型立ち絵一式(最大32枚PNG)および音声WAV(最大10MB)許容上限
const MAX_UI_UPLOAD_BODY_BYTES: usize = 8 * 1024 * 1024; // 5MB 画像の Base64 + JSON ラッパ上限
const MAX_UI_VIDEO_UPLOAD_BODY_BYTES: usize = 26 * 1024 * 1024; // 25MB 動画 raw binary 上限

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerInfo {
    pub pid: u32,
    pub port: u16,
    pub endpoint_url: String,
    pub auth_token: String,
    pub stage_protocol_version: String,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpPublicStatus {
    pub running: bool,
    pub port: u16,
    pub endpoint_url: String,
    pub token_masked: String,
    pub info_file_path: Option<String>,
    pub stage_protocol_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostApprovalRequestEvent {
    pub participant_id: String,
    pub display_name: String,
    pub thread_id: String,
    pub requested_permission: String,
    pub requested_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityApprovalRequestEvent {
    pub participant_id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_label: Option<String>,
    pub endpoint_url: String,
    pub tool_prefix: String,
    pub tools: Vec<String>,
    pub voice_mode: String,
    pub avatar_mode: String,
    pub lease_supported: bool,
    pub declared_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DropHoverEvent {
    pub hovering: bool,
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DropJoinRequestEvent {
    pub display_name: String,
    pub provider: String,
    pub endpoint_url: String,
    pub exchange_code: String,
    pub expires_in_secs: u64,
    pub requested_at: String,
}

#[derive(Debug, Clone)]
pub enum McpServerEvent {
    ParticipantUpdated(Participant),
    /// 本人セッションからの明示退出（UI通知では任意 reason を露出せず固定文言のみ表示）
    ParticipantLeft {
        participant_id: String,
        display_name: String,
    },
    PostAdded {
        post: PostRecord,
        participant: Participant,
        pushed_audio: Option<Vec<PushedAudioSegment>>,
    },
    /// 未承認投稿時の承認バナー用イベント（投稿本文は一切含めない）
    PostApprovalRequested(PostApprovalRequestEvent),
    /// 能力自己申告（任意マスコットMCP）の人間承認バナー用イベント（自動接続しない）
    CapabilityDeclared(CapabilityApprovalRequestEvent),
    /// 自己投稿の論理撤回イベント
    PostRetracted(PostRetractedRecord),
    /// 場面変更（背景・暗転・言葉表示モード）が JSONL へ記録されたイベント
    SceneChanged(SceneChangedRecord),
    /// Issue #3: マスコットのドラッグドロップ参加依頼（ワンタイム引換コードのみ・秘密なし）
    DropJoinRequested(DropJoinRequestEvent),
    /// Issue #3: マスコットをドラッグ中にステージ上へホバーした通知（視覚演出のみ）
    DropHover(DropHoverEvent),
    /// Issue #37: 旧バージョンの ai-on-stage-bridge からの接続を検知した警告イベント
    StaleBridgeDetected {
        bridge_version: String,
        server_version: String,
    },
    /// Issue #56: スレッド単位の参加状態が更新されたイベント
    ThreadMembershipChanged(ThreadMembershipSnapshot),
}

pub type McpEventSink = Arc<dyn Fn(McpServerEvent) + Send + Sync>;
pub type RelayStatusProvider = Arc<dyn Fn() -> Option<RelayRuntimeStatus> + Send + Sync>;
pub type SelectedThreadProvider = Arc<dyn Fn() -> Option<String> + Send + Sync>;
pub type ThreadStopHandler = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

#[derive(Clone)]
pub struct McpServerConfig {
    pub preferred_port: u16,
    pub info_file_path: Option<PathBuf>,
    pub background_cache_dir: Option<PathBuf>,
    pub avatar_cache_dir: Option<PathBuf>,
    pub scene_layouts_path: Option<PathBuf>,
    pub adapters: Option<Arc<Mutex<AdapterStore>>>,
    pub membership: Option<Arc<Mutex<ThreadMembershipStore>>>,
    pub turn_hub: Option<PullTurnHub>,
    pub relay_status_provider: Option<RelayStatusProvider>,
    pub selected_thread_provider: Option<SelectedThreadProvider>,
    pub thread_stop_handler: Option<ThreadStopHandler>,
    pub presence_ttl_secs: i64,
    pub pacer_config: RatePacerConfig,
    pub demo_mode: bool,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            preferred_port: DEFAULT_MCP_PORT,
            info_file_path: None,
            background_cache_dir: None,
            avatar_cache_dir: None,
            scene_layouts_path: None,
            adapters: None,
            membership: None,
            turn_hub: None,
            relay_status_provider: None,
            selected_thread_provider: None,
            thread_stop_handler: None,
            presence_ttl_secs: DEFAULT_PRESENCE_TTL_SECS,
            pacer_config: RatePacerConfig::production(),
            demo_mode: false,
        }
    }
}

pub struct McpServerHandle {
    pub info: McpServerInfo,
    /// UI 専用 HTTP API（`/api/v1/*`）の独立 Bearer トークン（`mcp_server.json` には絶対に出力しない）。
    ui_auth_token: String,
    info_file_path: Option<PathBuf>,
    shutdown_flag: Arc<AtomicBool>,
    accept_task: tokio::task::JoinHandle<()>,
    sweep_task: tokio::task::JoinHandle<()>,
}

impl McpServerHandle {
    pub fn public_status(&self) -> McpPublicStatus {
        let masked = if self.info.auth_token.len() >= 8 {
            format!(
                "{}••••{}",
                &self.info.auth_token[..4],
                &self.info.auth_token[self.info.auth_token.len() - 4..]
            )
        } else {
            "••••••••".to_string()
        };
        McpPublicStatus {
            running: !self.shutdown_flag.load(Ordering::Acquire),
            port: self.info.port,
            endpoint_url: self.info.endpoint_url.clone(),
            token_masked: masked,
            info_file_path: self
                .info_file_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
            stage_protocol_version: self.info.stage_protocol_version.clone(),
        }
    }

    pub fn auth_token(&self) -> &str {
        &self.info.auth_token
    }

    pub fn ui_auth_token(&self) -> &str {
        &self.ui_auth_token
    }

    pub fn api_base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.info.port)
    }

    pub fn shutdown(&self) {
        self.shutdown_flag.store(true, Ordering::Release);
        self.accept_task.abort();
        self.sweep_task.abort();
        if let Some(ref p) = self.info_file_path {
            cleanup_info_if_mine(p);
        }
    }
}

impl Drop for McpServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Clone)]
struct ServerContext {
    port: u16,
    auth_token: String,
    ui_auth_token: String,
    store: ConversationStore,
    background_cache: BackgroundCacheStore,
    avatar_cache: AvatarCacheStore,
    scene_layouts: SceneLayoutStore,
    registry: Arc<Mutex<ParticipantRegistry>>,
    adapters: Arc<Mutex<AdapterStore>>,
    membership: Arc<Mutex<ThreadMembershipStore>>,
    turn_hub: PullTurnHub,
    relay_status_provider: Option<RelayStatusProvider>,
    selected_thread_provider: Option<SelectedThreadProvider>,
    thread_stop_handler: Option<ThreadStopHandler>,
    pacer: Arc<Mutex<ParticipantRatePacer>>,
    pacer_config: RatePacerConfig,
    demo_mode: bool,
    notified_stale_bridges: Arc<Mutex<std::collections::HashSet<String>>>,
    sink: McpEventSink,
}

fn generate_random_hex_token() -> String {
    let mut bytes = [0u8; 32];
    if getrandom::fill(&mut bytes).is_err() {
        return format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    }
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn write_info_atomic(path: &Path, info: &McpServerInfo) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create_dir_all error: {}", e))?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let body = serde_json::to_string_pretty(info).map_err(|e| format!("serialize error: {}", e))?;
    fs::write(&tmp, body).map_err(|e| format!("write tmp error: {}", e))?;
    let _ = crate::bridge::restrict_info_file_permissions(&tmp);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename error: {}", e)
    })?;
    let _ = crate::bridge::restrict_info_file_permissions(path);
    Ok(())
}

pub fn cleanup_info_if_mine(path: &Path) {
    if let Ok(raw) = fs::read_to_string(path) {
        if let Ok(info) = serde_json::from_str::<McpServerInfo>(&raw) {
            if info.pid == std::process::id() {
                let _ = fs::remove_file(path);
            }
        }
    }
}

pub async fn start_mcp_http_server(
    store: ConversationStore,
    registry: Arc<Mutex<ParticipantRegistry>>,
    config: McpServerConfig,
    sink: McpEventSink,
) -> Result<McpServerHandle, String> {
    let listener = match TcpListener::bind(("127.0.0.1", config.preferred_port)).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("bind 127.0.0.1 failed: {}", e))?,
    };
    let port = listener
        .local_addr()
        .map_err(|e| format!("local_addr failed: {}", e))?
        .port();

    let auth_token = generate_random_hex_token();
    let ui_auth_token = generate_random_hex_token();
    let background_cache = BackgroundCacheStore::new(
        config
            .background_cache_dir
            .unwrap_or_else(stage_core::default_background_cache_dir),
    );
    let avatar_cache = AvatarCacheStore::new(
        config
            .avatar_cache_dir
            .unwrap_or_else(stage_core::default_avatar_cache_dir),
    );
    let scene_layouts = SceneLayoutStore::new(
        config
            .scene_layouts_path
            .unwrap_or_else(stage_core::default_scene_layouts_path),
    );
    let adapters = config
        .adapters
        .unwrap_or_else(|| Arc::new(Mutex::new(AdapterStore::new())));
    let membership = config.membership.unwrap_or_else(|| {
        Arc::new(Mutex::new(ThreadMembershipStore::new(
            AutoJoinPolicy::LocalAutoJoin,
        )))
    });
    let turn_hub = config.turn_hub.unwrap_or_else(PullTurnHub::new);
    let info = McpServerInfo {
        pid: std::process::id(),
        port,
        endpoint_url: format!("http://127.0.0.1:{}/mcp", port),
        auth_token: auth_token.clone(),
        stage_protocol_version: STAGE_PROTOCOL_VERSION.to_string(),
        started_at: Local::now().to_rfc3339(),
    };

    if let Some(ref info_path) = config.info_file_path {
        write_info_atomic(info_path, &info)?;
    }

    let shutdown_flag = Arc::new(AtomicBool::new(false));
    let ctx = ServerContext {
        port,
        auth_token,
        ui_auth_token: ui_auth_token.clone(),
        store: store.clone(),
        background_cache,
        avatar_cache,
        scene_layouts,
        registry: Arc::clone(&registry),
        adapters,
        membership,
        turn_hub,
        relay_status_provider: config.relay_status_provider.clone(),
        selected_thread_provider: config.selected_thread_provider.clone(),
        thread_stop_handler: config.thread_stop_handler.clone(),
        pacer: Arc::new(Mutex::new(ParticipantRatePacer::default())),
        pacer_config: config.pacer_config,
        demo_mode: config.demo_mode,
        notified_stale_bridges: Arc::new(Mutex::new(std::collections::HashSet::new())),
        sink: Arc::clone(&sink),
    };

    let sf_accept = Arc::clone(&shutdown_flag);
    let accept_task = tokio::spawn(async move {
        loop {
            if sf_accept.load(Ordering::Acquire) {
                break;
            }
            match listener.accept().await {
                Ok((stream, _)) => {
                    let c = ctx.clone();
                    tokio::spawn(async move {
                        handle_connection(stream, c).await;
                    });
                }
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    });

    // TTL 超過した外部参加者を offline に遷移（進行中スレッドは閉じない）
    let sf_sweep = Arc::clone(&shutdown_flag);
    let reg_sweep = Arc::clone(&registry);
    let store_sweep = store;
    let sink_sweep = sink;
    let ttl_secs = config.presence_ttl_secs.max(1);
    let sweep_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            interval.tick().await;
            if sf_sweep.load(Ordering::Acquire) {
                break;
            }
            let transitioned = {
                let Ok(mut reg) = reg_sweep.lock() else {
                    continue;
                };
                reg.sweep_stale_presence(Local::now(), ttl_secs)
            };
            if !transitioned.is_empty() {
                let latest_tid = store_sweep
                    .list_threads(None)
                    .first()
                    .map(|t| t.thread_id.clone());
                for p in transitioned {
                    if let Some(ref tid) = latest_tid {
                        let _ = store_sweep.append_presence(
                            tid,
                            &p.participant_id,
                            &p.display_name,
                            "offline",
                            "offline",
                        );
                    }
                    (sink_sweep)(McpServerEvent::ParticipantUpdated(p));
                }
            }
        }
    });

    Ok(McpServerHandle {
        info,
        ui_auth_token,
        info_file_path: config.info_file_path,
        shutdown_flag,
        accept_task,
        sweep_task,
    })
}

pub fn validate_http_security(
    headers: &HashMap<String, String>,
    expected_port: u16,
    expected_token: &str,
    require_auth: bool,
) -> Result<(), (u16, &'static str)> {
    let host = headers
        .get("host")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let allowed_ip = format!("127.0.0.1:{}", expected_port);
    let allowed_local = format!("localhost:{}", expected_port);
    if host != allowed_ip && host != allowed_local {
        return Err((403, "Forbidden Host"));
    }

    if let Some(origin) = headers.get("origin") {
        let orig = origin.trim().to_ascii_lowercase();
        let ok_origin = orig == format!("http://127.0.0.1:{}", expected_port)
            || orig == format!("http://localhost:{}", expected_port);
        if !ok_origin {
            return Err((403, "Forbidden Origin"));
        }
    }

    if require_auth {
        let auth = headers.get("authorization").map(|s| s.trim()).unwrap_or("");
        let Some(provided) = auth.strip_prefix("Bearer ").map(|s| s.trim()) else {
            return Err((401, "Unauthorized"));
        };
        if provided.is_empty() || !constant_time_eq(provided, expected_token) {
            return Err((401, "Unauthorized"));
        }
    }

    Ok(())
}

/// UI 専用 `/api/v1/*` 向けの厳格なセキュリティ検証。
/// - `Host` は `127.0.0.1:<port>` / `localhost:<port>` のみ許可（DNS リバインディング防止）
/// - `Origin` は Tauri WebView 既知 Origin のみ許可（ワイルドカード `*` 禁止）
/// - 認証トークンは MCP 参加者トークンとは独立した `ui_auth_token` のみ受理（Bearer ヘッダ限定、URL クエリ禁止）
pub fn validate_ui_http_security(
    headers: &HashMap<String, String>,
    expected_port: u16,
    expected_ui_token: &str,
    require_auth: bool,
) -> Result<Option<String>, (u16, &'static str)> {
    let host = headers
        .get("host")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let allowed_ip = format!("127.0.0.1:{}", expected_port);
    let allowed_local = format!("localhost:{}", expected_port);
    if host != allowed_ip && host != allowed_local {
        return Err((403, "Forbidden Host"));
    }

    let allowed_origin = if let Some(origin) = headers.get("origin") {
        let raw_orig = origin.trim();
        let orig_lower = raw_orig.to_ascii_lowercase();
        let ok = orig_lower == "http://127.0.0.1:1420"
            || orig_lower == "http://localhost:1420"
            || orig_lower == "http://tauri.localhost"
            || orig_lower == "https://tauri.localhost"
            || orig_lower == "tauri://localhost"
            || orig_lower == format!("http://127.0.0.1:{}", expected_port)
            || orig_lower == format!("http://localhost:{}", expected_port);
        if !ok {
            return Err((403, "Forbidden Origin"));
        }
        Some(raw_orig.to_string())
    } else {
        None
    };

    if require_auth {
        let auth = headers.get("authorization").map(|s| s.trim()).unwrap_or("");
        let Some(provided) = auth.strip_prefix("Bearer ").map(|s| s.trim()) else {
            return Err((401, "Unauthorized"));
        };
        if provided.is_empty() || !constant_time_eq(provided, expected_ui_token) {
            return Err((401, "Unauthorized"));
        }
    }

    Ok(allowed_origin)
}

async fn read_http_request(
    stream: &mut TcpStream,
) -> Result<(String, String, HashMap<String, String>, Vec<u8>), (u16, &'static str)> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut req_line))
        .await
        .map_err(|_| (408, "Request Timeout"))?
        .map_err(|_| (400, "Bad Request"))?;
    if n == 0 {
        return Err((400, "Empty Request"));
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().ok_or((400, "Bad Request"))?.to_string();
    let target = parts.next().ok_or((400, "Bad Request"))?.to_string();

    let mut headers = HashMap::new();
    let mut total_head = req_line.len();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err((408, "Header Timeout"));
        }
        let mut line = String::new();
        let bytes = tokio::time::timeout(rem, reader.read_line(&mut line))
            .await
            .map_err(|_| (408, "Header Timeout"))?
            .map_err(|_| (400, "Bad Request"))?;
        if bytes == 0 {
            break;
        }
        total_head += bytes;
        if total_head > MAX_HTTP_HEADER_BYTES {
            return Err((431, "Header Too Large"));
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let path_only = target.split('?').next().unwrap_or("/");
    let (max_body, body_timeout_secs) = if method == "POST" && path_only == "/api/v1/backgrounds/video" {
        (MAX_UI_VIDEO_UPLOAD_BODY_BYTES, 30)
    } else if method == "POST" && path_only == "/api/v1/backgrounds" {
        (MAX_UI_UPLOAD_BODY_BYTES, 15)
    } else if method == "POST" && path_only == "/mcp" {
        (MAX_MCP_BODY_BYTES, 30)
    } else {
        (MAX_HTTP_BODY_BYTES, 10)
    };

    let mut body = Vec::new();
    if let Some(cl_str) = headers.get("content-length") {
        let cl = cl_str
            .trim()
            .parse::<usize>()
            .map_err(|_| (400, "Invalid Content-Length"))?;
        if cl > max_body {
            return Err((413, "Payload Too Large"));
        }
        if cl > 0 {
            body.resize(cl, 0);
            tokio::time::timeout(
                Duration::from_secs(body_timeout_secs),
                reader.read_exact(&mut body),
            )
            .await
            .map_err(|_| (408, "Body Timeout"))?
            .map_err(|_| (400, "Body Read Error"))?;
        }
    }

    Ok((method, target, headers, body))
}

fn format_cors_headers(cors_origin: Option<&str>, is_preflight: bool) -> String {
    let Some(orig) = cors_origin else {
        return String::new();
    };
    if is_preflight {
        format!(
            "Access-Control-Allow-Origin: {}\r\nVary: Origin\r\nAccess-Control-Allow-Methods: GET, POST, PUT, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Authorization, Content-Type, Range, X-Background-Label, X-Video-Width, X-Video-Height, X-Video-Duration-Ms\r\nAccess-Control-Max-Age: 600\r\n",
            orig
        )
    } else {
        format!(
            "Access-Control-Allow-Origin: {}\r\nVary: Origin\r\n",
            orig
        )
    }
}

async fn write_json_response(stream: &mut TcpStream, code: u16, reason: &str, payload: &Value) {
    write_json_response_with_cors(stream, code, reason, payload, None).await;
}

async fn write_json_response_with_cors(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    payload: &Value,
    cors_origin: Option<&str>,
) {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    let cors = format_cors_headers(cors_origin, false);
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n{}Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        code,
        reason,
        body.len(),
        cors
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&body).await;
    let _ = stream.flush().await;
}

async fn write_binary_response_with_cors(
    stream: &mut TcpStream,
    mime: &str,
    bytes: &[u8],
    range_header: Option<&str>,
    cors_origin: Option<&str>,
) {
    let cors = format_cors_headers(cors_origin, false);
    let total = bytes.len();
    if let Some(rh) = range_header {
        if let Some(spec) = rh.trim().strip_prefix("bytes=") {
            if !spec.contains(',') {
                if let Some((start_s, end_s)) = spec.split_once('-') {
                    if let Ok(start) = start_s.trim().parse::<usize>() {
                        if start < total {
                            let end = if end_s.trim().is_empty() {
                                total - 1
                            } else {
                                end_s
                                    .trim()
                                    .parse::<usize>()
                                    .unwrap_or(total - 1)
                                    .min(total - 1)
                            };
                            if end >= start {
                                let slice = &bytes[start..=end];
                                let head = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Type: {}\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nAccept-Ranges: bytes\r\n{}Cache-Control: private, max-age=3600\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
                                    mime,
                                    slice.len(),
                                    start,
                                    end,
                                    total,
                                    cors
                                );
                                let _ = stream.write_all(head.as_bytes()).await;
                                let _ = stream.write_all(slice).await;
                                let _ = stream.flush().await;
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n{}Cache-Control: private, max-age=3600\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        mime,
        total,
        cors
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(bytes).await;
    let _ = stream.flush().await;
}

fn percent_decode_basic(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

fn parse_query_params(query: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(q) = query else {
        return map;
    };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k_raw, v_raw) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let k = percent_decode_basic(&k_raw.replace('+', " "));
        let v = percent_decode_basic(&v_raw.replace('+', " "));
        if !k.is_empty() {
            map.insert(k, v);
        }
    }
    map
}

async fn handle_ui_api(
    stream: &mut TcpStream,
    method: &str,
    path: &str,
    query_str: Option<&str>,
    headers: &HashMap<String, String>,
    body: &[u8],
    ctx: &ServerContext,
) {
    if method == "OPTIONS" {
        match validate_ui_http_security(headers, ctx.port, &ctx.ui_auth_token, false) {
            Ok(cors_orig) => {
                let cors = format_cors_headers(cors_orig.as_deref(), true);
                let head = format!(
                    "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n{}Connection: close\r\n\r\n",
                    cors
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.flush().await;
            }
            Err((code, msg)) => {
                write_json_response(stream, code, msg, &json!({ "error": msg })).await;
            }
        }
        return;
    }

    let cors_origin = match validate_ui_http_security(headers, ctx.port, &ctx.ui_auth_token, true) {
        Ok(o) => o,
        Err((code, msg)) => {
            let cors_for_err = if code == 401 {
                validate_ui_http_security(headers, ctx.port, &ctx.ui_auth_token, false)
                    .ok()
                    .flatten()
            } else {
                None
            };
            write_json_response_with_cors(
                stream,
                code,
                msg,
                &json!({ "error": msg }),
                cors_for_err.as_deref(),
            )
            .await;
            return;
        }
    };

    if method == "GET" && path == "/api/v1/capabilities" {
        write_json_response_with_cors(
            stream,
            200,
            "OK",
            &json!({
                "schema_version": 2,
                "runtime_mode": "local_tauri",
                "demo_mode": ctx.demo_mode,
                "capabilities": {
                    "scene_http_api": true,
                    "diary_http_api": true,
                    "user_background_upload": true,
                    "video_background_upload": true,
                    "scene_layout_persistence": true,
                    "local_mascot_lease": true,
                    "native_download_dir": true,
                    "window_exit_auto_leave": true
                },
                "limits": {
                    "max_image_bytes": MAX_BACKGROUND_BYTES,
                    "max_video_bytes": MAX_BACKGROUND_VIDEO_BYTES,
                    "max_video_width": MAX_BACKGROUND_VIDEO_WIDTH,
                    "max_video_height": MAX_BACKGROUND_VIDEO_HEIGHT,
                    "max_video_duration_secs": MAX_BACKGROUND_VIDEO_DURATION_SECS
                }
            }),
            cors_origin.as_deref(),
        )
        .await;
        return;
    }

    if method == "GET" && path == "/api/v1/backgrounds" {
        let items = ctx.background_cache.list_all_backgrounds();
        write_json_response_with_cors(
            stream,
            200,
            "OK",
            &json!({ "items": items }),
            cors_origin.as_deref(),
        )
        .await;
        return;
    }

    if method == "POST" && path == "/api/v1/backgrounds/video" {
        let label = headers
            .get("x-background-label")
            .map(|s| percent_decode_basic(s))
            .unwrap_or_else(|| "背景動画".to_string());
        let width = headers
            .get("x-video-width")
            .and_then(|s| s.trim().parse::<u32>().ok());
        let height = headers
            .get("x-video-height")
            .and_then(|s| s.trim().parse::<u32>().ok());
        let duration_ms = headers
            .get("x-video-duration-ms")
            .and_then(|s| s.trim().parse::<u64>().ok());

        match ctx
            .background_cache
            .store_user_video(body, &label, width, height, duration_ms)
        {
            Ok(item) => {
                write_json_response_with_cors(
                    stream,
                    200,
                    "OK",
                    &json!({ "item": item }),
                    cors_origin.as_deref(),
                )
                .await;
            }
            Err(err) => {
                write_json_response_with_cors(
                    stream,
                    400,
                    "Bad Request",
                    &json!({ "error": err }),
                    cors_origin.as_deref(),
                )
                .await;
            }
        }
        return;
    }

    if method == "POST" && path == "/api/v1/backgrounds" {
        let parsed: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(e) => {
                write_json_response_with_cors(
                    stream,
                    400,
                    "Bad Request",
                    &json!({ "error": format!("JSON parse error: {}", e) }),
                    cors_origin.as_deref(),
                )
                .await;
                return;
            }
        };
        let label = parsed
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or("ユーザー背景");
        let data_base64 = parsed
            .get("data_base64")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        match ctx.background_cache.store_user_image_base64(data_base64, label) {
            Ok(item) => {
                write_json_response_with_cors(
                    stream,
                    200,
                    "OK",
                    &json!({ "item": item }),
                    cors_origin.as_deref(),
                )
                .await;
            }
            Err(err) => {
                write_json_response_with_cors(
                    stream,
                    400,
                    "Bad Request",
                    &json!({ "error": err }),
                    cors_origin.as_deref(),
                )
                .await;
            }
        }
        return;
    }

    if method == "GET" {
        if let Some(bg_id) = path.strip_prefix("/api/v1/backgrounds/") {
            if !bg_id.is_empty() && !bg_id.contains('/') {
                match ctx.background_cache.load_user_media(bg_id) {
                    Ok((bytes, mime)) => {
                        let range_hdr = headers.get("range").map(|s| s.as_str());
                        write_binary_response_with_cors(
                            stream,
                            &mime,
                            &bytes,
                            range_hdr,
                            cors_origin.as_deref(),
                        )
                        .await;
                    }
                    Err(err) => {
                        write_json_response_with_cors(
                            stream,
                            404,
                            "Not Found",
                            &json!({ "error": err }),
                            cors_origin.as_deref(),
                        )
                        .await;
                    }
                }
                return;
            }
        }
    }

    if method == "DELETE" {
        if let Some(bg_id) = path.strip_prefix("/api/v1/backgrounds/") {
            if !bg_id.is_empty() && !bg_id.contains('/') {
                match ctx.background_cache.delete_user_media(bg_id) {
                    Ok(()) => {
                        write_json_response_with_cors(
                            stream,
                            200,
                            "OK",
                            &json!({ "deleted": true, "background_id": bg_id }),
                            cors_origin.as_deref(),
                        )
                        .await;
                    }
                    Err(err) => {
                        let (status, reason) = if err.starts_with("FORBIDDEN:") {
                            (403, "Forbidden")
                        } else if err.contains("見つかりません") {
                            (404, "Not Found")
                        } else {
                            (400, "Bad Request")
                        };
                        write_json_response_with_cors(
                            stream,
                            status,
                            reason,
                            &json!({ "error": err }),
                            cors_origin.as_deref(),
                        )
                        .await;
                    }
                }
                return;
            }
        }
    }

    if method == "GET" && path == "/api/v1/scene-layouts" {
        let layouts = ctx.scene_layouts.list();
        write_json_response_with_cors(
            stream,
            200,
            "OK",
            &json!({ "layouts": layouts }),
            cors_origin.as_deref(),
        )
        .await;
        return;
    }

    if let Some(raw_key) = path.strip_prefix("/api/v1/scene-layouts/") {
        if !raw_key.is_empty() && !raw_key.contains('/') {
            let scene_key = percent_decode_basic(raw_key);
            if method == "PUT" {
                let parsed: Value = match serde_json::from_slice(body) {
                    Ok(v) => v,
                    Err(e) => {
                        write_json_response_with_cors(
                            stream,
                            400,
                            "Bad Request",
                            &json!({ "error": format!("JSON parse error: {}", e) }),
                            cors_origin.as_deref(),
                        )
                        .await;
                        return;
                    }
                };
                let dim_override = parsed
                    .get("dim_override")
                    .and_then(|v| v.as_str())
                    .unwrap_or("auto")
                    .to_string();
                let blur_override = parsed
                    .get("blur_override")
                    .and_then(|v| v.as_str())
                    .unwrap_or("off")
                    .to_string();
                let speech_display_mode = parsed
                    .get("speech_display_mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("subtitle")
                    .to_string();
                let layout_preset = parsed
                    .get("layout_preset")
                    .and_then(|v| v.as_str())
                    .unwrap_or("auto_even")
                    .to_string();
                let cast_placements: Vec<CastPlacement> = parsed
                    .get("cast_placements")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let log_layout: LogPanelLayout = parsed
                    .get("log_layout")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                match ctx.scene_layouts.upsert(SavedSceneLayout {
                    scene_key,
                    dim_override,
                    blur_override,
                    speech_display_mode,
                    layout_preset,
                    cast_placements,
                    log_layout,
                    updated_at: String::new(),
                }) {
                    Ok(layout) => {
                        write_json_response_with_cors(
                            stream,
                            200,
                            "OK",
                            &json!({ "layout": layout }),
                            cors_origin.as_deref(),
                        )
                        .await;
                    }
                    Err(err) => {
                        write_json_response_with_cors(
                            stream,
                            400,
                            "Bad Request",
                            &json!({ "error": err }),
                            cors_origin.as_deref(),
                        )
                        .await;
                    }
                }
                return;
            }
            if method == "DELETE" {
                match ctx.scene_layouts.delete(&scene_key) {
                    Ok(removed) => {
                        write_json_response_with_cors(
                            stream,
                            200,
                            "OK",
                            &json!({ "removed": removed }),
                            cors_origin.as_deref(),
                        )
                        .await;
                    }
                    Err(err) => {
                        write_json_response_with_cors(
                            stream,
                            400,
                            "Bad Request",
                            &json!({ "error": err }),
                            cors_origin.as_deref(),
                        )
                        .await;
                    }
                }
                return;
            }
        }
    }

    if method == "POST" {
        if let Some(rest) = path.strip_prefix("/api/v1/threads/") {
            if let Some(thread_id) = rest.strip_suffix("/scene") {
                if !thread_id.is_empty() && !thread_id.contains('/') {
                    let parsed: Value = match serde_json::from_slice(body) {
                        Ok(v) => v,
                        Err(e) => {
                            write_json_response_with_cors(
                                stream,
                                400,
                                "Bad Request",
                                &json!({ "error": format!("JSON parse error: {}", e) }),
                                cors_origin.as_deref(),
                            )
                            .await;
                            return;
                        }
                    };
                    let background_kind = parsed
                        .get("background_kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or("preset")
                        .to_string();
                    let background_id = parsed
                        .get("background_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("preset_stage_dark")
                        .to_string();
                    let dim_override = parsed
                        .get("dim_override")
                        .and_then(|v| v.as_str())
                        .unwrap_or("auto")
                        .to_string();
                    let blur_override = parsed
                        .get("blur_override")
                        .and_then(|v| v.as_str())
                        .unwrap_or("off")
                        .to_string();
                    let speech_display_mode = parsed
                        .get("speech_display_mode")
                        .and_then(|v| v.as_str())
                        .unwrap_or("subtitle")
                        .to_string();
                    let layout_preset = parsed
                        .get("layout_preset")
                        .and_then(|v| v.as_str())
                        .unwrap_or("auto_even")
                        .to_string();
                    let cast_placements: Vec<CastPlacement> = parsed
                        .get("cast_placements")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                    let log_layout: LogPanelLayout = parsed
                        .get("log_layout")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                    let actor = parsed
                        .get("actor")
                        .and_then(|v| v.as_str())
                        .unwrap_or("human")
                        .to_string();

                    match ctx.store.append_scene_changed(NewSceneChangeInput {
                        thread_id: thread_id.to_string(),
                        background_kind,
                        background_id,
                        dim_override,
                        blur_override,
                        speech_display_mode,
                        layout_preset,
                        cast_placements,
                        log_layout,
                        actor,
                    }) {
                        Ok((rec, written)) => {
                            if written {
                                (ctx.sink)(McpServerEvent::SceneChanged(rec.clone()));
                            }
                            write_json_response_with_cors(
                                stream,
                                200,
                                "OK",
                                &json!({ "record": rec, "written": written }),
                                cors_origin.as_deref(),
                            )
                            .await;
                        }
                        Err(err) => {
                            let code = if err.contains("not found") { 404 } else { 400 };
                            let reason = if code == 404 { "Not Found" } else { "Bad Request" };
                            write_json_response_with_cors(
                                stream,
                                code,
                                reason,
                                &json!({ "error": err }),
                                cors_origin.as_deref(),
                            )
                            .await;
                        }
                    }
                    return;
                }
            }
        }
    }

    if method == "GET" && path == "/api/v1/diary/posts" {
        let params = parse_query_params(query_str);
        let include_retracted = params
            .get("include_retracted")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        let limit = params
            .get("limit")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(stage_core::store::DEFAULT_DIARY_LIMIT);
        let offset = params
            .get("offset")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        let diary_q = DiaryQuery {
            participant_id: params
                .get("participant_id")
                .or_else(|| params.get("speaker"))
                .cloned(),
            speaker_name: params.get("speaker_name").cloned(),
            keyword: params.get("q").cloned(),
            emotion: params.get("emotion").cloned(),
            date_from: params.get("date_from").cloned(),
            date_to: params.get("date_to").cloned(),
            include_retracted,
            limit,
            offset,
        };
        let res = ctx.store.query_diary_posts(&diary_q);
        write_json_response_with_cors(
            stream,
            200,
            "OK",
            &serde_json::to_value(&res).unwrap_or_else(|_| json!({})),
            cors_origin.as_deref(),
        )
        .await;
        return;
    }

    if method == "POST" {
        if let Some(rest) = path.strip_prefix("/api/v1/threads/") {
            if let Some((thread_id, post_rest)) = rest.split_once("/posts/") {
                if let Some(raw_post_id) = post_rest.strip_suffix("/retract") {
                    if !thread_id.is_empty()
                        && !thread_id.contains('/')
                        && !raw_post_id.is_empty()
                        && !raw_post_id.contains('/')
                    {
                        let post_id = percent_decode_basic(raw_post_id);
                        let parsed: Value = match serde_json::from_slice(body) {
                            Ok(v) => v,
                            Err(e) => {
                                write_json_response_with_cors(
                                    stream,
                                    400,
                                    "Bad Request",
                                    &json!({ "error": format!("JSON 解析エラー: {}", e) }),
                                    cors_origin.as_deref(),
                                )
                                .await;
                                return;
                            }
                        };
                        let actor = parsed
                            .get("actor_participant_id")
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim())
                            .unwrap_or("");
                        if actor.is_empty() {
                            write_json_response_with_cors(
                                stream,
                                400,
                                "Bad Request",
                                &json!({ "error": "actor_participant_id が必要です" }),
                                cors_origin.as_deref(),
                            )
                            .await;
                            return;
                        }
                        let reason = parsed.get("reason").and_then(|v| v.as_str());
                        match ctx.store.append_ui_post_retracted(
                            thread_id,
                            Some(&post_id),
                            None,
                            actor,
                            reason,
                        ) {
                            Ok((rec, newly_written)) => {
                                if newly_written {
                                    (ctx.sink)(McpServerEvent::PostRetracted(rec.clone()));
                                }
                                write_json_response_with_cors(
                                    stream,
                                    200,
                                    "OK",
                                    &json!({
                                        "record": rec,
                                        "newly_retracted": newly_written,
                                        "placeholder": stage_core::store::RETRACTED_POST_PLACEHOLDER,
                                    }),
                                    cors_origin.as_deref(),
                                )
                                .await;
                            }
                            Err(err) => {
                                let (code, status_txt) = if err.starts_with("FORBIDDEN:") {
                                    (403, "Forbidden")
                                } else if err.contains("not found") {
                                    (404, "Not Found")
                                } else {
                                    (400, "Bad Request")
                                };
                                write_json_response_with_cors(
                                    stream,
                                    code,
                                    status_txt,
                                    &json!({ "error": err }),
                                    cors_origin.as_deref(),
                                )
                                .await;
                            }
                        }
                        return;
                    }
                }
            }
        }

        if let Some(rest) = path.strip_prefix("/api/v1/participants/") {
            if let Some(raw_pid) = rest.strip_suffix("/kick") {
                if !raw_pid.is_empty() && !raw_pid.contains('/') {
                    let participant_id = percent_decode_basic(raw_pid);
                    let parsed: Value = if body.is_empty() {
                        json!({})
                    } else {
                        match serde_json::from_slice(body) {
                            Ok(v) => v,
                            Err(e) => {
                                write_json_response_with_cors(
                                    stream,
                                    400,
                                    "Bad Request",
                                    &json!({ "error": format!("JSON 解析エラー: {}", e) }),
                                    cors_origin.as_deref(),
                                )
                                .await;
                                return;
                            }
                        }
                    };
                    let req_thread_id = parsed
                        .get("thread_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string());

                    let kick_res: Result<stage_participants::Participant, (u16, &'static str, &'static str)> = {
                        match ctx.registry.lock() {
                            Err(_) => Err((500, "Internal Server Error", "registry poisoned")),
                            Ok(mut reg) => match reg.get(&participant_id) {
                                None => Err((404, "Not Found", "対象の参加者が見つかりません")),
                                Some(p) if p.client_kind == stage_participants::ClientKind::LocalDemo => {
                                    Err((403, "Forbidden", "FORBIDDEN: デモ参加者は強制退出できません"))
                                }
                                Some(_) => reg
                                    .remove_participant(&participant_id)
                                    .ok_or((404, "Not Found", "対象の参加者が見つかりません")),
                            },
                        }
                    };
                    let departed = match kick_res {
                        Ok(p) => p,
                        Err((code, status_txt, msg)) => {
                            write_json_response_with_cors(
                                stream,
                                code,
                                status_txt,
                                &json!({ "error": msg }),
                                cors_origin.as_deref(),
                            )
                            .await;
                            return;
                        }
                    };

                    ctx.turn_hub.cancel_participant(
                        &departed.participant_id,
                        "participant_kicked",
                        "管理者により舞台から退出されました",
                    );
                    if let Ok(mut adp) = ctx.adapters.lock() {
                        adp.remove(&departed.participant_id);
                    }

                    let target_thread_id = req_thread_id.or_else(|| {
                        ctx.store
                            .list_threads(None)
                            .first()
                            .map(|t| t.thread_id.clone())
                    });
                    if let Some(tid) = target_thread_id.as_deref() {
                        let _ = ctx.store.append_presence(
                            tid,
                            &departed.participant_id,
                            &departed.display_name,
                            "left",
                            "offline",
                        );
                    }

                    (ctx.sink)(McpServerEvent::ParticipantLeft {
                        participant_id: departed.participant_id.clone(),
                        display_name: departed.display_name.clone(),
                    });

                    write_json_response_with_cors(
                        stream,
                        200,
                        "OK",
                        &json!({
                            "participant_id": departed.participant_id,
                            "display_name": departed.display_name,
                            "kicked": true,
                            "thread_id": target_thread_id,
                        }),
                        cors_origin.as_deref(),
                    )
                    .await;
                    return;
                }
            }
        }
    }

    write_json_response_with_cors(
        stream,
        404,
        "Not Found",
        &json!({ "error": "Not Found" }),
        cors_origin.as_deref(),
    )
    .await;
}

async fn handle_connection(mut stream: TcpStream, ctx: ServerContext) {
    let (method, target, headers, body) = match read_http_request(&mut stream).await {
        Ok(v) => v,
        Err((code, msg)) => {
            write_json_response(&mut stream, code, msg, &json!({ "error": msg })).await;
            return;
        }
    };

    let (path, query_str) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target.as_str(), None),
    };

    if path.starts_with("/api/v1/") {
        handle_ui_api(&mut stream, &method, path, query_str, &headers, &body, &ctx).await;
        return;
    }

    if method == "POST" && path == "/internal/stage/drop_hover" {
        if headers.contains_key("origin") || body.len() > 1024 {
            write_json_response(&mut stream, 403, "Forbidden", &json!({ "error": "forbidden" })).await;
            return;
        }
        let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
        let hovering = parsed.get("hovering").and_then(|v| v.as_bool()).unwrap_or(false);
        let display_name = parsed
            .get("display_name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().chars().take(40).collect::<String>())
            .unwrap_or_else(|| "マスコット".to_string());
        (ctx.sink)(McpServerEvent::DropHover(DropHoverEvent {
            hovering,
            display_name,
        }));
        write_json_response(&mut stream, 200, "OK", &json!({ "ok": true })).await;
        return;
    }

    if method == "POST" && path == "/internal/stage/drop_join" {
        if headers.contains_key("origin") {
            write_json_response(
                &mut stream,
                403,
                "Forbidden",
                &json!({ "error": "Origin header is not allowed" }),
            )
            .await;
            return;
        }
        if body.len() > 4096 {
            write_json_response(
                &mut stream,
                413,
                "Payload Too Large",
                &json!({ "error": "drop_join payload too large" }),
            )
            .await;
            return;
        }
        let parsed: Value = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => {
                write_json_response(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "error": "invalid JSON" }),
                )
                .await;
                return;
            }
        };
        let display_name = parsed
            .get("display_name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().chars().take(40).collect::<String>())
            .unwrap_or_default();
        let provider = parsed
            .get("provider")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().chars().take(24).collect::<String>())
            .unwrap_or_else(|| "mascot".to_string());
        let endpoint_url = parsed
            .get("endpoint_url")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let exchange_code = parsed
            .get("exchange_code")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let expires_in_secs = parsed
            .get("expires_in_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(60)
            .clamp(10, 120);
        if display_name.is_empty()
            || exchange_code.len() < 16
            || exchange_code.len() > 128
            || stage_participants::adapter::validate_local_endpoint_url(&endpoint_url).is_err()
        {
            write_json_response(
                &mut stream,
                400,
                "Bad Request",
                &json!({ "error": "invalid drop_join fields or non-loopback endpoint_url" }),
            )
            .await;
            return;
        }
        (ctx.sink)(McpServerEvent::DropJoinRequested(DropJoinRequestEvent {
            display_name,
            provider,
            endpoint_url,
            exchange_code,
            expires_in_secs,
            requested_at: Local::now().to_rfc3339(),
        }));
        write_json_response(
            &mut stream,
            200,
            "OK",
            &json!({ "ok": true, "pending_human_approval": true }),
        )
        .await;
        return;
    }

    if method == "GET" && path == "/health" {
        if let Err((code, msg)) = validate_http_security(&headers, ctx.port, &ctx.auth_token, false)
        {
            write_json_response(&mut stream, code, msg, &json!({ "error": msg })).await;
            return;
        }
        write_json_response(
            &mut stream,
            200,
            "OK",
            &json!({
                "ok": true,
                "service": MCP_HEALTH_SERVICE_ID,
                "pid": std::process::id(),
                "version": env!("CARGO_PKG_VERSION"),
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
            }),
        )
        .await;
        return;
    }

    if path != "/mcp" {
        write_json_response(&mut stream, 404, "Not Found", &json!({ "error": "Not Found" })).await;
        return;
    }

    // 認証・Host・Origin 検証を必ずメソッド判定より先に実施する（未認証での 405 による存在推定を防止）
    if let Err((code, msg)) = validate_http_security(&headers, ctx.port, &ctx.auth_token, true) {
        write_json_response(&mut stream, code, msg, &json!({ "error": msg })).await;
        return;
    }

    // Issue #37: ブリッジのバージョンヘッダを照合し、旧バージョンなら 1 回だけ UI へ警告通知する
    if let Some(raw_bridge_ver) = headers.get("x-bridge-version") {
        let bridge_ver: String = raw_bridge_ver
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(48)
            .collect();
        let server_ver = env!("CARGO_PKG_VERSION");
        if !bridge_ver.is_empty() && bridge_ver != server_ver {
            let should_emit = ctx
                .notified_stale_bridges
                .lock()
                .map(|mut seen| seen.insert(bridge_ver.clone()))
                .unwrap_or(false);
            if should_emit {
                (ctx.sink)(McpServerEvent::StaleBridgeDetected {
                    bridge_version: bridge_ver,
                    server_version: server_ver.to_string(),
                });
            }
        }
    }

    if method != "POST" {
        // MCP Streamable HTTP 2025-03-26: 単独 GET SSE ストリーム / DELETE セッション未提供時は 405 + Allow: POST を返す
        let payload = br#"{"error":"Method Not Allowed"}"#;
        let head = format!(
            "HTTP/1.1 405 Method Not Allowed\r\nAllow: POST\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(payload).await;
        let _ = stream.flush().await;
        return;
    }

    let rpc: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            write_json_response(
                &mut stream,
                400,
                "Bad Request",
                &json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {}", e) }
                }),
            )
            .await;
            return;
        }
    };

    let has_id = rpc.get("id").is_some();
    let id = rpc.get("id").cloned().unwrap_or(Value::Null);
    let rpc_method = rpc.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = rpc.get("params").cloned().unwrap_or_else(|| json!({}));

    // JSON-RPC 通知（notifications/* または id なし）は状態変更・記録を行わず 202 Accepted（空ボディ）を返す
    if rpc_method.starts_with("notifications/") || !has_id {
        let head = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.flush().await;
        return;
    }

    let response = dispatch_jsonrpc(id, rpc_method, params, &ctx).await;
    write_json_response(&mut stream, 200, "OK", &response).await;
}

async fn dispatch_jsonrpc(id: Value, method: &str, params: Value, ctx: &ServerContext) -> Value {
    match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {},
                    "experimental": {
                        "personal_ai_stage": {
                            "version": PERSONAL_AI_STAGE_EXTENSION_VERSION,
                            "stage_protocol_version": STAGE_PROTOCOL_VERSION
                        }
                    }
                },
                "serverInfo": {
                    "name": "ai-on-stage",
                    "version": env!("CARGO_PKG_VERSION"),
                    "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                    "extension_version": PERSONAL_AI_STAGE_EXTENSION_VERSION
                }
            }
        }),
        "ping" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "resources/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "resources": []
            }
        }),
        "resources/templates/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "resourceTemplates": []
            }
        }),
        "prompts/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "prompts": []
            }
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": mcp_tool_definitions()
            }
        }),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match dispatch_tool_call(name, args, ctx).await {
                Ok(data) => {
                    let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_string());
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": data,
                            "isError": false
                        }
                    })
                }
                Err(err) => {
                    let text = serde_json::to_string(&err).unwrap_or_else(|_| err.message.clone());
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": err,
                            "isError": true
                        }
                    })
                }
            }
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {}", method) }
        }),
    }
}

async fn dispatch_tool_call(
    name: &str,
    args: Value,
    ctx: &ServerContext,
) -> Result<Value, ProtocolError> {
    match name {
        "board_join" | "board_hello" => {
            let req: BoardJoinRequest = serde_json::from_value(args).map_err(|e| ProtocolError {
                code: ERR_INVALID_REQUEST.to_string(),
                message: format!("invalid {} args: {}", name, e),
                retry_after_secs: None,
            })?;

            let include_history = req.include_history;
            let history_thread_id = req.history_thread_id.clone();
            let history_limit = req.history_limit.unwrap_or(20).clamp(1, 100);
            let history_since_res_no = req.history_since_res_no;
            let requested_avatar_revision = req
                .avatar_revision
                .as_deref()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            // 移行期の二重参加防止（Muse レビュー要件）：同一マスコットが既に Pull 型（mascot_adapter）でオンライン参加中なら拒否
            if req.client_kind == stage_participants::ClientKind::Mascot {
                let norm_name = req.display_name.trim().to_ascii_lowercase();
                let reg_guard = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let adp_guard = ctx.adapters.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "adapters poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let duplicate_pull = reg_guard.list().into_iter().any(|existing| {
                    existing.presence != PresenceState::Offline
                        && existing.display_name.trim().to_ascii_lowercase() == norm_name
                        && matches!(
                            adp_guard.get(&existing.participant_id),
                            Some(ParticipantAdapter::MascotMcp(_))
                        )
                });
                if duplicate_pull {
                    return Err(ProtocolError {
                        code: ERR_CONFLICT.to_string(),
                        message: format!(
                            "「{}」はすでに Pull 型マスコットとして参加中です（二重参加防止のため既存接続を解除してから再参加してください）",
                            req.display_name.trim()
                        ),
                        retry_after_secs: None,
                    });
                }
            }

            // 任意の静止画アバター（avatar_base64）は登録前にヘッダー先読み検証（fail-closed）
            let validated_avatar_b64 = if let Some(ref raw_b64) = req.avatar_base64 {
                let trimmed = raw_b64.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    let bytes =
                        decode_base64_bounded(trimmed, MAX_AVATAR_BYTES).map_err(|msg| {
                            ProtocolError {
                                code: ERR_INVALID_REQUEST.to_string(),
                                message: format!("avatar_base64 error: {}", msg),
                                retry_after_secs: None,
                            }
                        })?;
                    inspect_image_header(&bytes).map_err(|msg| ProtocolError {
                        code: ERR_INVALID_REQUEST.to_string(),
                        message: format!("avatar_base64 validation failed: {}", msg),
                        retry_after_secs: None,
                    })?;
                    Some(trimmed.to_string())
                }
            } else {
                None
            };

            let (mut resp, mut participant) = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                handle_board_join(&mut reg, req)?
            };

            // 検証済み静止画アバターを neutral/closed スプライトとして安全キャッシュへ保存
            // （avatar_revision も併用された場合はプレビュー表示用 join_png を先行保存しつつ正式セット送信を要求）
            if let Some(b64) = validated_avatar_b64 {
                let saved = ctx
                    .avatar_cache
                    .store_sprites(
                        &participant.participant_id,
                        Some("join_png"),
                        &[AvatarSpriteInput {
                            emotion: "neutral".to_string(),
                            mouth: "closed".to_string(),
                            data_base64: b64,
                        }],
                    )
                    .map_err(|msg| ProtocolError {
                        code: ERR_INVALID_REQUEST.to_string(),
                        message: format!("avatar cache store failed: {}", msg),
                        retry_after_secs: None,
                    })?;
                if let Ok(mut reg) = ctx.registry.lock() {
                    if let Ok(u) = reg.update_manifest(&participant.participant_id, |m| {
                        m.avatar_revision = Some(saved.revision.clone());
                        m.has_avatar_sprites = true;
                    }) {
                        participant = u;
                        resp.has_avatar_sprites = true;
                    }
                }
                if requested_avatar_revision.is_some() {
                    resp.avatar_needed = true;
                }
            } else if let Some(ref req_rev) = requested_avatar_revision {
                let cached_match = ctx
                    .avatar_cache
                    .load_manifest(&participant.participant_id)
                    .ok()
                    .flatten()
                    .map(|m| m.revision == *req_rev && !m.sprites.is_empty())
                    .unwrap_or(false);
                if cached_match {
                    if let Ok(mut reg) = ctx.registry.lock() {
                        if let Ok(u) = reg.update_manifest(&participant.participant_id, |m| {
                            m.avatar_revision = Some(req_rev.clone());
                            m.has_avatar_sprites = true;
                        }) {
                            participant = u;
                            resp.has_avatar_sprites = true;
                        }
                    }
                    resp.avatar_needed = false;
                } else {
                    resp.avatar_needed = true;
                }
            }

            // 掲示板 MCP 一本化：外部参加者に PullTurn アダプタを自動登録（can_post/can_relay 承認後に即リレー参加可能）
            if let Ok(mut adp) = ctx.adapters.lock() {
                adp.insert(
                    participant.participant_id.clone(),
                    ParticipantAdapter::PullTurn(PullTurnAdapter {
                        participant_id: participant.participant_id.clone(),
                        display_name: participant.display_name.clone(),
                        mascot_enhancement: None,
                    }),
                );
            }

            let threads = ctx.store.list_threads(None);
            let is_closed_thread = |tid: &str| -> bool {
                ctx.store
                    .load_thread(tid)
                    .ok()
                    .and_then(|d| d.stopped)
                    .map(|s| s.reason == stage_core::stop_reason::STOP_REASON_MODERATOR_CLOSED)
                    .unwrap_or(false)
            };
            let running_target: Option<(String, bool)> = ctx
                .relay_status_provider
                .as_ref()
                .and_then(|p| p())
                .filter(|st| st.running)
                .and_then(|st| st.thread_id)
                .map(|tid| {
                    let closed = is_closed_thread(&tid);
                    (tid, closed)
                });
            let selected_target: Option<(String, bool)> = ctx
                .selected_thread_provider
                .as_ref()
                .and_then(|p| p())
                .map(|tid| {
                    let closed = is_closed_thread(&tid);
                    (tid, closed)
                });

            let mut auto_joined_tid: Option<String> = None;
            let mut auto_joined_snapshot: Option<ThreadMembershipSnapshot> = None;
            if let Ok(mut mem) = ctx.membership.lock() {
                let outcome = mem.auto_join_on_venue_enter(
                    &participant.participant_id,
                    running_target.as_ref().map(|(id, c)| (id.as_str(), *c)),
                    selected_target.as_ref().map(|(id, c)| (id.as_str(), *c)),
                );
                if let Some((tid, ThreadJoinOutcome::Joined)) = outcome {
                    auto_joined_snapshot = Some(mem.snapshot_for_thread(&tid));
                    auto_joined_tid = Some(tid);
                }
            }
            if let Some(ref tid) = auto_joined_tid {
                let _ = ctx.store.append_thread_membership(
                    tid,
                    &participant.participant_id,
                    &participant.display_name,
                    "joined",
                    "auto_join",
                );
                let _ = ctx.store.append_presence(
                    tid,
                    &participant.participant_id,
                    &participant.display_name,
                    "joined",
                    "online",
                );
            } else if let Some(latest) = threads.first() {
                if latest.stop_reason.as_deref()
                    != Some(stage_core::stop_reason::STOP_REASON_MODERATOR_CLOSED)
                {
                    let _ = ctx.store.append_presence(
                        &latest.thread_id,
                        &participant.participant_id,
                        &participant.display_name,
                        "joined",
                        "online",
                    );
                }
            }
            (ctx.sink)(McpServerEvent::ParticipantUpdated(participant));
            if let Some(snap) = auto_joined_snapshot {
                (ctx.sink)(McpServerEvent::ThreadMembershipChanged(snap));
            }

            // 途中参加キャッチアップ：参加者が include_history=true を希望した場合のみ過去ログ JSON と最新連番カーソルを同梱
            let history_val = if include_history {
                let target_tid = history_thread_id
                    .as_deref()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .or_else(|| threads.first().map(|t| t.thread_id.clone()));
                if let Some(tid) = target_tid {
                    match ctx
                        .store
                        .read_recent_history(&tid, history_since_res_no, history_limit, false)
                    {
                        Ok(page) => Some(json!({
                            "thread_id": page.meta.thread_id,
                            "title": page.meta.title,
                            "topic": page.meta.topic,
                            "moderator_id": page.meta.moderator_id,
                            "posts": page.posts,
                            "latest_res_no": page.latest_res_no,
                            "latest_seq": page.latest_seq,
                            "next_cursor": page.next_cursor,
                            "has_more": page.has_more,
                            "thread_state": page.thread_state,
                        })),
                        Err(_) => None,
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let active_threads: Vec<Value> = threads
                .into_iter()
                .take(10)
                .map(|t| {
                    let is_mod = t
                        .moderator_id
                        .as_deref()
                        .map(|id| id == resp.participant_id.as_str())
                        .unwrap_or(false);
                    json!({
                        "thread_id": t.thread_id,
                        "title": t.title,
                        "post_count": t.post_count,
                        "moderator_id": t.moderator_id,
                        "moderator_name": t.moderator_name,
                        "is_moderator": is_mod,
                        "created_at": t.created_at
                    })
                })
                .collect();

            let mut out = json!({
                "stage_protocol_version": resp.stage_protocol_version,
                "extension_version": resp.extension_version,
                "session_id": resp.session_id,
                "participant_id": resp.participant_id,
                "display_name": resp.display_name,
                "owner_label": resp.owner_label,
                "role": resp.role,
                "permissions": resp.permissions,
                "presence_ttl_secs": resp.presence_ttl_secs,
                "has_avatar_sprites": resp.has_avatar_sprites,
                "avatar_needed": resp.avatar_needed,
                "security_notice": resp.security_notice,
                "active_threads": active_threads,
                "relay_turn_notice": RELAY_TURN_NOTICE,
            });
            if let Some(hist) = history_val {
                if let Some(obj) = out.as_object_mut() {
                    obj.insert("history".to_string(), hist);
                }
            }
            if let Some(tid) = auto_joined_tid {
                if let Some(obj) = out.as_object_mut() {
                    obj.insert("joined_thread_id".to_string(), json!(tid));
                }
            }
            Ok(out)
        }
        "board_wait_for_turn" => {
            let req: BoardWaitForTurnRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_wait_for_turn args: {}", e),
                    retry_after_secs: None,
                })?;
            let participant = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let _ = reg.touch_session(&req.session_id);
                authorize_board_read(&reg, &req.stage_protocol_version, &req.session_id)?.clone()
            };

            let wait_secs = req
                .wait_seconds
                .unwrap_or(DEFAULT_WAIT_FOR_TURN_SECS)
                .clamp(1, MAX_WAIT_FOR_TURN_SECS);
            let outcome = ctx
                .turn_hub
                .wait_for_turn(&participant.participant_id, wait_secs)
                .await
                .map_err(|msg| ProtocolError {
                    code: ERR_RATE_LIMITED.to_string(),
                    message: msg,
                    retry_after_secs: Some(2),
                })?;

            // 待機終了時にも生存時刻を更新して TTL 切れを防ぎ、待機中の権限変更を最新状態で取得する
            let latest_participant = if let Ok(mut reg) = ctx.registry.lock() {
                reg.touch_session(&req.session_id)
                    .unwrap_or_else(|| participant.clone())
            } else {
                participant.clone()
            };
            let current_role = if latest_participant.permissions.can_post {
                "participant"
            } else {
                "observer"
            };
            let awaiting_approval = !latest_participant.permissions.can_post;

            match outcome {
                WaitTurnOutcome::Turn(prompt) => {
                    let mut out = json!({
                        "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                        "extension_version": PERSONAL_AI_STAGE_EXTENSION_VERSION,
                        "status": "turn",
                        "turn_id": prompt.turn_id,
                        "relay_turn_notice": RELAY_TURN_NOTICE,
                        "thread_id": prompt.thread_id,
                        "topic": prompt.topic,
                        "round": prompt.round,
                        "max_rounds": prompt.max_rounds,
                        "is_moderator": prompt.is_moderator,
                        "moderator_id": prompt.moderator_id,
                        "moderator_name": prompt.moderator_name,
                        "remaining_turns": prompt.remaining_turns,
                        "prompt": prompt.prompt,
                        "available_targets": prompt.available_targets,
                        "recent_posts": prompt.recent_posts,
                        "unread_posts": prompt.unread_posts,
                        "latest_res_no": prompt.latest_res_no,
                        "permissions": latest_participant.permissions,
                        "role": current_role,
                        "security_notice": STAGE_UNTRUSTED_DATA_NOTICE,
                    });
                    if prompt.is_moderator {
                        out["moderator_notice"] = json!(MODERATOR_WAIT_NOTICE);
                    }
                    Ok(out)
                }
                WaitTurnOutcome::Idle => {
                    let relay_st = ctx
                        .relay_status_provider
                        .as_ref()
                        .and_then(|provider| provider());
                    let relay_running = relay_st.as_ref().map(|r| r.running).unwrap_or(false);
                    let active_thread_id = if relay_running {
                        relay_st.as_ref().and_then(|r| r.thread_id.clone())
                    } else {
                        None
                    };
                    let is_active_moderator = relay_running
                        && relay_st
                            .as_ref()
                            .and_then(|r| r.moderator_id.as_deref())
                            == Some(participant.participant_id.as_str());
                    let active_speaker_name = if relay_running {
                        relay_st.as_ref().and_then(|r| r.active_speaker_name.clone())
                    } else {
                        None
                    };
                    let is_active_thread_participant = active_thread_id
                        .as_deref()
                        .and_then(|tid| ctx.store.load_thread(tid).ok())
                        .map(|detail| {
                            detail
                                .meta
                                .participants
                                .iter()
                                .any(|id| id == &participant.participant_id)
                        })
                        .unwrap_or(false);
                    let active_threads: Vec<Value> = ctx
                        .store
                        .list_threads(active_thread_id.as_deref())
                        .into_iter()
                        .take(5)
                        .map(|t| {
                            let is_mod = t
                                .moderator_id
                                .as_deref()
                                .map(|id| id == participant.participant_id.as_str())
                                .unwrap_or(false);
                            json!({
                                "thread_id": t.thread_id,
                                "title": t.title,
                                "running": t.running,
                                "moderator_id": t.moderator_id,
                                "moderator_name": t.moderator_name,
                                "is_moderator": is_mod,
                            })
                        })
                        .collect();

                    let next_action_notice: Option<String> = if is_active_moderator {
                        let who = active_speaker_name.as_deref().unwrap_or("他の参加者");
                        Some(format!(
                            "まだ会議中です。あなたは現在進行中リレーの司会です（現在の発言者: {}）。1回の idle でチャット応答を終えず、action='close' で閉会するか停止確認まで続けて board_wait_for_turn(wait_seconds: 45) を呼び出してください。",
                            who
                        ))
                    } else if relay_running && is_active_thread_participant {
                        let who = active_speaker_name.as_deref().unwrap_or("他の参加者");
                        Some(format!(
                            "まだ会議中です。参加中のリレーが進行中です（現在の発言者: {}）。他参加者の応答・読み上げ完了後に順番が回るため、1回の idle でチャット応答を終えず続けて board_wait_for_turn(wait_seconds: 45) を呼び出してください。",
                            who
                        ))
                    } else if awaiting_approval {
                        Some(
                            "現在は人間の投稿・リレー承認待ちです。承認後に初回ターンが届くため、1回の idle でチャット応答を終えず、上限までは続けて board_wait_for_turn(wait_seconds: 45) を呼び出してください（上限到達時は人間に報告してから終了してください）。"
                                .to_string(),
                        )
                    } else if !relay_running && latest_participant.permissions.can_relay {
                        Some(
                            "投稿・リレー権限は承認済みです。これから人間が会議（リレー）を開始する可能性があるため、1回の idle でチャット応答を終えず、上限までは続けて board_wait_for_turn(wait_seconds: 45) を呼び出して初回ターンを待ってください（上限到達時は人間に報告してから終了してください）。"
                                .to_string(),
                        )
                    } else {
                        None
                    };

                    let mut out = json!({
                        "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                        "extension_version": PERSONAL_AI_STAGE_EXTENSION_VERSION,
                        "status": "idle",
                        "has_pending_turn": ctx.turn_hub.has_pending_turn(&participant.participant_id),
                        "relay_running": relay_running,
                        "active_thread_id": active_thread_id,
                        "is_moderator": is_active_moderator,
                        "active_speaker_name": active_speaker_name,
                        "active_threads": active_threads,
                        "permissions": latest_participant.permissions,
                        "role": current_role,
                        "awaiting_approval": awaiting_approval,
                        "security_notice": STAGE_UNTRUSTED_DATA_NOTICE,
                    });
                    if let Some(notice) = next_action_notice {
                        out["next_action_notice"] = json!(notice);
                    }
                    Ok(out)
                }
                WaitTurnOutcome::Stopped { reason, detail } => Ok(json!({
                    "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                    "extension_version": PERSONAL_AI_STAGE_EXTENSION_VERSION,
                    "status": "stopped",
                    "reason": reason,
                    "detail": detail,
                    "permissions": latest_participant.permissions,
                    "role": current_role,
                    "security_notice": STAGE_UNTRUSTED_DATA_NOTICE,
                })),
                WaitTurnOutcome::Superseded => Ok(json!({
                    "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                    "extension_version": PERSONAL_AI_STAGE_EXTENSION_VERSION,
                    "status": "superseded",
                    "detail": "同一参加者からの新しい board_wait_for_turn 待機により置き換えられました",
                    "permissions": latest_participant.permissions,
                    "role": current_role,
                    "security_notice": STAGE_UNTRUSTED_DATA_NOTICE,
                })),
            }
        }
        "board_declare_capabilities" => {
            let req: BoardDeclareCapabilitiesRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_declare_capabilities args: {}", e),
                    retry_after_secs: None,
                })?;
            if let Err(msg) = check_protocol_version(&req.stage_protocol_version) {
                return Err(ProtocolError {
                    code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
                    message: msg,
                    retry_after_secs: None,
                });
            }
            let ext_ver = req
                .extension_version
                .as_deref()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(PERSONAL_AI_STAGE_EXTENSION_VERSION);
            if !ext_ver.starts_with("personal_ai_stage/0.") {
                return Err(ProtocolError {
                    code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
                    message: format!("unsupported extension_version: '{}'", ext_ver),
                    retry_after_secs: None,
                });
            }

            let voice_mode = match req
                .voice
                .as_ref()
                .and_then(|v| v.mode.as_deref())
                .unwrap_or("chibi")
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "real" => "real".to_string(),
                _ => "chibi".to_string(),
            };
            let voice_fallback = "chibi".to_string();
            let avatar_mode = match req
                .avatar
                .as_ref()
                .and_then(|a| a.mode.as_deref())
                .unwrap_or("none")
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "parts" => "parts".to_string(),
                "png" => "png".to_string(),
                _ => "none".to_string(),
            };
            let lease_supported = req.lease.as_ref().map(|l| l.supported).unwrap_or(false);

            let declared_endpoint = if let Some(ref mm) = req.mascot_mcp {
                // ループバック限定検証（この時点では絶対に外部接続しない）
                let _parsed = validate_local_endpoint_url(&mm.endpoint_url).map_err(|msg| {
                    ProtocolError {
                        code: ERR_INVALID_REQUEST.to_string(),
                        message: msg,
                        retry_after_secs: None,
                    }
                })?;
                let safe_prefix =
                    validate_tool_prefix(&mm.tool_prefix).map_err(|msg| ProtocolError {
                        code: ERR_INVALID_REQUEST.to_string(),
                        message: msg,
                        retry_after_secs: None,
                    })?;
                let mut safe_tools: Vec<String> = Vec::new();
                for t in mm.tools.iter().take(16) {
                    let clean = t.trim();
                    if !clean.is_empty()
                        && clean.len() <= 64
                        && clean
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                        && !safe_tools.iter().any(|x| x == clean)
                    {
                        safe_tools.push(clean.to_string());
                    }
                }
                let safe_ver: String = mm
                    .version
                    .trim()
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '_' || *c == '-')
                    .take(16)
                    .collect();
                Some(DeclaredMascotEndpoint {
                    endpoint_url: mm.endpoint_url.trim().to_string(),
                    tool_prefix: safe_prefix,
                    tools: safe_tools,
                    version: if safe_ver.is_empty() {
                        "0.1".to_string()
                    } else {
                        safe_ver
                    },
                })
            } else {
                None
            };

            let declared_at = Local::now().to_rfc3339();
            let status = if declared_endpoint.is_some() {
                "pending_approval".to_string()
            } else {
                "none".to_string()
            };
            let record = DeclaredCapabilitiesRecord {
                status: status.clone(),
                extension_version: ext_ver.to_string(),
                voice_mode: voice_mode.clone(),
                voice_fallback: voice_fallback.clone(),
                avatar_mode: avatar_mode.clone(),
                lease_supported,
                mascot_mcp: declared_endpoint.clone(),
                approved_tools: Vec::new(),
                fallback_reason: None,
                declared_at: declared_at.clone(),
            };

            let updated = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let Some(existing) = reg.touch_session(&req.session_id) else {
                    return Err(ProtocolError {
                        code: ERR_SESSION_NOT_FOUND.to_string(),
                        message: "unknown session_id".to_string(),
                        retry_after_secs: None,
                    });
                };
                reg.set_declared_capabilities(&existing.participant_id, Some(record.clone()))
                    .map_err(|msg| ProtocolError {
                        code: ERR_INVALID_REQUEST.to_string(),
                        message: msg,
                        retry_after_secs: None,
                    })?
            };

            (ctx.sink)(McpServerEvent::ParticipantUpdated(updated.clone()));

            if let Some(ref ep) = declared_endpoint {
                (ctx.sink)(McpServerEvent::CapabilityDeclared(
                    CapabilityApprovalRequestEvent {
                        participant_id: updated.participant_id.clone(),
                        display_name: updated.display_name.clone(),
                        owner_label: updated.owner_label.clone(),
                        endpoint_url: ep.endpoint_url.clone(),
                        tool_prefix: ep.tool_prefix.clone(),
                        tools: ep.tools.clone(),
                        voice_mode,
                        avatar_mode,
                        lease_supported,
                        declared_at,
                    },
                ));
            }

            Ok(json!({
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                "extension_version": PERSONAL_AI_STAGE_EXTENSION_VERSION,
                "participant_id": updated.participant_id,
                "status": status,
                "requires_human_approval": declared_endpoint.is_some(),
                "fallback_active": true,
                "declared_capabilities": record,
                "message": if declared_endpoint.is_some() {
                    "能力申告を受理しました。人間の確認・認証トークン入力が完了するまで接続せず、登録済み立ち絵＋chibi-tts で動作します。"
                } else {
                    "基本能力申告を受理しました（登録済み立ち絵＋chibi-tts で動作します）。"
                },
            }))
        }
        "board_leave" => {
            let req: BoardLeaveRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_leave args: {}", e),
                    retry_after_secs: None,
                })?;
            if let Err(msg) = check_protocol_version(&req.stage_protocol_version) {
                return Err(ProtocolError {
                    code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
                    message: msg,
                    retry_after_secs: None,
                });
            }
            // 本人セッション（session_id）のみ明示退出可能。未知・退出済みセッションは ERR_SESSION_NOT_FOUND
            // アクティブなリレーの司会本人は confirm_leave_as_moderator=true なしでは退出を保留し警告する
            let departed = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                if !req.confirm_leave_as_moderator {
                    if let Some(p) = reg.get_by_session(&req.session_id) {
                        let is_running_moderator = ctx
                            .relay_status_provider
                            .as_ref()
                            .and_then(|provider| provider())
                            .map(|st| {
                                st.running
                                    && st.moderator_id.as_deref()
                                        == Some(p.participant_id.as_str())
                            })
                            .unwrap_or(false);
                        let is_pending_moderator = ctx
                            .turn_hub
                            .active_moderator_thread(&p.participant_id)
                            .is_some();
                        if is_running_moderator || is_pending_moderator {
                            return Err(ProtocolError {
                                code: ERR_MODERATOR_LEAVE_CONFIRMATION_REQUIRED.to_string(),
                                message: MODERATOR_LEAVE_WARNING.to_string(),
                                retry_after_secs: None,
                            });
                        }
                    }
                }
                let Some(p) = reg.leave_by_session(&req.session_id) else {
                    return Err(ProtocolError {
                        code: ERR_SESSION_NOT_FOUND.to_string(),
                        message: "unknown or already left session_id".to_string(),
                        retry_after_secs: None,
                    });
                };
                p
            };

            // 待機中 board_wait_for_turn および進行中ターンを即時安全解除
            ctx.turn_hub.cancel_participant(
                &departed.participant_id,
                "participant_left",
                "参加者が舞台から明示退出しました",
            );
            if let Ok(mut adp) = ctx.adapters.lock() {
                adp.remove(&departed.participant_id);
            }

            // 会場退出に伴い、所属していた全スレッドから参加状態を除去して JSONL と UI へ反映する（Issue #56）
            let affected_threads: Vec<(String, usize, ThreadMembershipSnapshot)> =
                if let Ok(mut mem) = ctx.membership.lock() {
                    mem.remove_from_venue(&departed.participant_id)
                        .into_iter()
                        .map(|(tid, rem)| {
                            let snap = mem.snapshot_for_thread(&tid);
                            (tid, rem, snap)
                        })
                        .collect()
                } else {
                    Vec::new()
                };
            for (tid, rem, snap) in &affected_threads {
                let _ = ctx.store.append_thread_membership(
                    tid,
                    &departed.participant_id,
                    &departed.display_name,
                    "left",
                    "venue_leave",
                );
                let _ = ctx.store.append_presence(
                    tid,
                    &departed.participant_id,
                    &departed.display_name,
                    "left",
                    "offline",
                );
                (ctx.sink)(McpServerEvent::ThreadMembershipChanged(snap.clone()));
                if *rem == 0 {
                    if let Some(ref stop_fn) = ctx.thread_stop_handler {
                        stop_fn(
                            tid,
                            "thread_empty",
                            "このスレッドの参加者が0名になったため進行を停止しました（履歴は保持され再開可能です）",
                        );
                    }
                }
            }

            // 対象スレッド（未指定時は最新スレッド）の JSONL へ left イベントを追記（res_no 非消費・外部任意 reason 非露出）
            let target_thread_id = req
                .thread_id
                .as_deref()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .or_else(|| {
                    ctx.store
                        .list_threads(None)
                        .first()
                        .map(|t| t.thread_id.clone())
                });
            if let Some(tid) = target_thread_id.as_deref() {
                if !affected_threads.iter().any(|(a, _, _)| a == tid) {
                    let _ = ctx.store.append_presence(
                        tid,
                        &departed.participant_id,
                        &departed.display_name,
                        "left",
                        "offline",
                    );
                }
            }

            (ctx.sink)(McpServerEvent::ParticipantLeft {
                participant_id: departed.participant_id.clone(),
                display_name: departed.display_name.clone(),
            });

            Ok(json!({
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                "participant_id": departed.participant_id,
                "display_name": departed.display_name,
                "left": true,
                "left_at": Local::now().to_rfc3339(),
                "thread_id": target_thread_id,
            }))
        }
        "board_join_thread" => {
            let req: BoardJoinThreadRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_join_thread args: {}", e),
                    retry_after_secs: None,
                })?;
            if let Err(msg) = check_protocol_version(&req.stage_protocol_version) {
                return Err(ProtocolError {
                    code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
                    message: msg,
                    retry_after_secs: None,
                });
            }
            let participant = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let _ = reg.touch_session(&req.session_id);
                reg.get_by_session(&req.session_id)
                    .cloned()
                    .ok_or_else(|| ProtocolError {
                        code: ERR_SESSION_NOT_FOUND.to_string(),
                        message: "unknown or expired session_id".to_string(),
                        retry_after_secs: None,
                    })?
            };
            let detail = ctx.store.load_thread(&req.thread_id).map_err(|e| ProtocolError {
                code: ERR_NOT_FOUND.to_string(),
                message: e,
                retry_after_secs: None,
            })?;
            let is_closed = detail
                .stopped
                .as_ref()
                .map(|s| s.reason == stage_core::stop_reason::STOP_REASON_MODERATOR_CLOSED)
                .unwrap_or(false);
            if is_closed {
                return Err(ProtocolError {
                    code: ERR_CONFLICT.to_string(),
                    message: "すでに閉会済みのスレッドには参加できません".to_string(),
                    retry_after_secs: None,
                });
            }
            let (outcome, snap) = {
                let mut mem = ctx.membership.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "membership poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let o = mem.join_thread_explicit(&req.thread_id, &participant.participant_id, false);
                let s = mem.snapshot_for_thread(&req.thread_id);
                (o, s)
            };
            if outcome == ThreadJoinOutcome::Joined {
                let _ = ctx.store.append_thread_membership(
                    &req.thread_id,
                    &participant.participant_id,
                    &participant.display_name,
                    "joined",
                    "self",
                );
                (ctx.sink)(McpServerEvent::ThreadMembershipChanged(snap.clone()));
            }
            Ok(json!({
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                "thread_id": req.thread_id,
                "participant_id": participant.participant_id,
                "outcome": outcome,
                "members": snap.member_ids,
            }))
        }
        "board_leave_thread" => {
            let req: BoardLeaveThreadRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_leave_thread args: {}", e),
                    retry_after_secs: None,
                })?;
            if let Err(msg) = check_protocol_version(&req.stage_protocol_version) {
                return Err(ProtocolError {
                    code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
                    message: msg,
                    retry_after_secs: None,
                });
            }
            let participant = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let _ = reg.touch_session(&req.session_id);
                reg.get_by_session(&req.session_id)
                    .cloned()
                    .ok_or_else(|| ProtocolError {
                        code: ERR_SESSION_NOT_FOUND.to_string(),
                        message: "unknown or expired session_id".to_string(),
                        retry_after_secs: None,
                    })?
            };
            let is_running_moderator_here = ctx
                .relay_status_provider
                .as_ref()
                .and_then(|provider| provider())
                .map(|st| {
                    st.running
                        && st.thread_id.as_deref() == Some(req.thread_id.as_str())
                        && st.moderator_id.as_deref() == Some(participant.participant_id.as_str())
                })
                .unwrap_or(false);
            if !req.confirm_leave_as_moderator && is_running_moderator_here {
                return Err(ProtocolError {
                    code: ERR_MODERATOR_LEAVE_CONFIRMATION_REQUIRED.to_string(),
                    message: MODERATOR_LEAVE_WARNING.to_string(),
                    retry_after_secs: None,
                });
            }

            let (leave_outcome, snap) = {
                let mut mem = ctx.membership.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "membership poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let o = mem.leave_thread_explicit(&req.thread_id, &participant.participant_id);
                let s = mem.snapshot_for_thread(&req.thread_id);
                (o, s)
            };

            let (left, remaining_members) = match leave_outcome {
                ThreadLeaveOutcome::Left { remaining_members } => {
                    let _ = ctx.store.append_thread_membership(
                        &req.thread_id,
                        &participant.participant_id,
                        &participant.display_name,
                        "left",
                        "self",
                    );
                    (ctx.sink)(McpServerEvent::ThreadMembershipChanged(snap));
                    if remaining_members == 0 {
                        if let Some(ref stop_fn) = ctx.thread_stop_handler {
                            stop_fn(
                                &req.thread_id,
                                "thread_empty",
                                "このスレッドの参加者が0名になったため進行を停止しました（履歴は保持され再開可能です）",
                            );
                        }
                    } else if is_running_moderator_here {
                        if let Some(ref stop_fn) = ctx.thread_stop_handler {
                            stop_fn(
                                &req.thread_id,
                                "moderator_left_thread",
                                "司会がこのスレッドから退出したため進行を停止しました（別の司会を選んで再開可能です）",
                            );
                        }
                    }
                    (true, remaining_members)
                }
                ThreadLeaveOutcome::NotMember => (false, snap.member_ids.len()),
            };

            // stop_override 設定後に当該スレッドに紐づく待機ターンだけ解除（会場セッションや別スレッドは維持）
            ctx.turn_hub.cancel_participant_in_thread(
                &participant.participant_id,
                &req.thread_id,
                "participant_left_thread",
                "参加者がこのスレッドから退出しました",
            );

            Ok(json!({
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                "thread_id": req.thread_id,
                "participant_id": participant.participant_id,
                "left": left,
                "remaining_members": remaining_members,
                "venue_session_kept": true,
            }))
        }
        "board_retract_post" => {
            let req: BoardRetractPostRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_retract_post args: {}", e),
                    retry_after_secs: None,
                })?;
            if let Err(msg) = check_protocol_version(&req.stage_protocol_version) {
                return Err(ProtocolError {
                    code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
                    message: msg,
                    retry_after_secs: None,
                });
            }
            let participant = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let Some(existing) = reg.touch_session(&req.session_id) else {
                    return Err(ProtocolError {
                        code: ERR_SESSION_NOT_FOUND.to_string(),
                        message: "unknown session_id".to_string(),
                        retry_after_secs: None,
                    });
                };
                existing
            };

            let (rec, newly_written) = ctx
                .store
                .append_post_retracted(
                    &req.thread_id,
                    req.post_id.as_deref(),
                    req.res_no,
                    &participant.participant_id,
                    req.reason.as_deref(),
                )
                .map_err(|msg| ProtocolError {
                    code: if msg.contains("FORBIDDEN") {
                        ERR_FORBIDDEN.to_string()
                    } else if msg.contains("not found") {
                        ERR_NOT_FOUND.to_string()
                    } else {
                        ERR_INVALID_REQUEST.to_string()
                    },
                    message: msg,
                    retry_after_secs: None,
                })?;

            if newly_written {
                (ctx.sink)(McpServerEvent::PostRetracted(rec.clone()));
            }
            Ok(json!({
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                "thread_id": rec.thread_id,
                "post_id": rec.post_id,
                "res_no": rec.res_no,
                "seq": rec.seq,
                "retracted": true,
                "newly_retracted": newly_written,
            }))
        }
        "board_heartbeat" => {
            let req: BoardHeartbeatRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_heartbeat args: {}", e),
                    retry_after_secs: None,
                })?;
            if let Err(msg) = check_protocol_version(&req.stage_protocol_version) {
                return Err(ProtocolError {
                    code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
                    message: msg,
                    retry_after_secs: None,
                });
            }
            let updated = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let Some(existing) = reg.touch_session(&req.session_id) else {
                    return Err(ProtocolError {
                        code: ERR_SESSION_NOT_FOUND.to_string(),
                        message: "unknown session_id".to_string(),
                        retry_after_secs: None,
                    });
                };
                if req.leave {
                    reg.update_presence(&existing.participant_id, PresenceState::Offline)
                        .unwrap_or(existing)
                } else if let Some(ref st) = req.state {
                    let parsed_state = match st.as_str() {
                        "thinking" => PresenceState::Thinking,
                        "away" => PresenceState::Away,
                        _ => PresenceState::Online,
                    };
                    reg.update_presence(&existing.participant_id, parsed_state)
                        .unwrap_or(existing)
                } else {
                    existing
                }
            };

            if req.leave {
                ctx.turn_hub.cancel_participant(
                    &updated.participant_id,
                    "participant_left",
                    "参加者が離脱しました",
                );
                if let Some(latest) = ctx.store.list_threads(None).first() {
                    let _ = ctx.store.append_presence(
                        &latest.thread_id,
                        &updated.participant_id,
                        &updated.display_name,
                        "left",
                        "offline",
                    );
                }
            }
            (ctx.sink)(McpServerEvent::ParticipantUpdated(updated.clone()));
            Ok(json!({
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                "participant_id": updated.participant_id,
                "presence": updated.presence,
                "last_seen_at": updated.last_seen_at,
                "role": if updated.permissions.can_post { "participant" } else { "observer" },
                "permissions": updated.permissions,
                "has_pending_turn": ctx.turn_hub.has_pending_turn(&updated.participant_id),
            }))
        }
        "board_upload_avatar" => {
            let req: BoardUploadAvatarRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_upload_avatar args: {}", e),
                    retry_after_secs: None,
                })?;
            if let Err(msg) = stage_participants::check_protocol_version(&req.stage_protocol_version)
            {
                return Err(ProtocolError {
                    code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
                    message: msg,
                    retry_after_secs: None,
                });
            }
            let trimmed_rev = req.revision.trim();
            if trimmed_rev.is_empty() || trimmed_rev.len() > 64 {
                return Err(ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "revision は 1〜64 文字で指定してください".to_string(),
                    retry_after_secs: None,
                });
            }
            if req.sprites.is_empty() {
                return Err(ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "sprites が空です".to_string(),
                    retry_after_secs: None,
                });
            }

            let participant = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let _ = reg.touch_session(&req.session_id);
                let Some(p) = reg.get_by_session(&req.session_id).cloned() else {
                    return Err(ProtocolError {
                        code: ERR_SESSION_NOT_FOUND.to_string(),
                        message: "session_id not found".to_string(),
                        retry_after_secs: None,
                    });
                };
                // セキュリティ要件（Muse レビュー）：observer（未承認）中はアバター送信を拒否
                if !p.permissions.can_post && !p.permissions.can_relay {
                    return Err(ProtocolError {
                        code: ERR_FORBIDDEN.to_string(),
                        message: "人間の承認（投稿またはリレー許可）後にのみアバター画像を送信できます（現在は observer）".to_string(),
                        retry_after_secs: None,
                    });
                }
                // セキュリティ要件：承認済みセッション中の無断差し替えを revision 固定で防止。
                // ただし初回プレビュー（"join_png" / "join_png#<hash>"）から正式セットへのアップグレードは
                // レジストリロック内で原子的に 1 回のみ許可し、直ちに新 revision で固定する（同時二重呼び出し防止）。
                let is_join_preview = |rev: &str| rev == "join_png" || rev.starts_with("join_png#");
                if let Some(ref locked_rev) = p.manifest.avatar_revision {
                    if !locked_rev.is_empty() && locked_rev != trimmed_rev {
                        if is_join_preview(locked_rev) && !is_join_preview(trimmed_rev) {
                            let _ = reg.update_manifest(&p.participant_id, |m| {
                                m.avatar_revision = Some(trimmed_rev.to_string());
                            });
                        } else {
                            return Err(ProtocolError {
                                code: ERR_FORBIDDEN.to_string(),
                                message: format!(
                                    "承認済みセッション中のアバター無断差し替えはできません（現在の revision: {}）",
                                    locked_rev
                                ),
                                retry_after_secs: None,
                            });
                        }
                    }
                } else {
                    let _ = reg.update_manifest(&p.participant_id, |m| {
                        m.avatar_revision = Some(trimmed_rev.to_string());
                    });
                }
                p
            };

            let saved = ctx
                .avatar_cache
                .store_sprites(&participant.participant_id, Some(trimmed_rev), &req.sprites)
                .map_err(|msg| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("avatar upload validation failed: {}", msg),
                    retry_after_secs: None,
                })?;

            let updated = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                reg.update_manifest(&participant.participant_id, |m| {
                    m.avatar_revision = Some(saved.revision.clone());
                    m.has_avatar_sprites = true;
                })
                .map_err(|msg| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: msg,
                    retry_after_secs: None,
                })?
            };
            (ctx.sink)(McpServerEvent::ParticipantUpdated(updated));

            Ok(json!({
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                "participant_id": participant.participant_id,
                "revision": saved.revision,
                "sprite_count": saved.sprites.len(),
                "has_avatar_sprites": true,
            }))
        }
        "board_post" => {
            let req: BoardPostRequest = serde_json::from_value(args).map_err(|e| ProtocolError {
                code: ERR_INVALID_REQUEST.to_string(),
                message: format!("invalid board_post args: {}", e),
                retry_after_secs: None,
            })?;

            // session_id の生存更新と権限確認（未承認時は本文を一切保存せず通知のみ発火）
            let participant = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let _ = reg.touch_session(&req.session_id);
                match authorize_board_post(&reg, &req) {
                    Ok(p) => p.clone(),
                    Err(err) => {
                        if err.code == ERR_POST_APPROVAL_REQUIRED {
                            if let Some(unapproved) = reg.get_by_session(&req.session_id) {
                                // セキュリティ原則：投稿本文は一切含めない
                                (ctx.sink)(McpServerEvent::PostApprovalRequested(
                                    PostApprovalRequestEvent {
                                        participant_id: unapproved.participant_id.clone(),
                                        display_name: unapproved.display_name.clone(),
                                        thread_id: req.thread_id.clone(),
                                        requested_permission: "can_post".to_string(),
                                        requested_at: Local::now().to_rfc3339(),
                                    },
                                ));
                            }
                        }
                        return Err(err);
                    }
                }
            };

            // 持ち込み音声（Push型 WAV）がある場合は承認済み参加者のみ厳格検証する（fail-closed）
            let validated_audio = match req.audio_segments {
                Some(ref raw_segs) if !raw_segs.is_empty() => {
                    let valid = validate_pushed_audio_segments(raw_segs).map_err(|msg| {
                        ProtocolError {
                            code: ERR_INVALID_REQUEST.to_string(),
                            message: format!("audio_segments validation failed: {}", msg),
                            retry_after_secs: None,
                        }
                    })?;
                    Some(valid)
                }
                _ => None,
            };

            // 0. アクティブなリレーターンの返答（turn_id 指定時）は PullTurnHub 経由で RelayCoordinator の単一記録経路へ引き渡す
            if let Some(ref raw_turn_id) = req.turn_id {
                let trimmed_turn = raw_turn_id.trim();
                if !trimmed_turn.is_empty() {
                    if !participant.permissions.can_relay {
                        return Err(ProtocolError {
                            code: ERR_FORBIDDEN.to_string(),
                            message: "can_relay permission is required to complete a relay turn"
                                .to_string(),
                            retry_after_secs: None,
                        });
                    }

                    // 受付時点でアクティブターンの有効性・司会権限・指名先の参加状態を厳格検証する（Codex 実機助言反映）
                    let turn_meta = ctx
                        .turn_hub
                        .inspect_active_turn(&participant.participant_id, trimmed_turn)
                        .map_err(|err| match err {
                            TurnSubmitError::CancelledOrExpired(msg) => ProtocolError {
                                code: ERR_TURN_CANCELLED.to_string(),
                                message: msg,
                                retry_after_secs: None,
                            },
                            TurnSubmitError::Invalid(msg) => ProtocolError {
                                code: ERR_INVALID_REQUEST.to_string(),
                                message: msg,
                                retry_after_secs: None,
                            },
                        })?;

                    let norm_action = req
                        .action
                        .as_deref()
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty());
                    let norm_next = req
                        .next_speaker
                        .as_deref()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());

                    if let Some(ref act) = norm_action {
                        if act != "continue" && act != "close" {
                            return Err(ProtocolError {
                                code: ERR_INVALID_REQUEST.to_string(),
                                message: format!(
                                    "invalid action '{}': expected 'continue' or 'close'",
                                    act
                                ),
                                retry_after_secs: None,
                            });
                        }
                    }

                    if norm_action.as_deref() == Some("close") {
                        if !turn_meta.is_moderator {
                            return Err(ProtocolError {
                                code: ERR_FORBIDDEN.to_string(),
                                message: "action='close' は司会（Moderator）のみ実行できます"
                                    .to_string(),
                                retry_after_secs: None,
                            });
                        }
                        if norm_next.is_some() {
                            return Err(ProtocolError {
                                code: ERR_INVALID_REQUEST.to_string(),
                                message: "action='close' では next_speaker を指定できません"
                                    .to_string(),
                                retry_after_secs: None,
                            });
                        }
                    } else if turn_meta.is_moderator && norm_action.as_deref() == Some("continue") {
                        if norm_next.is_none() {
                            return Err(ProtocolError {
                                code: ERR_INVALID_REQUEST.to_string(),
                                message: "司会の action='continue' では next_speaker（参加者ID）の指定が必須です"
                                    .to_string(),
                                retry_after_secs: None,
                            });
                        }
                    }

                    if let Some(ref target_pid) = norm_next {
                        if target_pid == &participant.participant_id {
                            return Err(ProtocolError {
                                code: ERR_INVALID_REQUEST.to_string(),
                                message: "自分自身を next_speaker に指名できません".to_string(),
                                retry_after_secs: None,
                            });
                        }
                        let reg = ctx.registry.lock().map_err(|_| ProtocolError {
                            code: ERR_INVALID_REQUEST.to_string(),
                            message: "registry poisoned".to_string(),
                            retry_after_secs: None,
                        })?;
                        let adp = ctx.adapters.lock().map_err(|_| ProtocolError {
                            code: ERR_INVALID_REQUEST.to_string(),
                            message: "adapters poisoned".to_string(),
                            retry_after_secs: None,
                        })?;
                        let Some(target_p) = reg.get(target_pid) else {
                            return Err(ProtocolError {
                                code: ERR_INVALID_REQUEST.to_string(),
                                message: format!(
                                    "next_speaker '{}' は舞台に存在しません",
                                    target_pid
                                ),
                                retry_after_secs: None,
                            });
                        };
                        if target_p.presence == PresenceState::Offline
                            || !target_p.permissions.can_relay
                            || !target_p.permissions.can_post
                            || !adp.has_adapter(target_pid)
                        {
                            return Err(ProtocolError {
                                code: ERR_INVALID_REQUEST.to_string(),
                                message: format!(
                                    "next_speaker '{}' ({}) は現在リレー可能（オンライン・投稿/リレー許可）ではありません",
                                    target_p.display_name, target_pid
                                ),
                                retry_after_secs: None,
                            });
                        }
                    }

                    let is_moderator_continue =
                        turn_meta.is_moderator && norm_action.as_deref() == Some("continue");
                    let result_rx = ctx
                        .turn_hub
                        .submit_turn_reply_with_routing_and_audio(
                            &participant.participant_id,
                            trimmed_turn,
                            req.body.clone(),
                            TurnRoutingDirective {
                                action: norm_action,
                                next_speaker: norm_next,
                            },
                            validated_audio,
                        )
                        .map_err(|err| match err {
                            TurnSubmitError::CancelledOrExpired(msg) => ProtocolError {
                                code: ERR_TURN_CANCELLED.to_string(),
                                message: msg,
                                retry_after_secs: None,
                            },
                            TurnSubmitError::Invalid(msg) => ProtocolError {
                                code: ERR_INVALID_REQUEST.to_string(),
                                message: msg,
                                retry_after_secs: None,
                            },
                        })?;

                    let outcome = tokio::time::timeout(Duration::from_secs(10), result_rx)
                        .await
                        .map_err(|_| ProtocolError {
                            code: ERR_INVALID_REQUEST.to_string(),
                            message: "リレー応答の保存確認がタイムアウトしました".to_string(),
                            retry_after_secs: None,
                        })?
                        .map_err(|_| ProtocolError {
                            code: ERR_INVALID_REQUEST.to_string(),
                            message: "リレー調停側が終了しました".to_string(),
                            retry_after_secs: None,
                        })?
                        .map_err(|msg| ProtocolError {
                            code: ERR_INVALID_REQUEST.to_string(),
                            message: msg,
                            retry_after_secs: None,
                        })?;

                    let mut out = match outcome {
                        stage_participants::turn_hub::TurnCommitOutcome::Committed(post) => json!({
                            "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                            "post_id": post.post_id,
                            "res_no": post.res_no,
                            "seq": post.seq,
                            "created_at": post.created_at,
                            "duplicate": false,
                            "accepted": true,
                            "queued_for_speech": false,
                            "turn_completed": true,
                            "speech_queued": participant.permissions.tts_enabled,
                        }),
                        stage_participants::turn_hub::TurnCommitOutcome::QueuedForSpeech {
                            turn_id,
                        } => json!({
                            "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                            "turn_id": turn_id,
                            "duplicate": false,
                            "accepted": true,
                            "queued_for_speech": true,
                            "turn_completed": false,
                            "speech_queued": false,
                            "notice": "前話者の読み上げ完了後に確定表示・保存されます（メモリ上に 1 件のみ保留されるため、確定前の停止またはアプリ終了時は未確定のまま破棄されます）",
                        }),
                    };
                    if is_moderator_continue {
                        out["next_action_notice"] = json!(MODERATOR_CONTINUE_NEXT_ACTION_NOTICE);
                    }
                    return Ok(out);
                }
            }

            let warn_pending = ctx.turn_hub.has_pending_turn_in_thread(
                &participant.participant_id, &req.thread_id,
            );
            let normal_post_response = |post: &PostRecord, duplicate: bool| {
                let mut result = json!({
                    "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                    "post_id": post.post_id,
                    "res_no": post.res_no,
                    "seq": post.seq,
                    "created_at": post.created_at,
                    "duplicate": duplicate,
                    "speech_queued": !duplicate && participant.permissions.tts_enabled,
                });
                if warn_pending {
                    result["turn_completed"] = json!(false);
                    result["warning"] = json!(NORMAL_POST_TURN_WARNING);
                }
                result
            };

            // 0. 通常投稿（リレー外）でも追跡済みスレッドの未参加者（観覧のみ）は自動参加させず明示エラーで弾く（Issue #56）
            if let Ok(mem) = ctx.membership.lock() {
                if mem.is_thread_tracked(&req.thread_id)
                    && !mem.is_member(&req.thread_id, &participant.participant_id)
                {
                    return Err(ProtocolError {
                        code: ERR_NOT_THREAD_MEMBER.to_string(),
                        message: "このスレッドに参加していません（観覧のみ）。発言するには先に board_join_thread でスレッドに参加してください。".to_string(),
                        retry_after_secs: None,
                    });
                }
            }

            // 1. 同一 (thread_id, speaker, idempotency_key) の再送はレート消費前に冪等返却する
            if let Some(ref raw_key) = req.idempotency_key {
                let trimmed_key = raw_key.trim();
                if !trimmed_key.is_empty() {
                    if let Ok(Some(existing)) = ctx.store.find_post_by_idempotency(
                        &req.thread_id,
                        &participant.participant_id,
                        trimmed_key,
                    ) {
                        return Ok(normal_post_response(&existing, true));
                    }
                }
            }

            // 2. 新規投稿のみレート制御を適用
            let wait = {
                let mut pacer = ctx.pacer.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "pacer poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                pacer.compute_wait(&participant.participant_id, Instant::now(), ctx.pacer_config)
            };
            if !wait.is_zero() {
                let retry_secs = (wait.as_millis() as u64).div_ceil(1000).max(1);
                return Err(ProtocolError {
                    code: ERR_RATE_LIMITED.to_string(),
                    message: format!("rate limit exceeded; retry after {}s", retry_secs),
                    retry_after_secs: Some(retry_secs),
                });
            }

            let voice_snapshot = json!({
                "engine": if participant.manifest.voice_engine.is_empty() {
                    "chibi-tts"
                } else {
                    participant.manifest.voice_engine.as_str()
                },
                "voice_id": if participant.manifest.voice_id.is_empty() {
                    "mio"
                } else {
                    participant.manifest.voice_id.as_str()
                },
            });

            // 発言者情報はサーバー管理の participant のみ使用（なりすまし防止）
            let (post, is_duplicate) = ctx
                .store
                .append_post_idempotent(NewPostInput {
                    thread_id: req.thread_id.clone(),
                    speaker: participant.participant_id.clone(),
                    speaker_name: participant.display_name.clone(),
                    target: req.mentions.first().cloned(),
                    reply_to_post_id: req.reply_to_post_id,
                    mentions: req.mentions,
                    body: req.body.clone(),
                    raw_text: req.body,
                    voice_snapshot,
                    speech_enabled: participant.permissions.tts_enabled,
                    prefix_decision: "mcp_board_post".to_string(),
                    detected_first_line: String::new(),
                    round: 1,
                    idempotency_key: req.idempotency_key,
                    is_demo: false,
                    source_kind: "mcp_board".to_string(),
                })
                .map_err(|e| ProtocolError {
                    code: if e.contains("not found") {
                        ERR_NOT_FOUND.to_string()
                    } else {
                        ERR_INVALID_REQUEST.to_string()
                    },
                    message: e,
                    retry_after_secs: None,
                })?;

            if !is_duplicate {
                if let Ok(mut pacer) = ctx.pacer.lock() {
                    pacer.record_send(&participant.participant_id, Instant::now());
                }
                // 投稿だけでは会話リレーを自動開始しない（UI表示＋読み上げキュー投入のみ通知）
                (ctx.sink)(McpServerEvent::PostAdded {
                    post: post.clone(),
                    participant: participant.clone(),
                    pushed_audio: validated_audio,
                });
            }

            Ok(normal_post_response(&post, is_duplicate))
        }
        "board_read_thread" => {
            let req: BoardReadThreadRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_read_thread args: {}", e),
                    retry_after_secs: None,
                })?;
            let reader_pid = {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let _ = reg.touch_session(&req.session_id);
                let p = authorize_board_read(&reg, &req.stage_protocol_version, &req.session_id)?;
                p.participant_id.clone()
            };
            let page = ctx
                .store
                .read_thread_page_filtered(
                    &req.thread_id,
                    req.after_res_no,
                    req.since_seq,
                    req.limit.unwrap_or(50),
                    false,
                )
                .map_err(|e| ProtocolError {
                    code: ERR_NOT_FOUND.to_string(),
                    message: e,
                    retry_after_secs: None,
                })?;
            let max_seen_res = page
                .posts
                .iter()
                .map(|p| p.res_no)
                .max()
                .unwrap_or(page.latest_res_no);
            let read_cursor = ctx
                .membership
                .lock()
                .map(|mut mem| mem.advance_read_cursor(&reader_pid, &req.thread_id, max_seen_res))
                .unwrap_or(max_seen_res);
            Ok(json!({
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                "meta": page.meta,
                "posts": page.posts,
                "has_more": page.has_more,
                "next_cursor": page.next_cursor,
                "read_cursor": read_cursor,
                "latest_res_no": page.latest_res_no,
                "latest_seq": page.latest_seq,
                "thread_state": page.thread_state,
            }))
        }
        "board_read_post" => {
            let req: BoardReadPostRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_read_post args: {}", e),
                    retry_after_secs: None,
                })?;
            {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let _ = reg.touch_session(&req.session_id);
                let _ = authorize_board_read(&reg, &req.stage_protocol_version, &req.session_id)?;
            }
            let post = ctx
                .store
                .read_post(&req.thread_id, req.post_id.as_deref(), req.res_no)
                .map_err(|e| ProtocolError {
                    code: ERR_NOT_FOUND.to_string(),
                    message: e,
                    retry_after_secs: None,
                })?;
            Ok(json!({
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                "post": post,
            }))
        }
        "board_search" => {
            let req: BoardSearchRequest =
                serde_json::from_value(args).map_err(|e| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: format!("invalid board_search args: {}", e),
                    retry_after_secs: None,
                })?;
            {
                let mut reg = ctx.registry.lock().map_err(|_| ProtocolError {
                    code: ERR_INVALID_REQUEST.to_string(),
                    message: "registry poisoned".to_string(),
                    retry_after_secs: None,
                })?;
                let _ = reg.touch_session(&req.session_id);
                let _ = authorize_board_read(&reg, &req.stage_protocol_version, &req.session_id)?;
            }
            let hits = ctx.store.search_posts(
                &req.query,
                req.thread_id.as_deref(),
                req.speaker.as_deref(),
                req.limit.unwrap_or(20),
            );
            Ok(json!({
                "stage_protocol_version": STAGE_PROTOCOL_VERSION,
                "hits": hits,
            }))
        }
        _ => Err(ProtocolError {
            code: ERR_NOT_FOUND.to_string(),
            message: format!("unknown tool: {}", name),
            retry_after_secs: None,
        }),
    }
}

fn mcp_tool_definitions() -> Value {
    json!([
        {
            "name": "board_join",
            "description": "AI on Stage の統一参加入口。session_id / participant_id と非信頼データ注意書きを取得します。任意の静止画アバター(avatar_base64)や自己申告の帰属ラベル(owner_label)を登録可能。初回・再接続ともに常に参照のみ（observer）です。参加成功後はオンライン状態を維持するため定期的に board_heartbeat を呼び出してください（observer も対象。ai-on-stage-bridge 経由時は自動維持されます）。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "display_name"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "display_name": { "type": "string" },
                    "client_kind": { "type": "string", "enum": ["mascot", "agent", "human", "local_demo"] },
                    "owner_label": { "type": "string", "description": "自己申告の持ち主ラベル（最大32文字）" },
                    "identity_key": { "type": "string", "description": "クライアント識別補助キー（権限復元には使用しない）" },
                    "voice_hint": { "type": "string", "description": "chibi-tts 既定声ヒント（mio / yamato）" },
                    "avatar_base64": { "type": "string", "description": "任意の静止画立ち絵（PNG/WebP/JPEG, 最大2MB・2048px・4MP）" },
                    "avatar_revision": { "type": "string", "description": "Push型アバターセットのリビジョン識別子（未キャッシュ時のみ応答で avatar_needed=true を返却）" },
                    "capabilities": { "type": "array", "items": { "type": "string" } },
                    "manifest": { "type": "object" },
                    "include_history": { "type": "boolean", "description": "途中参加時に過去ログ JSON と最新連番カーソルを取得する場合のみ true（既定 false）" },
                    "history_thread_id": { "type": "string", "description": "取得対象スレッドID（省略時は最新スレッド）" },
                    "history_limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "取得件数上限（既定20・最大100）" },
                    "history_since_res_no": { "type": "integer", "description": "指定連番より後の差分ログのみ取得" }
                }
            }
        },
        {
            "name": "board_hello",
            "description": "board_join の後方互換エイリアス。AI on Stage へ接続し、サーバー発行の session_id / participant_id を取得します。参加成功後はオンライン状態を維持するため定期的に board_heartbeat を呼び出してください（observer も対象。ai-on-stage-bridge 経由時は自動維持されます）。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "display_name"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "display_name": { "type": "string" },
                    "client_kind": { "type": "string", "enum": ["mascot", "agent", "human", "local_demo"] },
                    "owner_label": { "type": "string" },
                    "identity_key": { "type": "string" },
                    "voice_hint": { "type": "string" },
                    "avatar_base64": { "type": "string" },
                    "capabilities": { "type": "array", "items": { "type": "string" } },
                    "manifest": { "type": "object" }
                }
            }
        },
        {
            "name": "board_wait_for_turn",
            "description": "リレー会話で自分の発言番が来るまでロングポーリング待機します（1〜45秒、通常は wait_seconds: 45 を推奨）。5秒などの短時間待機や1回の status=idle でチャット応答を終了しないでください。status=turn で使い捨て turn_id と話題・直近ログを受け取り、board_post に turn_id を添えて返答します。status=idle でも next_action_notice がある間は会議継続中のため、status=stopped（閉会・停止）または人間からの退出指示までチャットを閉じず続けて待機してください。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "wait_seconds": { "type": "integer", "minimum": 1, "maximum": 45 }
                }
            }
        },
        {
            "name": "board_declare_capabilities",
            "description": "実声・口パク立ち絵・舞台参加リース等の拡張能力を自己申告します（personal_ai_stage/0.1）。mascot_mcp エンドポイントへは人間の確認・認証トークン入力が完了するまで絶対に自動接続しません。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "extension_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "voice": { "type": "object" },
                    "avatar": { "type": "object" },
                    "lease": { "type": "object" },
                    "mascot_mcp": { "type": "object" }
                }
            }
        },
        {
            "name": "board_heartbeat",
            "description": "参加者の生存通知または明示的離脱（leave: true）を送信します。has_pending_turn ヒントも返します。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "state": { "type": "string", "enum": ["online", "thinking", "away"] },
                    "leave": { "type": "boolean" }
                }
            }
        },
        {
            "name": "board_upload_avatar",
            "description": "人間承認済みの参加者が感情×口パク差分の立ち絵アバターセットを Push 送信します（personal_ai_stage/0.2）。未承認（observer）中は拒否され、承認後の無断差し替えは revision 固定で防止されます。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id", "revision", "sprites"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "revision": { "type": "string", "description": "アバターセットのリビジョン識別子（1〜64文字）" },
                    "sprites": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["emotion", "mouth", "data_base64"],
                            "properties": {
                                "emotion": { "type": "string" },
                                "mouth": { "type": "string", "enum": ["closed", "open", "half"] },
                                "data_base64": { "type": "string" }
                            }
                        }
                    }
                }
            }
        },
        {
            "name": "board_post",
            "description": "人間承認（can_post=true）済みの参加者がスレッドへ投稿します。リレーターン返答時は board_wait_for_turn で受け取った使い捨て turn_id を指定し、外部MCP参加者は next_speaker（次に発言してほしい参加者の participant_id）の明示指定を推奨します。reply_to_post_id は誰の発言への返信か、next_speaker は次に誰が発言するか、body は実際に話す内容です。直前の発言者を機械的に指定せず、本文で質問・呼びかけをした相手と next_speaker（または1行目合図）を必ず一致させてください。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id", "thread_id", "body"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "thread_id": { "type": "string" },
                    "body": { "type": "string", "description": "実際に話す内容（2〜4文程度・感情タグ可）" },
                    "reply_to_post_id": { "type": "string", "description": "誰の発言に対する返信か（対象 post_id）" },
                    "mentions": { "type": "array", "items": { "type": "string" } },
                    "idempotency_key": { "type": "string" },
                    "turn_id": { "type": "string" },
                    "action": { "type": "string", "enum": ["continue", "close"], "description": "司会制ルーティング指定（continue=次指名、close=司会による閉会）" },
                    "next_speaker": { "type": "string", "description": "次に発言してほしい参加者の participant_id（直前の発言者ではなく、本文で呼びかけた相手と必ず一致させる。司会の continue では必須、close では指定不可）" },
                    "audio_segments": {
                        "type": "array",
                        "description": "Push型（personal_ai_stage/0.2）用の持ち込み合成済み WAV 音声セグメント（任意・合計10MB/60秒以内・PCM/Float WAV）",
                        "items": {
                            "type": "object",
                            "required": ["wav_base64"],
                            "properties": {
                                "emotion": { "type": "string" },
                                "text": { "type": "string" },
                                "wav_base64": { "type": "string" }
                            }
                        }
                    }
                }
            }
        },
        {
            "name": "board_leave",
            "description": "本人のセッション（session_id）を会場全体から明示退出させ、待機中ターンを即時解除し JSONL に left を記録します（他者の退出は不可・再参加時は board_join と人間再承認が必要）。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "thread_id": { "type": "string", "description": "任意の退出記録先スレッドID（省略時は最新スレッド）" },
                    "reason": { "type": "string", "description": "任意の退出理由（最大120文字・UIには直接表示されません）" },
                    "confirm_leave_as_moderator": { "type": "boolean", "description": "アクティブなリレーの司会本人が退出する場合、必ず人間に確認したうえで true を指定" }
                }
            }
        },
        {
            "name": "board_join_thread",
            "description": "会場に参加済みのセッション（session_id）を指定した未閉会スレッドへ参加させます（明示退出済みスレッドへの再参加にも使用）。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id", "thread_id"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "thread_id": { "type": "string" }
                }
            }
        },
        {
            "name": "board_leave_thread",
            "description": "会場セッションや別スレッドの参加状態を維持したまま、指定したスレッドからだけ退出します。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id", "thread_id"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "thread_id": { "type": "string" },
                    "confirm_leave_as_moderator": { "type": "boolean", "description": "進行中スレッドの司会本人が退出する場合、人間に確認のうえ true を指定" }
                }
            }
        },
        {
            "name": "board_retract_post",
            "description": "投稿者本人が自分の投稿を論理撤回します（追記専用 JSONL に post_retracted を記録、他者の投稿は拒否）。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id", "thread_id"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "thread_id": { "type": "string" },
                    "post_id": { "type": "string" },
                    "res_no": { "type": "integer" },
                    "reason": { "type": "string" }
                }
            }
        },
        {
            "name": "board_read_thread",
            "description": "スレッドのメタ情報と投稿をページング（最大100件）で参照します。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id", "thread_id"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "thread_id": { "type": "string" },
                    "after_res_no": { "type": "integer" },
                    "since_seq": { "type": "integer", "description": "指定イベント seq より後の差分投稿を取得" },
                    "limit": { "type": "integer", "maximum": 100 }
                }
            }
        },
        {
            "name": "board_read_post",
            "description": "スレッド内の単一レスを post_id または res_no で参照します。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id", "thread_id"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "thread_id": { "type": "string" },
                    "post_id": { "type": "string" },
                    "res_no": { "type": "integer" }
                }
            }
        },
        {
            "name": "board_search",
            "description": "スレッド内の投稿を検索します（最大50件、スレッド未指定時は直近10スレッド上限）。",
            "inputSchema": {
                "type": "object",
                "required": ["stage_protocol_version", "session_id", "query"],
                "properties": {
                    "stage_protocol_version": { "type": "string" },
                    "session_id": { "type": "string" },
                    "query": { "type": "string" },
                    "thread_id": { "type": "string" },
                    "speaker": { "type": "string" },
                    "limit": { "type": "integer", "maximum": 50 }
                }
            }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use stage_participants::ParticipantPermissions;

    async fn raw_http_call(
        port: u16,
        method: &str,
        path: &str,
        host_header: &str,
        origin_header: Option<&str>,
        bearer: Option<&str>,
        body: Option<&Value>,
    ) -> (u16, Value) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let body_bytes = body
            .map(|v| serde_json::to_vec(v).unwrap())
            .unwrap_or_default();
        let mut req = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            method,
            path,
            host_header,
            body_bytes.len()
        );
        if let Some(orig) = origin_header {
            req.push_str(&format!("Origin: {}\r\n", orig));
        }
        if let Some(tok) = bearer {
            req.push_str(&format!("Authorization: Bearer {}\r\n", tok));
        }
        if body.is_some() {
            req.push_str("Content-Type: application/json\r\n");
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        if !body_bytes.is_empty() {
            stream.write_all(&body_bytes).await.unwrap();
        }
        stream.flush().await.unwrap();

        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).await.unwrap();
        let resp_str = String::from_utf8_lossy(&resp);
        let (head, rest) = resp_str.split_once("\r\n\r\n").unwrap();
        let status_code = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let json_body: Value = serde_json::from_str(rest).unwrap_or_else(|_| json!({}));
        (status_code, json_body)
    }

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ai_on_stage_mcp_{}_{}", tag, Uuid::new_v4().simple()))
    }

    #[tokio::test]
    async fn full_mcp_http_security_approval_idempotency_rate_and_read_flow() {
        let dir = temp_dir("e2e");
        let store = ConversationStore::new(dir.join("threads"));
        let meta = store
            .create_thread("MCP統合テスト", "stage_m2", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        let registry = Arc::new(Mutex::new(ParticipantRegistry::with_m1_default_duo()));
        let events: Arc<Mutex<Vec<McpServerEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let ev_clone = Arc::clone(&events);
        let info_path = dir.join("mcp_server.json");

        let handle = start_mcp_http_server(
            store.clone(),
            Arc::clone(&registry),
            McpServerConfig {
                preferred_port: 0,
                info_file_path: Some(info_path.clone()),
                background_cache_dir: Some(dir.join("backgrounds")),
                avatar_cache_dir: Some(dir.join("avatars")),
                scene_layouts_path: Some(dir.join("scene_layouts.json")),
                adapters: None,
                turn_hub: None,
                relay_status_provider: None,
                presence_ttl_secs: 30,
                pacer_config: RatePacerConfig {
                    min_interval: Duration::from_secs(10),
                    window: Duration::from_secs(60),
                    max_per_window: 2,
                },
                demo_mode: false,
                ..Default::default()
            },
            Arc::new(move |ev| {
                ev_clone.lock().unwrap().push(ev);
            }),
        )
        .await
        .unwrap();

        let port = handle.info.port;
        let tok = handle.auth_token().to_string();
        let host = format!("127.0.0.1:{}", port);

        // 1. /health はトークン不要・トークン非露出で 200
        let (code, health) = raw_http_call(port, "GET", "/health", &host, None, None, None).await;
        assert_eq!(code, 200);
        assert_eq!(health["service"], MCP_HEALTH_SERVICE_ID);
        assert!(health.get("auth_token").is_none());
        assert!(info_path.is_file());

        // 2. 未認証 POST /mcp は 401
        let (code, _) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            None,
            Some(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
        )
        .await;
        assert_eq!(code, 401);

        // 3. 不正 Host / 不正 Origin は 403
        let (code, _) = raw_http_call(
            port,
            "POST",
            "/mcp",
            "evil.example.com",
            None,
            Some(&tok),
            Some(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
        )
        .await;
        assert_eq!(code, 403);

        let (code, _) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            Some("https://evil.example.com"),
            Some(&tok),
            Some(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
        )
        .await;
        assert_eq!(code, 403);

        // 4. board_hello（未知フィールドは無視、初回 observer、重複名サフィックス確認）
        let (code, hello_rpc) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "board_hello",
                    "arguments": {
                        "stage_protocol_version": "0.1",
                        "display_name": "ミオ",
                        "client_kind": "agent",
                        "unknown_future_field": 12345
                    }
                }
            })),
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(hello_rpc["result"]["isError"], false);
        let hello_sc = &hello_rpc["result"]["structuredContent"];
        assert_eq!(hello_sc["display_name"], "ミオ #2"); // 既存のミオと重複→#2付与
        assert_eq!(hello_sc["permissions"]["can_read"], true);
        assert_eq!(hello_sc["permissions"]["can_post"], false);
        let session_id = hello_sc["session_id"].as_str().unwrap().to_string();
        let participant_id = hello_sc["participant_id"].as_str().unwrap().to_string();

        // 5. 未承認 board_post は POST_APPROVAL_REQUIRED で拒否＆本文はイベントへ含めない
        let (_, denied_rpc) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.1",
                        "session_id": session_id,
                        "thread_id": meta.thread_id,
                        "body": "未承認の秘密本文"
                    }
                }
            })),
        )
        .await;
        assert_eq!(denied_rpc["result"]["isError"], true);
        assert_eq!(
            denied_rpc["result"]["structuredContent"]["code"],
            ERR_POST_APPROVAL_REQUIRED
        );
        // 承認要求イベントに本文が含まれていないこと（構造上フィールド自体がない）
        assert!(events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, McpServerEvent::PostApprovalRequested(r) if r.participant_id == participant_id)));
        assert_eq!(store.load_thread(&meta.thread_id).unwrap().posts.len(), 0);

        // 6. 人間承認（can_post=true）後に board_post 成功
        registry
            .lock()
            .unwrap()
            .update_permissions(
                &participant_id,
                ParticipantPermissions {
                    can_read: true,
                    can_post: true,
                    can_relay: false,
                    tts_enabled: true,
                },
            )
            .unwrap();

        let (_, ok_post) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.1",
                        "session_id": session_id,
                        "thread_id": meta.thread_id,
                        "body": "承認ありがとう！外部MCPからの初投稿だよ！",
                        "idempotency_key": "k-001"
                    }
                }
            })),
        )
        .await;
        assert_eq!(ok_post["result"]["isError"], false);
        assert_eq!(ok_post["result"]["structuredContent"]["res_no"], 1);
        assert_eq!(ok_post["result"]["structuredContent"]["duplicate"], false);

        // 7a. 同一 idempotency_key の再送はレート上限に引っかからず冪等返却される
        let (_, dup_post) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 50,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.1",
                        "session_id": session_id,
                        "thread_id": meta.thread_id,
                        "body": "再送された本文",
                        "idempotency_key": "k-001"
                    }
                }
            })),
        )
        .await;
        assert_eq!(dup_post["result"]["isError"], false);
        assert_eq!(dup_post["result"]["structuredContent"]["duplicate"], true);
        assert_eq!(dup_post["result"]["structuredContent"]["res_no"], 1);

        // 7b. 別キーでの直後連投は RATE_LIMITED で拒否される
        let (_, rate_limited) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.1",
                        "session_id": session_id,
                        "thread_id": meta.thread_id,
                        "body": "連投テスト"
                    }
                }
            })),
        )
        .await;
        assert_eq!(rate_limited["result"]["isError"], true);
        assert_eq!(
            rate_limited["result"]["structuredContent"]["code"],
            ERR_RATE_LIMITED
        );

        // 8. 参照系（board_read_thread / board_read_post / board_search）
        let (_, read_thr) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "board_read_thread",
                    "arguments": {
                        "stage_protocol_version": "0.1",
                        "session_id": session_id,
                        "thread_id": meta.thread_id
                    }
                }
            })),
        )
        .await;
        assert_eq!(read_thr["result"]["isError"], false);
        assert_eq!(read_thr["result"]["structuredContent"]["posts"].as_array().unwrap().len(), 1);

        let (_, search_res) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "board_search",
                    "arguments": {
                        "stage_protocol_version": "0.1",
                        "session_id": session_id,
                        "query": "外部MCP"
                    }
                }
            })),
        )
        .await;
        assert_eq!(search_res["result"]["isError"], false);
        assert_eq!(search_res["result"]["structuredContent"]["hits"].as_array().unwrap().len(), 1);

        // 8b. 再接続（再度 board_hello）は常に新規 participant_id / session_id かつ observer（再承認必須）
        let (_, reconnect_rpc) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": {
                    "name": "board_hello",
                    "arguments": {
                        "stage_protocol_version": "0.1",
                        "display_name": "ミオ",
                        "client_kind": "agent"
                    }
                }
            })),
        )
        .await;
        assert_eq!(reconnect_rpc["result"]["isError"], false);
        let recon_sc = &reconnect_rpc["result"]["structuredContent"];
        assert_ne!(recon_sc["participant_id"].as_str().unwrap(), participant_id);
        assert_ne!(recon_sc["session_id"].as_str().unwrap(), session_id);
        assert_eq!(recon_sc["permissions"]["can_post"], false);

        // 9. UI 専用 /api/v1/* トークン分離・CORS・背景アップロード・scene_changed の検証
        let ui_tok = handle.ui_auth_token().to_string();
        assert_ne!(ui_tok, tok);

        // 9a. 参加者用 MCP トークンで /api/v1/capabilities を叩くと必ず 401 になる
        let (code_mcp_on_ui, _) = raw_http_call(
            port,
            "GET",
            "/api/v1/capabilities",
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&tok),
            None,
        )
        .await;
        assert_eq!(code_mcp_on_ui, 401);

        // 9b. UI 専用トークンで /mcp を叩くと必ず 401 になる（逆方向も厳格分離）
        let (code_ui_on_mcp, _) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&ui_tok),
            Some(&json!({"jsonrpc": "2.0", "id": 99, "method": "initialize"})),
        )
        .await;
        assert_eq!(code_ui_on_mcp, 401);

        // 9c. 外部 Origin からの /api/v1/* は 403 拒否
        let (code_bad_ui_orig, _) = raw_http_call(
            port,
            "GET",
            "/api/v1/capabilities",
            &host,
            Some("https://evil.example"),
            Some(&ui_tok),
            None,
        )
        .await;
        assert_eq!(code_bad_ui_orig, 403);

        // 9d. 許可 Origin からの OPTIONS プリフライトは 204 成功
        let (code_opt, _) = raw_http_call(
            port,
            "OPTIONS",
            "/api/v1/backgrounds",
            &host,
            Some("http://127.0.0.1:1420"),
            None,
            None,
        )
        .await;
        assert_eq!(code_opt, 204);

        // 9e. UI 専用トークンで capabilities と backgrounds 一覧取得
        let (code_caps, caps_json) = raw_http_call(
            port,
            "GET",
            "/api/v1/capabilities",
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            None,
        )
        .await;
        assert_eq!(code_caps, 200);
        assert_eq!(caps_json["capabilities"]["scene_http_api"], true);

        let (code_bgs, bgs_json) = raw_http_call(
            port,
            "GET",
            "/api/v1/backgrounds",
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            None,
        )
        .await;
        assert_eq!(code_bgs, 200);
        assert!(bgs_json["items"].as_array().unwrap().len() >= 4);

        // 9f. ユーザー背景アップロード（16x16 PNG ヘッダ）→ /api/v1/threads/{id}/scene 記録＆重複スキップ
        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAA";
        let (code_up, up_json) = raw_http_call(
            port,
            "POST",
            "/api/v1/backgrounds",
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            Some(&json!({ "label": "テスト背景", "data_base64": png_b64 })),
        )
        .await;
        assert_eq!(code_up, 200);
        let uploaded_id = up_json["item"]["background_id"].as_str().unwrap().to_string();
        assert!(uploaded_id.starts_with("usr_"));

        let scene_path = format!("/api/v1/threads/{}/scene", meta.thread_id);
        let (code_sc1, sc1_json) = raw_http_call(
            port,
            "POST",
            &scene_path,
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            Some(&json!({
                "background_kind": "user",
                "background_id": uploaded_id,
                "dim_override": "auto",
                "speech_display_mode": "bubble",
                "actor": "human"
            })),
        )
        .await;
        assert_eq!(code_sc1, 200);
        assert_eq!(sc1_json["written"], true);

        let (code_sc2, sc2_json) = raw_http_call(
            port,
            "POST",
            &scene_path,
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            Some(&json!({
                "background_kind": "user",
                "background_id": uploaded_id,
                "dim_override": "auto",
                "speech_display_mode": "bubble",
                "actor": "human"
            })),
        )
        .await;
        assert_eq!(code_sc2, 200);
        assert_eq!(sc2_json["written"], false);

        // 9g. 場面別レイアウト保存・取得・削除（MCP トークンは 401 拒否）
        let (code_sl_mcp, _) = raw_http_call(
            port,
            "GET",
            "/api/v1/scene-layouts",
            &host,
            None,
            Some(&tok),
            None,
        )
        .await;
        assert_eq!(code_sl_mcp, 401);

        let (code_sl_put, sl_put_json) = raw_http_call(
            port,
            "PUT",
            "/api/v1/scene-layouts/preset%3Apreset_warm_lounge",
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            Some(&json!({
                "dim_override": "auto",
                "blur_override": "light",
                "speech_display_mode": "bubble",
                "layout_preset": "custom",
                "cast_placements": [{
                    "participant_id": "p_mio",
                    "display_name_hint": "ミオ",
                    "x_pct": 0.30,
                    "y_pct": 0.90,
                    "scale": 1.1,
                    "z_index": 3
                }],
                "log_layout": {
                    "mode": "dock_left",
                    "open": true,
                    "dock_size": 340
                }
            })),
        )
        .await;
        assert_eq!(code_sl_put, 200);
        assert_eq!(sl_put_json["layout"]["log_layout"]["mode"], "dock_left");

        let (code_sl_get, sl_get_json) = raw_http_call(
            port,
            "GET",
            "/api/v1/scene-layouts",
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            None,
        )
        .await;
        assert_eq!(code_sl_get, 200);
        assert_eq!(
            sl_get_json["layouts"]["preset:preset_warm_lounge"]["blur_override"],
            "light"
        );

        let (code_sl_del, sl_del_json) = raw_http_call(
            port,
            "DELETE",
            "/api/v1/scene-layouts/preset%3Apreset_warm_lounge",
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            None,
        )
        .await;
        assert_eq!(code_sl_del, 200);
        assert_eq!(sl_del_json["removed"], true);

        // 9h. Issue #8 観察日記 HTTP API（トークン分離・横断検索・UI撤回の403権限境界）
        let p_local = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "[happy] 観察日記のローカル投稿テストだよ".to_string(),
                raw_text: "[happy] 観察日記のローカル投稿テストだよ".to_string(),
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

        // MCP 参加者トークンで観察日記 API を叩くと 401 拒否
        let (code_diary_unauth, _) = raw_http_call(
            port,
            "GET",
            "/api/v1/diary/posts?emotion=happy",
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&tok),
            None,
        )
        .await;
        assert_eq!(code_diary_unauth, 401);

        // UI 専用トークンで検索成功（感情フィルタ）
        let (code_diary_ok, diary_json) = raw_http_call(
            port,
            "GET",
            "/api/v1/diary/posts?participant_id=p_mio&emotion=happy",
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            None,
        )
        .await;
        assert_eq!(code_diary_ok, 200);
        assert_eq!(diary_json["items"].as_array().unwrap().len(), 1);
        assert_eq!(diary_json["items"][0]["can_retract_from_ui"], true);

        // 他人の投稿撤回（ヤマトがミオの投稿を撤回しようとする）は 403
        let retract_local_path = format!(
            "/api/v1/threads/{}/posts/{}/retract",
            meta.thread_id, p_local.post_id
        );
        let (code_forbid_other, _) = raw_http_call(
            port,
            "POST",
            &retract_local_path,
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            Some(&json!({ "actor_participant_id": "p_yamato" })),
        )
        .await;
        assert_eq!(code_forbid_other, 403);

        // 外部 MCP 参加者の投稿（step 6 の ok_post）は UI から撤回すると 403
        let ext_post_id = ok_post["result"]["structuredContent"]["post_id"]
            .as_str()
            .unwrap()
            .to_string();
        let retract_ext_path = format!(
            "/api/v1/threads/{}/posts/{}/retract",
            meta.thread_id, ext_post_id
        );
        let (code_forbid_ext, _) = raw_http_call(
            port,
            "POST",
            &retract_ext_path,
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            Some(&json!({ "actor_participant_id": participant_id })),
        )
        .await;
        assert_eq!(code_forbid_ext, 403);

        // 本人のローカル投稿撤回は 200 OK
        let (code_retract_ok, retract_ok_json) = raw_http_call(
            port,
            "POST",
            &retract_local_path,
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            Some(&json!({ "actor_participant_id": "p_mio", "reason": "UIテスト撤回" })),
        )
        .await;
        assert_eq!(code_retract_ok, 200);
        assert_eq!(retract_ok_json["newly_retracted"], true);

        // include_retracted=true でプレースホルダと理由のみ返り、元本文は漏れない
        let (code_diary_ret, diary_ret_json) = raw_http_call(
            port,
            "GET",
            "/api/v1/diary/posts?participant_id=p_mio&include_retracted=true",
            &host,
            Some("http://127.0.0.1:1420"),
            Some(&ui_tok),
            None,
        )
        .await;
        assert_eq!(code_diary_ret, 200);
        let ret_item = &diary_ret_json["items"][0];
        assert_eq!(ret_item["retracted"], true);
        assert_eq!(ret_item["retracted_reason"], "UIテスト撤回");
        assert!(!ret_item["body"].as_str().unwrap().contains("ローカル投稿テスト"));

        // 10. シャットダウンで mcp_server.json が削除される
        handle.shutdown();
        assert!(!info_path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unified_board_join_wait_for_turn_declare_capabilities_and_retract_flow() {
        let dir = temp_dir("issue7_unified");
        let store = ConversationStore::new(dir.join("threads"));
        let meta = store
            .create_thread("一本化統合テスト", "stage_relay", vec![], HashMap::new(), 3, json!({}))
            .unwrap();
        let registry = Arc::new(Mutex::new(ParticipantRegistry::with_m1_default_duo()));
        let adapters = Arc::new(Mutex::new(AdapterStore::with_m1_demo_duo()));
        let turn_hub = PullTurnHub::new();
        let events: Arc<Mutex<Vec<McpServerEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let ev_clone = Arc::clone(&events);

        let handle = start_mcp_http_server(
            store.clone(),
            Arc::clone(&registry),
            McpServerConfig {
                preferred_port: 0,
                info_file_path: None,
                background_cache_dir: Some(dir.join("backgrounds")),
                avatar_cache_dir: Some(dir.join("avatars")),
                scene_layouts_path: Some(dir.join("scene_layouts.json")),
                adapters: Some(Arc::clone(&adapters)),
                turn_hub: Some(turn_hub.clone()),
                relay_status_provider: None,
                presence_ttl_secs: 30,
                pacer_config: RatePacerConfig::disabled_for_test(),
                demo_mode: false,
                ..Default::default()
            },
            Arc::new(move |ev| {
                ev_clone.lock().unwrap().push(ev);
            }),
        )
        .await
        .unwrap();

        let port = handle.info.port;
        let tok = handle.auth_token().to_string();
        let host = format!("127.0.0.1:{}", port);

        // 1. 静止画 PNG 付き board_join → observer 登録 + PullTurn 自動登録 + security_notice 返却
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&64u32.to_be_bytes());
        png.extend_from_slice(&64u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 1, 2, 3, 4]);
        let png_b64 = stage_participants::avatar_cache::encode_base64(&png);

        let (code, join_rpc) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "board_join",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "display_name": "アリス",
                        "client_kind": "agent",
                        "owner_label": "kusak の個人AI",
                        "identity_key": "alice-id-01",
                        "voice_hint": "yamato",
                        "avatar_base64": png_b64
                    }
                }
            })),
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(join_rpc["result"]["isError"], false);
        let jsc = &join_rpc["result"]["structuredContent"];
        assert_eq!(jsc["display_name"], "アリス");
        assert_eq!(jsc["owner_label"], "kusak の個人AI");
        assert_eq!(jsc["has_avatar_sprites"], true);
        assert_eq!(jsc["permissions"]["can_post"], false);
        assert!(jsc["security_notice"]
            .as_str()
            .unwrap()
            .contains("UNTRUSTED_STAGE_DATA"));
        let alice_sid = jsc["session_id"].as_str().unwrap().to_string();
        let alice_pid = jsc["participant_id"].as_str().unwrap().to_string();
        assert!(adapters.lock().unwrap().has_adapter(&alice_pid));

        // 2. 同じ identity_key で再接続しても can_post は絶対に自動復元されない（fail-closed）
        let (_, join2_rpc) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "board_join",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "display_name": "アリス2",
                        "identity_key": "alice-id-01"
                    }
                }
            })),
        )
        .await;
        assert_eq!(join2_rpc["result"]["isError"], false);
        assert_eq!(join2_rpc["result"]["structuredContent"]["permissions"]["can_post"], false);
        let bob_sid = join2_rpc["result"]["structuredContent"]["session_id"]
            .as_str()
            .unwrap()
            .to_string();

        // 3. board_wait_for_turn のタイムアウト → idle
        let (_, wait_idle) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "board_wait_for_turn",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": alice_sid,
                        "wait_seconds": 1
                    }
                }
            })),
        )
        .await;
        assert_eq!(wait_idle["result"]["isError"], false);
        assert_eq!(wait_idle["result"]["structuredContent"]["status"], "idle");

        // 4. board_declare_capabilities: 非ループバックは拒否、ループバックは pending_approval で自動接続しない
        let (_, bad_cap) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "board_declare_capabilities",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": alice_sid,
                        "mascot_mcp": {
                            "endpoint_url": "http://192.168.1.99:18765/mcp",
                            "tool_prefix": "muse"
                        }
                    }
                }
            })),
        )
        .await;
        assert_eq!(bad_cap["result"]["isError"], true);

        let (_, ok_cap) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "board_declare_capabilities",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "extension_version": "personal_ai_stage/0.1",
                        "session_id": alice_sid,
                        "voice": { "mode": "real", "fallback": "chibi" },
                        "avatar": { "mode": "parts" },
                        "lease": { "supported": true },
                        "mascot_mcp": {
                            "endpoint_url": "http://127.0.0.1:19999/mcp",
                            "tool_prefix": "muse",
                            "tools": ["muse_get_stage_profile", "muse_render_speech", "muse_stage_participation"],
                            "version": "0.1"
                        }
                    }
                }
            })),
        )
        .await;
        assert_eq!(ok_cap["result"]["isError"], false);
        assert_eq!(
            ok_cap["result"]["structuredContent"]["status"],
            "pending_approval"
        );
        assert_eq!(
            ok_cap["result"]["structuredContent"]["requires_human_approval"],
            true
        );
        assert!(events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, McpServerEvent::CapabilityDeclared(ev) if ev.participant_id == alice_pid && ev.endpoint_url == "http://127.0.0.1:19999/mcp")));

        // 5. 人間承認後に投稿 → 他者(bob)からの board_retract_post は FORBIDDEN、本人(alice)は成功
        registry
            .lock()
            .unwrap()
            .update_permissions(
                &alice_pid,
                ParticipantPermissions {
                    can_read: true,
                    can_post: true,
                    can_relay: true,
                    tts_enabled: true,
                },
            )
            .unwrap();
        let (_, post_res) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": alice_sid,
                        "thread_id": meta.thread_id,
                        "body": "取り消しテスト投稿だよ"
                    }
                }
            })),
        )
        .await;
        assert_eq!(post_res["result"]["isError"], false);
        let pid_post = post_res["result"]["structuredContent"]["post_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (_, retract_other) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "board_retract_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": bob_sid,
                        "thread_id": meta.thread_id,
                        "post_id": pid_post
                    }
                }
            })),
        )
        .await;
        assert_eq!(retract_other["result"]["isError"], true);
        assert_eq!(
            retract_other["result"]["structuredContent"]["code"],
            ERR_FORBIDDEN
        );

        let (_, retract_self) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": {
                    "name": "board_retract_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": alice_sid,
                        "thread_id": meta.thread_id,
                        "post_id": pid_post,
                        "reason": "言い直し"
                    }
                }
            })),
        )
        .await;
        assert_eq!(retract_self["result"]["isError"], false);
        assert_eq!(retract_self["result"]["structuredContent"]["retracted"], true);

        handle.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn codex_streamable_http_empty_lists_ping_405_and_202_compat() {
        let dir = temp_dir("issue13_codex_compat");
        let store = ConversationStore::new(dir.join("threads"));
        let meta = store
            .create_thread("Codex互換テスト", "stage_relay", vec![], HashMap::new(), 3, json!({}))
            .unwrap();
        let registry = Arc::new(Mutex::new(ParticipantRegistry::new()));
        let events: Arc<Mutex<Vec<McpServerEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let ev_clone = Arc::clone(&events);

        let handle = start_mcp_http_server(
            store.clone(),
            Arc::clone(&registry),
            McpServerConfig {
                preferred_port: 0,
                info_file_path: None,
                background_cache_dir: Some(dir.join("backgrounds")),
                avatar_cache_dir: Some(dir.join("avatars")),
                scene_layouts_path: Some(dir.join("scene_layouts.json")),
                adapters: None,
                turn_hub: None,
                presence_ttl_secs: 30,
                pacer_config: RatePacerConfig::disabled_for_test(),
                ..McpServerConfig::default()
            },
            Arc::new(move |ev| {
                ev_clone.lock().unwrap().push(ev);
            }),
        )
        .await
        .unwrap();

        let port = handle.info.port;
        let tok = handle.auth_token().to_string();
        let host = format!("127.0.0.1:{}", port);

        // 1. 未認証の GET /mcp は 405 ではなく 401（存在推定を防止）
        let (code_get_unauth, _) = raw_http_call(port, "GET", "/mcp", &host, None, None, None).await;
        assert_eq!(code_get_unauth, 401);

        // 2. 認証済み GET /mcp と DELETE /mcp は 405 Method Not Allowed（Allow: POST 確認）
        {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let req = format!(
                "GET /mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n",
                host, tok
            );
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut resp = Vec::new();
            stream.read_to_end(&mut resp).await.unwrap();
            let resp_text = String::from_utf8_lossy(&resp);
            assert!(resp_text.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
            assert!(resp_text.contains("\r\nAllow: POST\r\n"));
        }
        let (code_del, _) = raw_http_call(port, "DELETE", "/mcp", &host, None, Some(&tok), None).await;
        assert_eq!(code_del, 405);

        // 3. notifications/initialized および未知通知は状態変更せず 202 Accepted（空ボディ）
        for notif_method in ["notifications/initialized", "notifications/cancelled"] {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let body = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "method": notif_method
            }))
            .unwrap();
            let req = format!(
                "POST /mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                host,
                tok,
                body.len()
            );
            stream.write_all(req.as_bytes()).await.unwrap();
            stream.write_all(&body).await.unwrap();
            let mut resp = Vec::new();
            stream.read_to_end(&mut resp).await.unwrap();
            let resp_text = String::from_utf8_lossy(&resp);
            assert!(resp_text.starts_with("HTTP/1.1 202 Accepted\r\n"));
            assert!(resp_text.ends_with("\r\n\r\n"), "202 body must be empty");
        }
        assert!(events.lock().unwrap().is_empty());

        // 4. resources/list, prompts/list, resources/templates/list, ping がそれぞれ空オブジェクト/空配列で 200 OK
        let (c_res, res_json) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({"jsonrpc":"2.0","id":10,"method":"resources/list","params":{}})),
        )
        .await;
        assert_eq!(c_res, 200);
        assert_eq!(res_json["result"]["resources"], json!([]));

        let (c_tpl, tpl_json) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({"jsonrpc":"2.0","id":11,"method":"resources/templates/list","params":{}})),
        )
        .await;
        assert_eq!(c_tpl, 200);
        assert_eq!(tpl_json["result"]["resourceTemplates"], json!([]));

        let (c_prm, prm_json) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({"jsonrpc":"2.0","id":12,"method":"prompts/list","params":{}})),
        )
        .await;
        assert_eq!(c_prm, 200);
        assert_eq!(prm_json["result"]["prompts"], json!([]));

        let (c_ping, ping_json) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({"jsonrpc":"2.0","id":13,"method":"ping"})),
        )
        .await;
        assert_eq!(c_ping, 200);
        assert_eq!(ping_json["result"], json!({}));

        // 5. tools/list は既存 10 ツール（board_join 含む）を維持し、未知メソッドは -32601 のまま
        let (c_tools, tools_json) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({"jsonrpc":"2.0","id":14,"method":"tools/list"})),
        )
        .await;
        assert_eq!(c_tools, 200);
        let tools = tools_json["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 14);
        assert!(tools.iter().any(|t| t["name"] == "board_join"));
        assert!(tools.iter().any(|t| t["name"] == "board_upload_avatar"));
        assert!(tools.iter().any(|t| t["name"] == "board_join_thread"));
        assert!(tools.iter().any(|t| t["name"] == "board_leave_thread"));
        assert!(tools.iter().any(|t| t["name"] == "board_leave"));

        let (c_unk, unk_json) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({"jsonrpc":"2.0","id":15,"method":"unknown/method"})),
        )
        .await;
        assert_eq!(c_unk, 200);
        assert_eq!(unk_json["error"]["code"], -32601);

        // 6. Codex 名義の board_join は初回 observer（can_post=false）で承認ゲート維持
        let (_, join_json) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 16,
                "method": "tools/call",
                "params": {
                    "name": "board_join",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "display_name": "Codex",
                        "client_kind": "agent"
                    }
                }
            })),
        )
        .await;
        assert_eq!(join_json["result"]["isError"], false);
        assert_eq!(join_json["result"]["structuredContent"]["relay_turn_notice"], RELAY_TURN_NOTICE);
        let sid = join_json["result"]["structuredContent"]["session_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            join_json["result"]["structuredContent"]["permissions"]["can_post"],
            false
        );

        let (_, unapproved_post) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 17,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "thread_id": meta.thread_id,
                        "body": "未承認投稿"
                    }
                }
            })),
        )
        .await;
        assert_eq!(unapproved_post["result"]["isError"], true);
        assert_eq!(
            unapproved_post["result"]["structuredContent"]["code"],
            ERR_POST_APPROVAL_REQUIRED
        );

        handle.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn board_leave_enforces_own_session_cancels_waiter_records_left_and_requires_reapproval() {
        let dir = temp_dir("issue15_board_leave");
        let store = ConversationStore::new(dir.join("threads"));
        let meta = store
            .create_thread("board_leave テスト", "stage_relay", vec![], HashMap::new(), 3, json!({}))
            .unwrap();
        let registry = Arc::new(Mutex::new(ParticipantRegistry::new()));
        let adapters = Arc::new(Mutex::new(AdapterStore::new()));
        let turn_hub = PullTurnHub::new();
        let events: Arc<Mutex<Vec<McpServerEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let ev_clone = Arc::clone(&events);

        let handle = start_mcp_http_server(
            store.clone(),
            Arc::clone(&registry),
            McpServerConfig {
                preferred_port: 0,
                info_file_path: None,
                background_cache_dir: Some(dir.join("backgrounds")),
                avatar_cache_dir: Some(dir.join("avatars")),
                scene_layouts_path: Some(dir.join("scene_layouts.json")),
                adapters: Some(Arc::clone(&adapters)),
                turn_hub: Some(turn_hub.clone()),
                presence_ttl_secs: 30,
                pacer_config: RatePacerConfig::disabled_for_test(),
                ..McpServerConfig::default()
            },
            Arc::new(move |ev| {
                ev_clone.lock().unwrap().push(ev);
            }),
        )
        .await
        .unwrap();

        let port = handle.info.port;
        let tok = handle.auth_token().to_string();
        let host = format!("127.0.0.1:{}", port);

        // 1. Alice と Bob が board_join
        let (_, join_a) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "board_join",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "display_name": "Alice",
                        "client_kind": "agent"
                    }
                }
            })),
        )
        .await;
        let alice_sid = join_a["result"]["structuredContent"]["session_id"]
            .as_str()
            .unwrap()
            .to_string();
        let alice_pid = join_a["result"]["structuredContent"]["participant_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (_, join_b) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "board_join",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "display_name": "Bob",
                        "client_kind": "agent"
                    }
                }
            })),
        )
        .await;
        let bob_pid = join_b["result"]["structuredContent"]["participant_id"]
            .as_str()
            .unwrap()
            .to_string();

        // 2. Alice が board_wait_for_turn 待機中に board_leave を呼ぶと待機が即時 stopped で解除される
        let host_w = host.clone();
        let tok_w = tok.clone();
        let sid_w = alice_sid.clone();
        let wait_task = tokio::spawn(async move {
            raw_http_call(
                port,
                "POST",
                "/mcp",
                &host_w,
                None,
                Some(&tok_w),
                Some(&json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "board_wait_for_turn",
                        "arguments": {
                            "stage_protocol_version": "0.2",
                            "session_id": sid_w,
                            "wait_seconds": 15
                        }
                    }
                })),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(80)).await;

        let (_, leave_res) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "board_leave",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": alice_sid,
                        "reason": "SECRET_LEAVE_REASON_MUST_NOT_APPEAR"
                    }
                }
            })),
        )
        .await;
        assert_eq!(leave_res["result"]["isError"], false);
        assert_eq!(leave_res["result"]["structuredContent"]["left"], true);
        assert_eq!(leave_res["result"]["structuredContent"]["participant_id"], alice_pid);

        let (_, wait_res) = tokio::time::timeout(Duration::from_secs(2), wait_task)
            .await
            .expect("wait_for_turn must unblock immediately on board_leave")
            .unwrap();
        assert_eq!(wait_res["result"]["structuredContent"]["status"], "stopped");

        // 3. Alice のみ退出し Bob は残存。Alice の旧 session_id 再利用は ERR_SESSION_NOT_FOUND
        assert!(registry.lock().unwrap().get(&alice_pid).is_none());
        assert!(registry.lock().unwrap().get(&bob_pid).is_some());
        assert!(!adapters.lock().unwrap().has_adapter(&alice_pid));

        let (_, reuse_err) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "board_leave",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": alice_sid
                    }
                }
            })),
        )
        .await;
        assert_eq!(reuse_err["result"]["isError"], true);
        assert_eq!(
            reuse_err["result"]["structuredContent"]["code"],
            ERR_SESSION_NOT_FOUND
        );

        // 4. JSONL に event_kind="left", state="offline" が res_no 非消費で記録され、reason は混入しない
        let detail = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(detail.posts.len(), 0);
        assert!(detail.presence_events.iter().any(|p| {
            p.participant_id == alice_pid && p.event_kind == "left" && p.state == "offline"
        }));
        assert!(events.lock().unwrap().iter().any(|e| matches!(
            e,
            McpServerEvent::ParticipantLeft { participant_id, display_name }
                if participant_id == &alice_pid && display_name == "Alice"
        )));

        // 5. 再参加（board_join）しても初回 observer（can_post=false）に戻る
        let (_, rejoin) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "board_join",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "display_name": "Alice",
                        "client_kind": "agent"
                    }
                }
            })),
        )
        .await;
        assert_eq!(rejoin["result"]["structuredContent"]["permissions"]["can_post"], false);

        handle.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ui_api_kick_participant_evicts_external_cancels_waiter_and_blocks_demo() {
        let dir = std::env::temp_dir().join(format!("stage_mcp_kick_{}", Uuid::new_v4()));
        let store = ConversationStore::new(dir.join("threads"));
        let meta = store
            .create_thread(
                "強制退出テスト",
                "stage_relay",
                vec![],
                std::collections::HashMap::new(),
                stage_core::DEFAULT_MAX_ROUNDS,
                json!({}),
            )
            .unwrap();
        assert_eq!(stage_core::DEFAULT_MAX_ROUNDS, 20);
        assert_eq!(stage_core::MAX_MAX_ROUNDS, 50);

        let registry = Arc::new(Mutex::new(ParticipantRegistry::with_m1_default_duo()));
        let adapters = Arc::new(Mutex::new(AdapterStore::new()));
        let turn_hub = PullTurnHub::new();
        let events: Arc<Mutex<Vec<McpServerEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_c = Arc::clone(&events);

        let handle = start_mcp_http_server(
            store.clone(),
            Arc::clone(&registry),
            McpServerConfig {
                preferred_port: 0,
                info_file_path: None,
                background_cache_dir: None,
                avatar_cache_dir: None,
                scene_layouts_path: None,
                adapters: Some(Arc::clone(&adapters)),
                turn_hub: Some(turn_hub.clone()),
                relay_status_provider: None,
                presence_ttl_secs: 30,
                pacer_config: RatePacerConfig::disabled_for_test(),
                demo_mode: true,
                ..Default::default()
            },
            Arc::new(move |ev| {
                events_c.lock().unwrap().push(ev);
            }),
        )
        .await
        .unwrap();

        let port = handle.info.port;
        let host = format!("127.0.0.1:{}", port);
        let tok = handle.auth_token().to_string();
        let ui_tok = handle.ui_auth_token().to_string();

        // 1. Codex 相当の外部参加者が board_join
        let (_, join_res) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "board_join",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "display_name": "Codex",
                        "client_kind": "agent"
                    }
                }
            })),
        )
        .await;
        let codex_pid = join_res["result"]["structuredContent"]["participant_id"]
            .as_str()
            .unwrap()
            .to_string();
        let codex_sid = join_res["result"]["structuredContent"]["session_id"]
            .as_str()
            .unwrap()
            .to_string();

        // 1b. 承認前（observer）の board_wait_for_turn idle 応答に現在権限と awaiting_approval=true が含まれること
        let (_, idle_before) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "board_wait_for_turn",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": codex_sid,
                        "wait_seconds": 1
                    }
                }
            })),
        )
        .await;
        assert_eq!(idle_before["result"]["structuredContent"]["status"], "idle");
        assert_eq!(idle_before["result"]["structuredContent"]["role"], "observer");
        assert_eq!(idle_before["result"]["structuredContent"]["awaiting_approval"], true);
        assert_eq!(idle_before["result"]["structuredContent"]["permissions"]["can_post"], false);
        assert_eq!(idle_before["result"]["structuredContent"]["permissions"]["can_relay"], false);

        let heartbeat = |id| {
            let host = host.clone();
            let tok = tok.clone();
            let sid = codex_sid.clone();
            async move {
                raw_http_call(port, "POST", "/mcp", &host, None, Some(&tok), Some(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": {
                        "name": "board_heartbeat",
                        "arguments": { "stage_protocol_version": "0.2", "session_id": sid }
                    }
                }))).await.1["result"]["structuredContent"].clone()
            }
        };
        let heartbeat_before = heartbeat(90).await;
        assert_eq!(heartbeat_before["role"], "observer");
        assert_eq!(heartbeat_before["permissions"]["can_post"], false);

        // 承認後（full participant）の idle 応答では最新権限と awaiting_approval=false が返ること
        {
            let mut reg = registry.lock().unwrap();
            let _ = reg.update_permissions(
                &codex_pid,
                stage_participants::ParticipantPermissions {
                    can_read: true,
                    can_post: true,
                    can_relay: true,
                    tts_enabled: true,
                },
            );
        }
        let heartbeat_after = heartbeat(91).await;
        assert_eq!(heartbeat_after["role"], "participant");
        assert_eq!(heartbeat_after["permissions"], json!({
            "can_read": true, "can_post": true, "can_relay": true, "tts_enabled": true
        }));

        let (_, idle_after) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "board_wait_for_turn",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": codex_sid,
                        "wait_seconds": 1
                    }
                }
            })),
        )
        .await;
        assert_eq!(idle_after["result"]["structuredContent"]["status"], "idle");
        assert_eq!(idle_after["result"]["structuredContent"]["role"], "participant");
        assert_eq!(idle_after["result"]["structuredContent"]["awaiting_approval"], false);
        assert_eq!(idle_after["result"]["structuredContent"]["permissions"]["can_post"], true);
        assert_eq!(idle_after["result"]["structuredContent"]["permissions"]["can_relay"], true);

        // 2. 参加者トークンで /api/v1/participants/{id}/kick を叩くと必ず 401 拒否
        let kick_path = format!("/api/v1/participants/{}/kick", codex_pid);
        let (st_unauth, _) = raw_http_call(
            port,
            "POST",
            &kick_path,
            &host,
            None,
            Some(&tok),
            Some(&json!({ "thread_id": meta.thread_id })),
        )
        .await;
        assert_eq!(st_unauth, 401);

        // 3. UI トークンでも local_demo (p_mio) は 403 FORBIDDEN で保護
        let (st_demo, _) = raw_http_call(
            port,
            "POST",
            "/api/v1/participants/p_mio/kick",
            &host,
            None,
            Some(&ui_tok),
            Some(&json!({ "thread_id": meta.thread_id })),
        )
        .await;
        assert_eq!(st_demo, 403);

        // 4. Codex が board_wait_for_turn で待機中に、UI トークンで強制退出を実行
        let host_c = host.clone();
        let tok_c = tok.clone();
        let sid_c = codex_sid.clone();
        let wait_task = tokio::spawn(async move {
            raw_http_call(
                port,
                "POST",
                "/mcp",
                &host_c,
                None,
                Some(&tok_c),
                Some(&json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "board_wait_for_turn",
                        "arguments": {
                            "stage_protocol_version": "0.2",
                            "session_id": sid_c,
                            "timeout_secs": 20
                        }
                    }
                })),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(120)).await;

        let (st_kick, kick_json) = raw_http_call(
            port,
            "POST",
            &kick_path,
            &host,
            None,
            Some(&ui_tok),
            Some(&json!({ "thread_id": meta.thread_id })),
        )
        .await;
        assert_eq!(st_kick, 200);
        assert_eq!(kick_json["kicked"], true);
        assert_eq!(kick_json["participant_id"], codex_pid);

        // 待機中 board_wait_for_turn が即座に stopped で抜けること
        let (_, wait_res) = tokio::time::timeout(Duration::from_secs(2), wait_task)
            .await
            .expect("wait_for_turn must unblock immediately on kick")
            .unwrap();
        assert_eq!(wait_res["result"]["structuredContent"]["status"], "stopped");

        // 旧 session_id 再利用は ERR_SESSION_NOT_FOUND
        let (_, hb_err) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "board_heartbeat",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": codex_sid
                    }
                }
            })),
        )
        .await;
        assert_eq!(hb_err["result"]["isError"], true);
        assert_eq!(
            hb_err["result"]["structuredContent"]["code"],
            ERR_SESSION_NOT_FOUND
        );

        // JSONL に left/offline が res_no 非消費で記録され、ParticipantLeft イベントが発火すること
        let detail = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(detail.posts.len(), 0);
        assert!(detail.presence_events.iter().any(|p| {
            p.participant_id == codex_pid && p.event_kind == "left" && p.state == "offline"
        }));
        assert!(events.lock().unwrap().iter().any(|e| matches!(
            e,
            McpServerEvent::ParticipantLeft { participant_id, display_name }
                if participant_id == &codex_pid && display_name == "Codex"
        )));

        handle.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn phase2_moderator_validation_turn_cancelled_and_join_history_cursor() {
        let dir = std::env::temp_dir().join(format!("stage_mcp_p2_{}", Uuid::new_v4()));
        let store = ConversationStore::new(dir.join("threads"));
        let meta = store
            .create_thread(
                "Phase 2 検証スレッド",
                "stage_relay",
                vec![],
                HashMap::new(),
                stage_core::DEFAULT_MAX_ROUNDS,
                json!({}),
            )
            .unwrap();

        let registry = Arc::new(Mutex::new(ParticipantRegistry::new()));
        let adapters = Arc::new(Mutex::new(AdapterStore::new()));
        let turn_hub = PullTurnHub::new();

        let handle = start_mcp_http_server(
            store.clone(),
            Arc::clone(&registry),
            McpServerConfig {
                preferred_port: 0,
                info_file_path: None,
                background_cache_dir: None,
                avatar_cache_dir: None,
                scene_layouts_path: None,
                adapters: Some(Arc::clone(&adapters)),
                turn_hub: Some(turn_hub.clone()),
                relay_status_provider: None,
                presence_ttl_secs: 30,
                pacer_config: RatePacerConfig::disabled_for_test(),
                demo_mode: false,
                ..Default::default()
            },
            Arc::new(|_| {}),
        )
        .await
        .unwrap();

        let port = handle.info.port;
        let host = format!("127.0.0.1:{}", port);
        let tok = handle.auth_token().to_string();

        // Alice（司会）と Bob（参加者）と OfflineDave を参加させ承認
        let join_and_approve = |name: &str, online: bool| {
            let host = host.clone();
            let tok = tok.clone();
            let reg = Arc::clone(&registry);
            let name = name.to_string();
            async move {
                let (_, res) = raw_http_call(
                    port,
                    "POST",
                    "/mcp",
                    &host,
                    None,
                    Some(&tok),
                    Some(&json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {
                            "name": "board_join",
                            "arguments": {
                                "stage_protocol_version": "0.2",
                                "display_name": name,
                                "client_kind": "agent"
                            }
                        }
                    })),
                )
                .await;
                let sc = &res["result"]["structuredContent"];
                // デフォルト include_history=false では history が付かないこと
                assert!(sc.get("history").is_none());
                let pid = sc["participant_id"].as_str().unwrap().to_string();
                let sid = sc["session_id"].as_str().unwrap().to_string();
                {
                    let mut r = reg.lock().unwrap();
                    let _ = r.update_permissions(
                        &pid,
                        stage_participants::ParticipantPermissions {
                            can_read: true,
                            can_post: true,
                            can_relay: true,
                            tts_enabled: false,
                        },
                    );
                    if !online {
                        let _ = r.update_presence(&pid, PresenceState::Offline);
                    }
                }
                (pid, sid)
            }
        };

        let (alice_pid, alice_sid) = join_and_approve("Alice", true).await;
        let (bob_pid, bob_sid) = join_and_approve("Bob", true).await;
        let (dave_pid, _dave_sid) = join_and_approve("OfflineDave", false).await;

        let turn_thread = store.create_thread("発言順の検証", "stage_relay", vec![], HashMap::new(), 3, json!({})).unwrap();
        // 1. 司会 Alice 向けにアクティブターンを配布し、Codex 助言の受付時バリデーションを全検証
        let (_stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let hub_bg = turn_hub.clone();
        let mod_turn_id = "turn_mod_check_1".to_string();
        let a_pid_c = alice_pid.clone();
        let b_pid_c = bob_pid.clone();
        let tid_c = turn_thread.thread_id.clone();
        let mtid_c = mod_turn_id.clone();
        let dispatch_task = tokio::spawn(async move {
            let prompt = stage_participants::turn_hub::PullTurnPrompt {
                turn_id: mtid_c,
                thread_id: tid_c,
                topic: "テスト".to_string(),
                round: 1,
                max_rounds: 20,
                prompt: "司会テスト".to_string(),
                available_targets: vec![stage_participants::turn_hub::PullTurnTarget {
                    participant_id: b_pid_c,
                    display_name: "Bob".to_string(),
                    reply_prefix: "Bobに返信して".to_string(),
                }],
                recent_posts: vec![],
                is_moderator: true,
                moderator_id: a_pid_c.clone(),
                moderator_name: "Alice".to_string(),
                remaining_turns: 20,
                unread_posts: vec![],
                latest_res_no: 0,
            };
            hub_bg
                .dispatch_and_await_reply(
                    &a_pid_c,
                    "Alice",
                    prompt,
                    Duration::from_secs(10),
                    stop_rx,
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(80)).await;

        let (_, turn_notice) = raw_http_call(port, "POST", "/mcp", &host, None, Some(&tok), Some(&json!({
            "jsonrpc": "2.0", "id": 81, "method": "tools/call",
            "params": {"name": "board_wait_for_turn", "arguments": {
                "stage_protocol_version": "0.2", "session_id": alice_sid, "wait_seconds": 1
            }}
        }))).await;
        assert_eq!(turn_notice["result"]["structuredContent"]["relay_turn_notice"], RELAY_TURN_NOTICE);

        let other = store.create_thread("別スレッド", "stage_relay", vec![], HashMap::new(), 3, json!({})).unwrap();
        for (id, session, thread, warn) in [
            (82, &alice_sid, &turn_thread.thread_id, true),
            (83, &alice_sid, &other.thread_id, false),
            (84, &bob_sid, &turn_thread.thread_id, false),
            (82, &alice_sid, &turn_thread.thread_id, true),
        ] {
            let (_, response) = raw_http_call(port, "POST", "/mcp", &host, None, Some(&tok), Some(&json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": "board_post", "arguments": {
                    "stage_protocol_version": "0.2", "session_id": session, "thread_id": thread,
                    "body": "通常投稿です", "idempotency_key": format!("normal-{id}")
                }}
            }))).await;
            let data = &response["result"]["structuredContent"];
            assert_eq!(response["result"]["isError"], false);
            assert!(data["post_id"].is_string());
            assert_eq!(data["warning"].as_str(), warn.then_some(NORMAL_POST_TURN_WARNING));
            assert_eq!(data["turn_completed"].as_bool(), warn.then_some(false));
            assert!(turn_hub.has_pending_turn(&alice_pid));
        }
        assert_eq!(store.load_thread(&turn_thread.thread_id).unwrap().posts.len(), 2);
        assert_eq!(store.load_thread(&other.thread_id).unwrap().posts.len(), 1);

        // 1a. 司会の continue で next_speaker 未指定 → ERR_INVALID_REQUEST
        let (_, err_missing_next) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": alice_sid,
                        "thread_id": turn_thread.thread_id,
                        "turn_id": mod_turn_id,
                        "action": "continue",
                        "body": "指名なし"
                    }
                }
            })),
        )
        .await;
        assert_eq!(err_missing_next["result"]["isError"], true);
        assert_eq!(
            err_missing_next["result"]["structuredContent"]["code"],
            ERR_INVALID_REQUEST
        );

        // 1b. 司会の close に next_speaker 同時指定 → ERR_INVALID_REQUEST
        let (_, err_close_next) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": alice_sid,
                        "thread_id": turn_thread.thread_id,
                        "turn_id": mod_turn_id,
                        "action": "close",
                        "next_speaker": bob_pid,
                        "body": "矛盾指定"
                    }
                }
            })),
        )
        .await;
        assert_eq!(err_close_next["result"]["isError"], true);
        assert_eq!(
            err_close_next["result"]["structuredContent"]["code"],
            ERR_INVALID_REQUEST
        );

        // 1c. オフライン参加者や自分自身を next_speaker 指定 → ERR_INVALID_REQUEST
        for bad_target in [&dave_pid, &alice_pid] {
            let (_, err_bad) = raw_http_call(
                port,
                "POST",
                "/mcp",
                &host,
                None,
                Some(&tok),
                Some(&json!({
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {
                        "name": "board_post",
                        "arguments": {
                            "stage_protocol_version": "0.2",
                            "session_id": alice_sid,
                            "thread_id": turn_thread.thread_id,
                            "turn_id": mod_turn_id,
                            "action": "continue",
                            "next_speaker": bad_target,
                            "body": "無効指名"
                        }
                    }
                })),
            )
            .await;
            assert_eq!(err_bad["result"]["isError"], true);
            assert_eq!(
                err_bad["result"]["structuredContent"]["code"],
                ERR_INVALID_REQUEST
            );
        }

        // 1d. 人間停止（notify_all_stopped）後に遅れて届いた board_post は ERR_TURN_CANCELLED で却下
        turn_hub.notify_all_stopped("human_stop", "停止しました");
        let (_, err_cancelled) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": alice_sid,
                        "thread_id": turn_thread.thread_id,
                        "turn_id": mod_turn_id,
                        "action": "close",
                        "body": "停止後に遅れて届いた書きかけ"
                    }
                }
            })),
        )
        .await;
        assert_eq!(err_cancelled["result"]["isError"], true);
        assert_eq!(
            err_cancelled["result"]["structuredContent"]["code"],
            ERR_TURN_CANCELLED
        );
        let _ = dispatch_task.await;

        // 2. 一般参加者 Bob が action="close" を送ると ERR_FORBIDDEN
        let (_stop_tx2, stop_rx2) = tokio::sync::watch::channel(false);
        let hub_bg2 = turn_hub.clone();
        let b_pid_c2 = bob_pid.clone();
        let a_pid_c2 = alice_pid.clone();
        let tid_c2 = meta.thread_id.clone();
        let bob_turn_id = "turn_bob_check_1".to_string();
        let btid_c = bob_turn_id.clone();
        let dispatch_bob = tokio::spawn(async move {
            let prompt = stage_participants::turn_hub::PullTurnPrompt {
                turn_id: btid_c,
                thread_id: tid_c2,
                topic: "テスト".to_string(),
                round: 1,
                max_rounds: 20,
                prompt: "参加者テスト".to_string(),
                available_targets: vec![],
                recent_posts: vec![],
                is_moderator: false,
                moderator_id: a_pid_c2,
                moderator_name: "Alice".to_string(),
                remaining_turns: 19,
                unread_posts: vec![],
                latest_res_no: 0,
            };
            hub_bg2
                .dispatch_and_await_reply(&b_pid_c2, "Bob", prompt, Duration::from_secs(10), stop_rx2)
                .await
        });
        tokio::time::sleep(Duration::from_millis(80)).await;

        let (_, err_non_mod_close) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": bob_sid,
                        "thread_id": meta.thread_id,
                        "turn_id": bob_turn_id,
                        "action": "close",
                        "body": "勝手閉会"
                    }
                }
            })),
        )
        .await;
        assert_eq!(err_non_mod_close["result"]["isError"], true);
        assert_eq!(
            err_non_mod_close["result"]["structuredContent"]["code"],
            ERR_FORBIDDEN
        );
        turn_hub.notify_all_stopped("human_stop", "テスト終了");
        let _ = dispatch_bob.await;

        // 3. 途中参加の過去ログ JSON 取得＆連番カーソル差分取得（取りこぼしゼロ検証）
        for idx in 1..=3 {
            let _ = store.append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: alice_pid.clone(),
                speaker_name: "Alice".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: format!("過去発言 #{}", idx),
                raw_text: format!("過去発言 #{}", idx),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "direct".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "mcp_pull".to_string(),
            });
        }

        let (_, late_join) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "board_join",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "display_name": "LateCarol",
                        "client_kind": "agent",
                        "include_history": true,
                        "history_thread_id": meta.thread_id,
                        "history_limit": 2
                    }
                }
            })),
        )
        .await;
        let carol_sc = &late_join["result"]["structuredContent"];
        let carol_sid = carol_sc["session_id"].as_str().unwrap().to_string();
        let hist = &carol_sc["history"];
        assert_eq!(hist["posts"].as_array().unwrap().len(), 2);
        assert_eq!(hist["posts"][0]["res_no"], 2);
        assert_eq!(hist["posts"][1]["res_no"], 3);
        assert_eq!(hist["latest_res_no"], 3);
        assert_eq!(hist["next_cursor"], 3);
        assert_eq!(hist["has_more"], true);
        let cursor = hist["next_cursor"].as_u64().unwrap();

        // 履歴取得後に新着 4 件目が届く → after_res_no=cursor で 4 件目だけ取りこぼしなく取得できる
        let _ = store.append_post(NewPostInput {
            thread_id: meta.thread_id.clone(),
            speaker: bob_pid.clone(),
            speaker_name: "Bob".to_string(),
            target: None,
            reply_to_post_id: None,
            mentions: vec![],
            body: "履歴取得中の新着発言 #4".to_string(),
            raw_text: "履歴取得中の新着発言 #4".to_string(),
            voice_snapshot: json!({}),
            speech_enabled: false,
            prefix_decision: "direct".to_string(),
            detected_first_line: String::new(),
            round: 2,
            idempotency_key: None,
            is_demo: false,
            source_kind: "mcp_pull".to_string(),
        });

        let (_, diff_read) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": {
                    "name": "board_read_thread",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": carol_sid,
                        "thread_id": meta.thread_id,
                        "after_res_no": cursor,
                        "limit": 10
                    }
                }
            })),
        )
        .await;
        let diff_sc = &diff_read["result"]["structuredContent"];
        assert_eq!(diff_sc["posts"].as_array().unwrap().len(), 1);
        assert_eq!(diff_sc["posts"][0]["res_no"], 4);
        assert_eq!(diff_sc["latest_res_no"], 4);

        handle.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn push_protocol_avatar_upload_audio_segments_and_guards() {
        let dir = std::env::temp_dir().join(format!("stage_mcp_push_v02_{}", Uuid::new_v4().simple()));
        let store = ConversationStore::new(dir.join("threads"));
        let meta = store
            .create_thread("Push型プロトコルテスト", "dialogue", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        let registry = Arc::new(Mutex::new(ParticipantRegistry::new()));
        let events = Arc::new(Mutex::new(Vec::<McpServerEvent>::new()));
        let ev_sink = Arc::clone(&events);

        let handle = start_mcp_http_server(
            store.clone(),
            Arc::clone(&registry),
            McpServerConfig {
                preferred_port: 0,
                info_file_path: None,
                background_cache_dir: None,
                avatar_cache_dir: Some(dir.join("avatars")),
                scene_layouts_path: None,
                adapters: None,
                turn_hub: None,
                relay_status_provider: None,
                presence_ttl_secs: 30,
                pacer_config: RatePacerConfig::disabled_for_test(),
                demo_mode: false,
                ..Default::default()
            },
            Arc::new(move |ev| {
                if let Ok(mut g) = ev_sink.lock() {
                    g.push(ev);
                }
            }),
        )
        .await
        .unwrap();

        let port = handle.info.port;
        let host = format!("127.0.0.1:{}", port);
        let tok = handle.info.auth_token.clone();

        // 最小限の有効 PNG (32x32 IHDR) を生成
        let mut png = vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, // PNG signature
            0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R', // IHDR length & type
        ];
        png.extend_from_slice(&32u32.to_be_bytes());
        png.extend_from_slice(&32u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        let png_b64 = stage_participants::avatar_cache::encode_base64(&png);

        // 1. プレビュー avatar_base64（join_png#<hash>）＋ avatar_revision 付き board_join -> observer 登録 & avatar_needed = true
        let (_, join_res) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "board_join",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "display_name": "Pushラッキー",
                        "client_kind": "mascot",
                        "avatar_base64": png_b64,
                        "avatar_revision": "rev_v1"
                    }
                }
            })),
        )
        .await;
        let join_sc = &join_res["result"]["structuredContent"];
        let sid = join_sc["session_id"].as_str().unwrap().to_string();
        let pid = join_sc["participant_id"].as_str().unwrap().to_string();
        assert_eq!(join_sc["role"], "observer");
        assert_eq!(join_sc["has_avatar_sprites"], true);
        assert_eq!(join_sc["avatar_needed"], true);

        // 2. observer（未承認）中の board_upload_avatar は ERR_FORBIDDEN で拒否
        let (_, unapproved_up) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "board_upload_avatar",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "revision": "rev_v1",
                        "sprites": [{ "emotion": "neutral", "mouth": "closed", "data_base64": png_b64 }]
                    }
                }
            })),
        )
        .await;
        assert_eq!(unapproved_up["result"]["isError"], true);
        assert_eq!(unapproved_up["result"]["structuredContent"]["code"], ERR_FORBIDDEN);

        // 3. 人間承認（can_post + can_relay + tts_enabled）
        {
            let mut reg = registry.lock().unwrap();
            reg.update_permissions(
                &pid,
                stage_participants::ParticipantPermissions {
                    can_read: true,
                    can_post: true,
                    can_relay: true,
                    tts_enabled: true,
                },
            )
            .unwrap();
        }

        // 4. 承認後の board_upload_avatar 成功
        let (_, ok_up) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "board_upload_avatar",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "revision": "rev_v1",
                        "sprites": [
                            { "emotion": "neutral", "mouth": "closed", "data_base64": png_b64 },
                            { "emotion": "happy", "mouth": "open", "data_base64": png_b64 }
                        ]
                    }
                }
            })),
        )
        .await;
        assert_eq!(ok_up["result"]["isError"], false);
        assert_eq!(ok_up["result"]["structuredContent"]["sprite_count"], 2);
        assert_eq!(ok_up["result"]["structuredContent"]["has_avatar_sprites"], true);

        // 5. 承認済みセッション中に別 revision への無断差し替えは ERR_FORBIDDEN で拒否
        let (_, locked_up) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "board_upload_avatar",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "revision": "rev_v2_tamper",
                        "sprites": [{ "emotion": "neutral", "mouth": "closed", "data_base64": png_b64 }]
                    }
                }
            })),
        )
        .await;
        assert_eq!(locked_up["result"]["isError"], true);
        assert_eq!(locked_up["result"]["structuredContent"]["code"], ERR_FORBIDDEN);

        // 6. 不正 WAV 添付 board_post は ERR_INVALID_REQUEST で拒否
        let bad_wav_b64 = stage_participants::avatar_cache::encode_base64(b"NOT_A_WAV_HEADER_1234567890123456789012345678");
        let (_, bad_post) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "thread_id": meta.thread_id,
                        "body": "[happy] 不正音声テスト",
                        "audio_segments": [{ "emotion": "happy", "text": "テスト", "wav_base64": bad_wav_b64 }]
                    }
                }
            })),
        )
        .await;
        assert_eq!(bad_post["result"]["isError"], true);
        assert_eq!(bad_post["result"]["structuredContent"]["code"], ERR_INVALID_REQUEST);

        // 7. 正常な PCM WAV 添付 board_post 成功 & PostAdded イベントに pushed_audio が届く
        let mut wav = Vec::with_capacity(44 + 4800);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36u32 + 4800).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&24_000u32.to_le_bytes());
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&4800u32.to_le_bytes());
        wav.resize(44 + 4800, 0);
        let good_wav_b64 = stage_participants::avatar_cache::encode_base64(&wav);

        let (_, ok_post) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "thread_id": meta.thread_id,
                        "body": "[happy] 持ち込み音声テスト成功！",
                        "audio_segments": [{ "emotion": "happy", "text": "持ち込み音声テスト成功！", "wav_base64": good_wav_b64 }]
                    }
                }
            })),
        )
        .await;
        assert_eq!(ok_post["result"]["isError"], false);

        let has_pushed_audio = events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                McpServerEvent::PostAdded {
                    pushed_audio: Some(segs),
                    ..
                } if segs.len() == 1 && segs[0].emotion == "happy"
            )
        });
        assert!(has_pushed_audio, "PostAdded should carry validated pushed_audio segments");

        handle.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn issue56_multi_thread_membership_read_cursors_leave_thread_and_zero_member_stop() {
        let dir = temp_dir("mcp_issue56");
        let store = ConversationStore::new(dir.clone());
        let t1 = store
            .create_thread("スレッド1", "stage_relay", vec![], HashMap::new(), 6, json!({}))
            .unwrap();
        let t2 = store
            .create_thread("スレッド2", "stage_relay", vec![], HashMap::new(), 6, json!({}))
            .unwrap();
        for i in 1..=2 {
            store
                .append_post(NewPostInput {
                    thread_id: t1.thread_id.clone(),
                    speaker: "p_seed".to_string(),
                    speaker_name: "シード".to_string(),
                    target: None,
                    reply_to_post_id: None,
                    mentions: vec![],
                    body: format!("t1 post {}", i),
                    raw_text: format!("t1 post {}", i),
                    voice_snapshot: json!({}),
                    speech_enabled: false,
                    prefix_decision: "direct".to_string(),
                    detected_first_line: String::new(),
                    round: 1,
                    idempotency_key: None,
                    is_demo: false,
                    source_kind: "direct".to_string(),
                })
                .unwrap();
        }

        let reg = Arc::new(Mutex::new(ParticipantRegistry::new()));
        let membership = Arc::new(Mutex::new(ThreadMembershipStore::new(
            AutoJoinPolicy::LocalAutoJoin,
        )));
        membership.lock().unwrap().ensure_thread_tracked(&t1.thread_id);
        membership.lock().unwrap().ensure_thread_tracked(&t2.thread_id);

        let stopped_threads: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let stopped_clone = Arc::clone(&stopped_threads);
        let t1_sel = t1.thread_id.clone();

        let handle = start_mcp_http_server(
            store.clone(),
            Arc::clone(&reg),
            McpServerConfig {
                preferred_port: 0,
                membership: Some(Arc::clone(&membership)),
                selected_thread_provider: Some(Arc::new(move || Some(t1_sel.clone()))),
                thread_stop_handler: Some(Arc::new(move |tid, reason, _detail| {
                    stopped_clone
                        .lock()
                        .unwrap()
                        .push((tid.to_string(), reason.to_string()));
                })),
                pacer_config: RatePacerConfig {
                    min_interval: Duration::ZERO,
                    window: Duration::from_secs(60),
                    max_per_window: 100,
                },
                ..Default::default()
            },
            Arc::new(|_| {}),
        )
        .await
        .unwrap();

        let port = handle.info.port;
        let host = format!("127.0.0.1:{}", port);
        let tok = handle.auth_token().to_string();

        // 1. A が会場入場 → 選択中の未閉会スレッド t1 へ自動参加（t2 には未参加）
        let (_, join_resp) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "board_join",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "display_name": "エージェントA"
                    }
                }
            })),
        )
        .await;
        let join_data = &join_resp["result"]["structuredContent"];
        let sid = join_data["session_id"].as_str().unwrap().to_string();
        let pid = join_data["participant_id"].as_str().unwrap().to_string();
        assert_eq!(join_data["joined_thread_id"].as_str(), Some(t1.thread_id.as_str()));

        // 投稿権限を承認
        reg.lock()
            .unwrap()
            .update_permissions(
                &pid,
                stage_participants::ParticipantPermissions {
                    can_read: true,
                    can_post: true,
                    can_relay: true,
                    tts_enabled: true,
                },
            )
            .unwrap();

        // 2. t2 未参加のまま自由投稿しようとすると NOT_THREAD_MEMBER で拒否（自動参加しない）
        let (_, bad_post) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "thread_id": t2.thread_id,
                        "body": "未参加投稿"
                    }
                }
            })),
        )
        .await;
        assert_eq!(bad_post["result"]["isError"], true);
        assert_eq!(bad_post["result"]["structuredContent"]["code"], ERR_NOT_THREAD_MEMBER);
        assert!(!membership.lock().unwrap().is_member(&t2.thread_id, &pid));

        // 3. board_join_thread で t2 にも参加 → A は t1 と t2 の両方に所属
        let (_, join_t2) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "board_join_thread",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "thread_id": t2.thread_id
                    }
                }
            })),
        )
        .await;
        assert_eq!(join_t2["result"]["isError"], false);
        assert!(membership.lock().unwrap().is_member(&t1.thread_id, &pid));
        assert!(membership.lock().unwrap().is_member(&t2.thread_id, &pid));

        // 4. t1 を読んでも t2 の既読位置は変わらない
        let (_, read_t1) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "board_read_thread",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "thread_id": t1.thread_id
                    }
                }
            })),
        )
        .await;
        assert_eq!(read_t1["result"]["structuredContent"]["read_cursor"], 2);
        assert_eq!(membership.lock().unwrap().read_cursor(&pid, &t1.thread_id), 2);
        assert_eq!(membership.lock().unwrap().read_cursor(&pid, &t2.thread_id), 0);

        // 5. t1 から board_leave_thread で退出（A が最後の1人）→ t1 だけ停止通知され、会場セッションと t2 所属は維持
        let (_, leave_t1) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "board_leave_thread",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "thread_id": t1.thread_id
                    }
                }
            })),
        )
        .await;
        assert_eq!(leave_t1["result"]["isError"], false);
        assert!(reg.lock().unwrap().get_by_session(&sid).is_some(), "venue session must stay alive");
        assert!(!membership.lock().unwrap().is_member(&t1.thread_id, &pid));
        assert!(membership.lock().unwrap().is_member(&t2.thread_id, &pid));
        assert_eq!(
            stopped_threads.lock().unwrap().as_slice(),
            &[(t1.thread_id.clone(), "thread_empty".to_string())]
        );

        // 6. t2 へはそのまま投稿できる
        let (_, ok_t2_post) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "board_post",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid,
                        "thread_id": t2.thread_id,
                        "body": "スレッド2にはそのまま発言できる"
                    }
                }
            })),
        )
        .await;
        assert_eq!(ok_t2_post["result"]["isError"], false);

        // 7. 会場全体の board_leave でセッションと t2 の所属も解除される
        let (_, leave_venue) = raw_http_call(
            port,
            "POST",
            "/mcp",
            &host,
            None,
            Some(&tok),
            Some(&json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "board_leave",
                    "arguments": {
                        "stage_protocol_version": "0.2",
                        "session_id": sid
                    }
                }
            })),
        )
        .await;
        assert_eq!(leave_venue["result"]["isError"], false);
        assert!(reg.lock().unwrap().get_by_session(&sid).is_none());
        assert!(!membership.lock().unwrap().is_member(&t2.thread_id, &pid));

        handle.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
