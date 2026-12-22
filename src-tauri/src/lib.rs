use serde::{Deserialize, Serialize};
use serde_json::json;
use stage_audio::{
    SpeechConfig, SpeechEnqueueRequest, SpeechOrchestrator, SpeechProgressStage,
    SpeechRuntimeStatus, SpeechTimeouts, SpeechUiEvent,
};
use stage_core::export_html::{export_thread_to_html_file, ExportHtmlSummary};
use stage_core::rate_pacer::{ParticipantRatePacer, RatePacerConfig};
use stage_core::stop_reason::StopReason;
use stage_core::store::{
    ConversationStore, NewPostInput, PostRecord, ThreadDetail, ThreadSummary,
};
use stage_core::timeline::{build_replay_timeline, ParticipantVisualMeta, ReplayTimeline};
use stage_core::{
    default_adapters_path, default_avatar_cache_dir, default_exports_dir, default_mcp_info_path,
    default_threads_dir, DEFAULT_MAX_ROUNDS,
};
use stage_mcp::server::{
    start_mcp_http_server, McpPublicStatus, McpServerConfig, McpServerEvent, McpServerHandle,
};
use stage_mcp::DEFAULT_MCP_PORT;
use stage_participants::adapter::{
    AdapterStore, MascotAdapterPublicInfo, MascotMcpAdapter, MascotMcpAdapterConfig,
    ParticipantAdapter, RenderedMascotSpeech, MAX_RENDER_DURATION_SECS,
};
use stage_participants::avatar_cache::{AvatarCacheStore, AvatarSpriteDataUrl};
use stage_participants::manifest_import::{parse_stage_manifest_json, ImportedStageManifest};
use stage_participants::relay::{RelayCoordinator, RelayEvent, RelayRuntimeStatus};
use stage_participants::{
    Participant, ParticipantManifest, ParticipantPermissions, ParticipantRegistry, PresenceState,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};
use tokio::sync::{watch, Semaphore};

pub struct AppState {
    pub store: ConversationStore,
    pub registry: Arc<Mutex<ParticipantRegistry>>,
    pub adapters: Arc<Mutex<AdapterStore>>,
    pub avatar_cache: AvatarCacheStore,
    pub render_speech_limiter: Arc<Semaphore>,
    pub render_pacer: Arc<Mutex<ParticipantRatePacer>>,
    pub speech_config: Arc<Mutex<SpeechConfig>>,
    pub audio: Arc<SpeechOrchestrator>,
    pub relay: Arc<RelayCoordinator>,
    pub mcp_handle: Arc<Mutex<Option<McpServerHandle>>>,
    pub demo_stop_tx: Arc<Mutex<Option<watch::Sender<bool>>>>,
    pub active_demo_thread_id: Arc<Mutex<Option<String>>>,
}

#[derive(Serialize)]
pub struct InitialStateResponse {
    pub data_dir: String,
    pub threads: Vec<ThreadSummary>,
    pub participants: Vec<Participant>,
    pub speech_config: SpeechConfig,
    pub speech_status: SpeechRuntimeStatus,
    pub relay_status: RelayRuntimeStatus,
    pub mcp_status: Option<McpPublicStatus>,
    pub mascot_adapters: Vec<MascotAdapterPublicInfo>,
    pub demo_running: bool,
}

#[derive(Deserialize)]
pub struct SubmitPostPayload {
    pub thread_id: String,
    pub speaker_id: String,
    pub body: String,
    #[serde(default)]
    pub reply_to_post_id: Option<String>,
    #[serde(default)]
    pub mentions: Vec<String>,
}

#[derive(Deserialize)]
pub struct ReportSpeechResultPayload {
    pub speech_id: String,
    pub status: String,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Deserialize)]
pub struct UpdatePermissionsPayload {
    pub participant_id: String,
    pub permissions: ParticipantPermissions,
    #[serde(default)]
    pub thread_id: Option<String>,
}

#[derive(Deserialize)]
pub struct RegisterMascotAdapterPayload {
    pub display_name: String,
    pub endpoint_url: String,
    pub auth_token: String,
    #[serde(default)]
    pub tool_prefix: String,
    #[serde(default = "default_voice_mio")]
    pub voice_id: String,
    #[serde(default = "default_accent_color")]
    pub accent_color: String,
    #[serde(default)]
    pub persist_token: bool,
}

fn default_voice_mio() -> String {
    "mio".to_string()
}

fn default_accent_color() -> String {
    "#7c3aed".to_string()
}

#[derive(Deserialize)]
pub struct StartRelayPayload {
    pub thread_id: String,
    pub topic: String,
    pub first_speaker_id: String,
    pub max_rounds: u32,
}

fn enqueue_post_speech(
    speech_config: &Arc<Mutex<SpeechConfig>>,
    audio: &Arc<SpeechOrchestrator>,
    post: &PostRecord,
    participant: &Participant,
) {
    let speech_enabled = speech_config
        .lock()
        .map(|cfg| cfg.is_enabled_for(&participant.participant_id, participant.permissions.tts_enabled))
        .unwrap_or(participant.permissions.tts_enabled);

    let _ = audio.enqueue(SpeechEnqueueRequest {
        thread_id: post.thread_id.clone(),
        post_id: post.post_id.clone(),
        res_no: post.res_no,
        speaker: post.speaker.clone(),
        speaker_name: post.speaker_name.clone(),
        engine: if participant.manifest.voice_engine.is_empty() {
            "chibi-tts".to_string()
        } else {
            participant.manifest.voice_engine.clone()
        },
        voice_id: if participant.manifest.voice_id.is_empty() {
            "mio".to_string()
        } else {
            participant.manifest.voice_id.clone()
        },
        raw_body: post.body.clone(),
        speech_enabled,
    });
}

fn post_and_enqueue(
    app: &AppHandle,
    store: &ConversationStore,
    registry: &Arc<Mutex<ParticipantRegistry>>,
    speech_config: &Arc<Mutex<SpeechConfig>>,
    audio: &Arc<SpeechOrchestrator>,
    payload: SubmitPostPayload,
    round: u32,
    is_demo: bool,
    source_kind: &str,
) -> Result<PostRecord, String> {
    let participant = {
        let reg = registry
            .lock()
            .map_err(|_| "registry lock poisoned".to_string())?;
        reg.get(&payload.speaker_id)
            .cloned()
            .ok_or_else(|| format!("参加者が見つかりません: {}", payload.speaker_id))?
    };

    if !participant.permissions.can_post {
        return Err(format!(
            "POST_APPROVAL_REQUIRED: {} には投稿権限がありません（can_post=false）",
            participant.display_name
        ));
    }

    let speech_enabled = {
        let cfg = speech_config
            .lock()
            .map_err(|_| "speech_config lock poisoned".to_string())?;
        cfg.is_enabled_for(&participant.participant_id, participant.permissions.tts_enabled)
    };

    let voice_snapshot = json!({
        "engine": participant.manifest.voice_engine,
        "voice_id": participant.manifest.voice_id,
    });

    let post = store.append_post(NewPostInput {
        thread_id: payload.thread_id.clone(),
        speaker: participant.participant_id.clone(),
        speaker_name: participant.display_name.clone(),
        target: payload.mentions.first().cloned(),
        reply_to_post_id: payload.reply_to_post_id,
        mentions: payload.mentions,
        body: payload.body.clone(),
        raw_text: payload.body,
        voice_snapshot,
        speech_enabled,
        prefix_decision: "direct_post".to_string(),
        detected_first_line: String::new(),
        round,
        idempotency_key: None,
        is_demo,
        source_kind: source_kind.to_string(),
    })?;

    let _ = app.emit("stage:post_added", &post);
    enqueue_post_speech(speech_config, audio, &post, &participant);
    Ok(post)
}

#[tauri::command]
fn get_initial_state(state: State<'_, AppState>) -> Result<InitialStateResponse, String> {
    let active_tid = state
        .relay
        .status()
        .thread_id
        .or_else(|| state.active_demo_thread_id.lock().ok().and_then(|g| g.clone()));
    let demo_running = state
        .active_demo_thread_id
        .lock()
        .ok()
        .map(|g| g.is_some())
        .unwrap_or(false);
    let threads = state.store.list_threads(active_tid.as_deref());
    let participants = state
        .registry
        .lock()
        .map_err(|_| "registry lock poisoned".to_string())?
        .list();
    let speech_config = state
        .speech_config
        .lock()
        .map_err(|_| "speech_config lock poisoned".to_string())?
        .clone();
    let speech_status = state.audio.status();
    let relay_status = state.relay.status();
    let mcp_status = state
        .mcp_handle
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|h| h.public_status()));
    let mascot_adapters = state
        .adapters
        .lock()
        .map(|a| a.list_mascot_public_info())
        .unwrap_or_default();
    Ok(InitialStateResponse {
        data_dir: state.store.root_dir().to_string_lossy().to_string(),
        threads,
        participants,
        speech_config,
        speech_status,
        relay_status,
        mcp_status,
        mascot_adapters,
        demo_running,
    })
}

#[tauri::command]
fn get_mcp_status(state: State<'_, AppState>) -> Option<McpPublicStatus> {
    state
        .mcp_handle
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|h| h.public_status()))
}

#[tauri::command]
fn get_mcp_token_for_copy(state: State<'_, AppState>) -> Result<String, String> {
    let guard = state
        .mcp_handle
        .lock()
        .map_err(|_| "mcp_handle lock poisoned".to_string())?;
    let Some(ref handle) = *guard else {
        return Err("MCP サーバーが起動していません".to_string());
    };
    Ok(handle.auth_token().to_string())
}

#[tauri::command]
async fn register_mascot_adapter(
    app: AppHandle,
    state: State<'_, AppState>,
    payload: RegisterMascotAdapterPayload,
) -> Result<MascotAdapterPublicInfo, String> {
    let manifest = ParticipantManifest {
        avatar_label: payload
            .display_name
            .trim()
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "M".to_string()),
        accent_color: payload.accent_color.clone(),
        voice_id: payload.voice_id.clone(),
        voice_engine: "chibi-tts".to_string(),
        role_tagline: format!("マスコット MCP 参加者 ({})", payload.tool_prefix),
        emotions: vec![
            "neutral".to_string(),
            "happy".to_string(),
            "serious".to_string(),
            "gentle".to_string(),
        ],
        ..ParticipantManifest::default()
    };

    // 先にエンドポイント・トークン検証と疎通テスト（＋tool_prefix・公開ツール自動検出）を実施
    let probe_cfg = MascotMcpAdapterConfig {
        participant_id: "probe".to_string(),
        display_name: payload.display_name.clone(),
        endpoint_url: payload.endpoint_url.clone(),
        auth_token: payload.auth_token.clone(),
        tool_prefix: payload.tool_prefix.clone(),
        voice_id: payload.voice_id.clone(),
        accent_color: payload.accent_color.clone(),
        persist_token: payload.persist_token,
        supports_stage_profile: false,
        supports_render_voice: false,
        avatar_revision: None,
    };
    let probe_adapter = MascotMcpAdapter::new(probe_cfg)?;
    let (resolved_prefix, detected_tools) = probe_adapter
        .health_check()
        .await
        .map_err(|e| format!("マスコット MCP 接続テストに失敗しました: {}", e))?;

    let supports_stage_profile = detected_tools
        .iter()
        .any(|t| t == &format!("{}_get_stage_profile", resolved_prefix));
    let supports_render_voice = detected_tools
        .iter()
        .any(|t| t == &format!("{}_render_speech", resolved_prefix));

    let mut manifest = manifest;
    manifest.role_tagline = format!("マスコット MCP 参加者 ({})", resolved_prefix);
    manifest.supports_render_voice = supports_render_voice;
    if supports_render_voice {
        manifest.voice_engine = "mascot_render".to_string();
        manifest.capabilities.push("render_voice".to_string());
    }
    if supports_stage_profile {
        manifest.capabilities.push("avatar_assets".to_string());
    }

    let participant = {
        let mut reg = state
            .registry
            .lock()
            .map_err(|_| "registry lock poisoned".to_string())?;
        reg.register_mascot_participant(None, &payload.display_name, manifest)
    };

    let mut final_cfg = MascotMcpAdapterConfig {
        participant_id: participant.participant_id.clone(),
        display_name: participant.display_name.clone(),
        endpoint_url: payload.endpoint_url,
        auth_token: payload.auth_token,
        tool_prefix: resolved_prefix,
        voice_id: payload.voice_id,
        accent_color: payload.accent_color,
        persist_token: payload.persist_token,
        supports_stage_profile,
        supports_render_voice,
        avatar_revision: None,
    };
    let mut final_adapter = MascotMcpAdapter::new(final_cfg.clone())?;
    let mut updated_participant = participant.clone();

    // 対応マスコットなら公開プロフィール・立ち絵/口パク画像を自動取得して安全キャッシュへ保存（失敗しても接続は継続）
    if supports_stage_profile {
        if let Ok(prof) = final_adapter.fetch_stage_profile().await {
            let mut cached_rev: Option<String> = None;
            if !prof.avatar_sprites.is_empty() {
                if let Ok(saved) = state.avatar_cache.store_sprites(
                    &participant.participant_id,
                    prof.profile_revision.as_deref(),
                    &prof.avatar_sprites,
                ) {
                    cached_rev = Some(saved.revision);
                }
            }
            if let Ok(mut reg) = state.registry.lock() {
                if let Ok(u) = reg.update_manifest(&participant.participant_id, |m| {
                    if let Some(ref c) = prof.accent_color {
                        m.accent_color = stage_core::timeline::sanitize_hex_color(c, &participant.participant_id);
                    }
                    if let Some(ref tag) = prof.role_tagline {
                        if !tag.trim().is_empty() {
                            m.role_tagline = tag.trim().chars().take(120).collect();
                        }
                    }
                    if let Some(ref rev) = cached_rev {
                        m.avatar_revision = Some(rev.clone());
                        m.has_avatar_sprites = true;
                    }
                    for cap in &prof.capabilities {
                        if !m.capabilities.contains(cap) {
                            m.capabilities.push(cap.clone());
                        }
                    }
                }) {
                    updated_participant = u;
                }
            }
            final_cfg.avatar_revision = cached_rev;
            final_adapter = MascotMcpAdapter::new(final_cfg.clone())?;
        }
    }

    let public_info = final_cfg.to_public_info();

    {
        let mut adp = state
            .adapters
            .lock()
            .map_err(|_| "adapters lock poisoned".to_string())?;
        adp.insert(
            participant.participant_id.clone(),
            ParticipantAdapter::MascotMcp(final_adapter),
        );
        let _ = adp.save_persisted_adapters(&default_adapters_path());
    }

    if let Ok(mut scfg) = state.speech_config.lock() {
        scfg.participants
            .insert(participant.participant_id.clone(), participant.permissions.tts_enabled);
    }

    let _ = app.emit("stage:participant_updated", &updated_participant);
    let _ = app.emit(
        "stage:mascot_adapters_updated",
        state
            .adapters
            .lock()
            .map(|a| a.list_mascot_public_info())
            .unwrap_or_default(),
    );

    Ok(public_info)
}

#[tauri::command]
fn remove_mascot_adapter(
    app: AppHandle,
    state: State<'_, AppState>,
    participant_id: String,
) -> Result<(), String> {
    state.avatar_cache.remove_participant_cache(&participant_id);
    if let Ok(mut adp) = state.adapters.lock() {
        adp.remove(&participant_id);
        let _ = adp.save_persisted_adapters(&default_adapters_path());
    }
    if let Ok(mut reg) = state.registry.lock() {
        reg.remove_participant(&participant_id);
    }
    let participants = state
        .registry
        .lock()
        .map(|r| r.list())
        .unwrap_or_default();
    let _ = app.emit("stage:participants_replaced", &participants);
    let _ = app.emit(
        "stage:mascot_adapters_updated",
        state
            .adapters
            .lock()
            .map(|a| a.list_mascot_public_info())
            .unwrap_or_default(),
    );
    Ok(())
}

#[tauri::command]
fn parse_stage_manifest_text(raw_json: String) -> Result<ImportedStageManifest, String> {
    parse_stage_manifest_json(&raw_json)
}

#[tauri::command]
async fn refresh_mascot_profile(
    app: AppHandle,
    state: State<'_, AppState>,
    participant_id: String,
) -> Result<Participant, String> {
    let adapter = {
        let adp = state
            .adapters
            .lock()
            .map_err(|_| "adapters lock poisoned".to_string())?;
        match adp.get(&participant_id) {
            Some(ParticipantAdapter::MascotMcp(m)) => m,
            _ => return Err("対象のマスコット接続が見つかりません".to_string()),
        }
    };

    let (resolved_prefix, detected_tools) = adapter
        .health_check()
        .await
        .map_err(|e| format!("マスコット疎通確認に失敗しました: {}", e))?;

    let supports_stage_profile = detected_tools
        .iter()
        .any(|t| t == &format!("{}_get_stage_profile", resolved_prefix));
    let supports_render_voice = detected_tools
        .iter()
        .any(|t| t == &format!("{}_render_speech", resolved_prefix));

    let mut new_cfg = adapter.config.clone();
    new_cfg.tool_prefix = resolved_prefix;
    new_cfg.supports_stage_profile = supports_stage_profile;
    new_cfg.supports_render_voice = supports_render_voice;

    let refreshed_adapter = MascotMcpAdapter::new(new_cfg.clone())?;
    let mut cached_rev = new_cfg.avatar_revision.clone();
    let mut profile_opt = None;

    if supports_stage_profile {
        let prof = refreshed_adapter
            .fetch_stage_profile()
            .await
            .map_err(|e| format!("公開プロフィールの再取得に失敗しました: {}", e))?;
        if !prof.avatar_sprites.is_empty() {
            let saved = state.avatar_cache.store_sprites(
                &participant_id,
                prof.profile_revision.as_deref(),
                &prof.avatar_sprites,
            )?;
            cached_rev = Some(saved.revision);
        }
        profile_opt = Some(prof);
    }

    new_cfg.avatar_revision = cached_rev.clone();
    let final_adapter = MascotMcpAdapter::new(new_cfg)?;
    {
        let mut adp = state
            .adapters
            .lock()
            .map_err(|_| "adapters lock poisoned".to_string())?;
        adp.insert(
            participant_id.clone(),
            ParticipantAdapter::MascotMcp(final_adapter),
        );
        let _ = adp.save_persisted_adapters(&default_adapters_path());
    }

    let updated = {
        let mut reg = state
            .registry
            .lock()
            .map_err(|_| "registry lock poisoned".to_string())?;
        reg.update_manifest(&participant_id, |m| {
            m.supports_render_voice = supports_render_voice;
            if supports_render_voice {
                m.voice_engine = "mascot_render".to_string();
            }
            if let Some(ref rev) = cached_rev {
                m.avatar_revision = Some(rev.clone());
                m.has_avatar_sprites = true;
            }
            if let Some(ref prof) = profile_opt {
                if let Some(ref c) = prof.accent_color {
                    m.accent_color = stage_core::timeline::sanitize_hex_color(c, &participant_id);
                }
                if let Some(ref tag) = prof.role_tagline {
                    if !tag.trim().is_empty() {
                        m.role_tagline = tag.trim().chars().take(120).collect();
                    }
                }
                for cap in &prof.capabilities {
                    if !m.capabilities.contains(cap) {
                        m.capabilities.push(cap.clone());
                    }
                }
            }
        })?
    };

    let _ = app.emit("stage:participant_updated", &updated);
    let _ = app.emit(
        "stage:mascot_adapters_updated",
        state
            .adapters
            .lock()
            .map(|a| a.list_mascot_public_info())
            .unwrap_or_default(),
    );
    Ok(updated)
}

#[tauri::command]
fn get_participant_avatars(
    state: State<'_, AppState>,
    participant_id: String,
) -> Result<Vec<AvatarSpriteDataUrl>, String> {
    state.avatar_cache.load_sprite_data_urls(&participant_id)
}

#[tauri::command]
async fn render_mascot_speech(
    state: State<'_, AppState>,
    participant_id: String,
    text: String,
    emotion: Option<String>,
) -> Result<RenderedMascotSpeech, String> {
    let adapter = {
        let adp = state
            .adapters
            .lock()
            .map_err(|_| "adapters lock poisoned".to_string())?;
        match adp.get(&participant_id) {
            Some(ParticipantAdapter::MascotMcp(m)) if m.config.supports_render_voice => m,
            _ => {
                return Err(
                    "この参加者は render_speech に対応していないため chibi-tts へフォールバックします"
                        .to_string(),
                )
            }
        }
    };

    let rate_cfg = RatePacerConfig {
        min_interval: Duration::from_millis(500),
        window: Duration::from_secs(60),
        max_per_window: 20,
    };
    adapter
        .render_speech(
            &text,
            emotion.as_deref().unwrap_or("neutral"),
            MAX_RENDER_DURATION_SECS,
            &state.render_speech_limiter,
            &state.render_pacer,
            rate_cfg,
        )
        .await
}

#[tauri::command]
fn start_relay_conversation(
    state: State<'_, AppState>,
    payload: StartRelayPayload,
) -> Result<(), String> {
    state.relay.start_relay(
        payload.thread_id,
        payload.topic,
        payload.first_speaker_id,
        payload.max_rounds,
        |fut| {
            tauri::async_runtime::spawn(fut);
        },
    )
}

#[tauri::command]
fn list_threads(state: State<'_, AppState>) -> Vec<ThreadSummary> {
    let active_tid = state
        .relay
        .status()
        .thread_id
        .or_else(|| state.active_demo_thread_id.lock().ok().and_then(|g| g.clone()));
    state.store.list_threads(active_tid.as_deref())
}

#[tauri::command]
fn load_thread(state: State<'_, AppState>, thread_id: String) -> Result<ThreadDetail, String> {
    state.store.load_thread(&thread_id)
}

fn collect_participant_visual_meta(
    registry: &Arc<Mutex<ParticipantRegistry>>,
) -> HashMap<String, ParticipantVisualMeta> {
    let mut map = HashMap::new();
    if let Ok(reg) = registry.lock() {
        for p in reg.list() {
            map.insert(
                p.participant_id.clone(),
                ParticipantVisualMeta {
                    accent_color: p.manifest.accent_color.clone(),
                    voice_id: p.manifest.voice_id.clone(),
                    avatar_label: p.manifest.avatar_label.clone(),
                },
            );
        }
    }
    map
}

#[tauri::command]
fn get_replay_timeline(
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<ReplayTimeline, String> {
    let detail = state.store.load_thread(&thread_id)?;
    let visual_meta = collect_participant_visual_meta(&state.registry);
    Ok(build_replay_timeline(&detail, &visual_meta))
}

#[tauri::command]
fn export_thread_html(
    app: AppHandle,
    state: State<'_, AppState>,
    thread_id: String,
) -> Result<ExportHtmlSummary, String> {
    let visual_meta = collect_participant_visual_meta(&state.registry);
    let target_dir = app
        .path()
        .download_dir()
        .unwrap_or_else(|_| default_exports_dir());
    export_thread_to_html_file(&state.store, &target_dir, &thread_id, &visual_meta)
}

#[tauri::command]
fn create_thread(
    app: AppHandle,
    state: State<'_, AppState>,
    topic: String,
    mode: Option<String>,
    max_rounds: Option<u32>,
) -> Result<ThreadDetail, String> {
    let participants = state
        .registry
        .lock()
        .map_err(|_| "registry lock poisoned".to_string())?
        .list();
    let participant_ids: Vec<String> = participants
        .iter()
        .map(|p| p.participant_id.clone())
        .collect();
    let mut display_names = HashMap::new();
    for p in &participants {
        display_names.insert(p.participant_id.clone(), p.display_name.clone());
    }
    let speech_cfg = state
        .speech_config
        .lock()
        .map_err(|_| "speech_config lock poisoned".to_string())?
        .clone();

    let meta = state.store.create_thread(
        &topic,
        mode.as_deref().unwrap_or("stage_relay"),
        participant_ids,
        display_names,
        max_rounds.unwrap_or(DEFAULT_MAX_ROUNDS),
        serde_json::to_value(&speech_cfg).unwrap_or_else(|_| json!({})),
    )?;

    for p in &participants {
        let _ = state.store.append_presence(
            &meta.thread_id,
            &p.participant_id,
            &p.display_name,
            "joined",
            p.presence.as_str(),
        );
    }

    let detail = state.store.load_thread(&meta.thread_id)?;
    let _ = app.emit("stage:thread_created", &detail.meta);
    Ok(detail)
}

#[tauri::command]
fn submit_post(
    app: AppHandle,
    state: State<'_, AppState>,
    payload: SubmitPostPayload,
) -> Result<PostRecord, String> {
    post_and_enqueue(
        &app,
        &state.store,
        &state.registry,
        &state.speech_config,
        &state.audio,
        payload,
        1,
        false,
        "direct",
    )
}

#[tauri::command]
fn start_demo_dialogue(
    app: AppHandle,
    state: State<'_, AppState>,
    thread_id: String,
    topic: String,
) -> Result<(), String> {
    if state.relay.is_running() {
        return Err("リレー会話が進行中です。停止してから実行してください。".to_string());
    }
    {
        let mut active = state
            .active_demo_thread_id
            .lock()
            .map_err(|_| "active_demo lock poisoned".to_string())?;
        if active.is_some() {
            return Err("デモ掛け合いが進行中です。停止してから実行してください。".to_string());
        }
        *active = Some(thread_id.clone());
    }

    let (stop_tx, mut stop_rx) = watch::channel(false);
    if let Ok(mut slot) = state.demo_stop_tx.lock() {
        *slot = Some(stop_tx);
    }
    let _ = app.emit(
        "stage:demo_state",
        json!({ "running": true, "thread_id": thread_id }),
    );

    let store = state.store.clone();
    let registry = Arc::clone(&state.registry);
    let speech_config = Arc::clone(&state.speech_config);
    let audio = Arc::clone(&state.audio);
    let active_demo = Arc::clone(&state.active_demo_thread_id);
    let stop_slot = Arc::clone(&state.demo_stop_tx);
    let app_clone = app.clone();

    let safe_topic = if topic.trim().is_empty() {
        "AI on Stage 独立版の最初の一歩".to_string()
    } else {
        topic.trim().to_string()
    };

    tauri::async_runtime::spawn(async move {
        let lines: Vec<(&str, &str, String, u32)> = vec![
            (
                "p_mio",
                "p_yamato",
                format!(
                    "[happy] やっほーヤマト！今日のお題は「{}」だね。独立した新しい舞台、いよいよ動き出したよ！",
                    safe_topic
                ),
                1,
            ),
            (
                "p_yamato",
                "p_mio",
                "[gentle] おう、ミオ。すべての発言が JSONL の正本に残って、しかも chibi-tts でローカル読み上げまで一貫して動くのは気持ちいいな。".to_string(),
                1,
            ),
            (
                "p_mio",
                "p_yamato",
                "[happy] もし読み上げに失敗しても会話も表示も止まらずに理由だけ残して次へ進むし、停止ボタンでいつでもピタッと止められるんだよね。".to_string(),
                2,
            ),
            (
                "p_yamato",
                "p_mio",
                "[serious] ああ。掲示板 MCP サーバーもマスコットリレーも動いて、いよいよ仲間たちを迎えられる舞台になってきたな！".to_string(),
                2,
            ),
        ];

        let mut last_post_id: Option<String> = None;
        let mut stopped_by_human = false;

        for (idx, (speaker, target, body, round)) in lines.into_iter().enumerate() {
            if *stop_rx.borrow() {
                stopped_by_human = true;
                break;
            }
            if idx > 0 {
                tokio::select! {
                    biased;
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            stopped_by_human = true;
                            break;
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(900)) => {}
                }
            }
            if *stop_rx.borrow() {
                stopped_by_human = true;
                break;
            }

            let res = post_and_enqueue(
                &app_clone,
                &store,
                &registry,
                &speech_config,
                &audio,
                SubmitPostPayload {
                    thread_id: thread_id.clone(),
                    speaker_id: speaker.to_string(),
                    body,
                    reply_to_post_id: last_post_id.clone(),
                    mentions: vec![target.to_string()],
                },
                round,
                true,
                "local_demo",
            );
            match res {
                Ok(post) => {
                    last_post_id = Some(post.post_id);
                }
                Err(_) => break,
            }
        }

        if stopped_by_human {
            if let Ok(rec) = store.append_stopped(
                &thread_id,
                StopReason::HumanStop,
                Some("user_stopped"),
                false,
                "停止ボタンによりデモ掛け合いを停止しました",
                1,
            ) {
                let _ = app_clone.emit("stage:stopped", &rec);
            }
        }

        if let Ok(mut active) = active_demo.lock() {
            *active = None;
        }
        if let Ok(mut slot) = stop_slot.lock() {
            *slot = None;
        }
        let _ = app_clone.emit(
            "stage:demo_state",
            json!({ "running": false, "thread_id": thread_id }),
        );
    });

    Ok(())
}

#[tauri::command]
fn stop_stage(
    app: AppHandle,
    state: State<'_, AppState>,
    thread_id: Option<String>,
) -> Result<usize, String> {
    let relay_stopped = state.relay.request_stop();
    if let Ok(guard) = state.demo_stop_tx.lock() {
        if let Some(ref tx) = *guard {
            let _ = tx.send(true);
        }
    }
    let cancelled = state
        .audio
        .cancel_all("停止ボタンにより読み上げをキャンセルしました");

    if let Some(tid) = thread_id {
        if !tid.trim().is_empty() && (cancelled > 0 || relay_stopped) {
            let msg = if relay_stopped && cancelled > 0 {
                format!(
                    "リレー会話の停止要求と読み上げ {} 件のキャンセルを実行しました",
                    cancelled
                )
            } else if relay_stopped {
                "リレー会話の停止を要求しました".to_string()
            } else {
                format!("読み上げ {} 件を即座にキャンセルしました", cancelled)
            };
            let _ = app.emit("stage:notice", json!({ "thread_id": tid, "message": msg }));
        }
    }
    Ok(cancelled)
}

#[tauri::command]
fn update_speech_config(
    app: AppHandle,
    state: State<'_, AppState>,
    config: SpeechConfig,
) -> Result<SpeechConfig, String> {
    {
        let mut cfg = state
            .speech_config
            .lock()
            .map_err(|_| "speech_config lock poisoned".to_string())?;
        *cfg = config.clone();
    }
    let _ = app.emit("stage:speech_config_updated", &config);
    Ok(config)
}

#[tauri::command]
fn update_participant_permissions(
    app: AppHandle,
    state: State<'_, AppState>,
    payload: UpdatePermissionsPayload,
) -> Result<Participant, String> {
    let updated = {
        let mut reg = state
            .registry
            .lock()
            .map_err(|_| "registry lock poisoned".to_string())?;
        reg.update_permissions(&payload.participant_id, payload.permissions)?
    };
    if let Ok(mut cfg) = state.speech_config.lock() {
        cfg.participants
            .insert(updated.participant_id.clone(), updated.permissions.tts_enabled);
    }
    if let Some(ref tid) = payload.thread_id {
        if !tid.trim().is_empty() {
            let _ = state.store.append_permission_change(
                tid,
                &updated.participant_id,
                "human",
                serde_json::to_value(updated.permissions).unwrap_or_else(|_| json!({})),
            );
        }
    }
    let _ = app.emit("stage:participant_updated", &updated);
    Ok(updated)
}

#[tauri::command]
fn report_speech_progress(
    state: State<'_, AppState>,
    speech_id: String,
    stage: SpeechProgressStage,
) -> bool {
    state.audio.report_progress(&speech_id, stage)
}

#[tauri::command]
fn report_speech_result(
    state: State<'_, AppState>,
    payload: ReportSpeechResultPayload,
) -> bool {
    state.audio.report_result(
        &payload.speech_id,
        payload.status,
        payload.duration_ms,
        payload.reason,
    )
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .setup(|app| {
            let store = ConversationStore::new(default_threads_dir());
            let avatar_cache = AvatarCacheStore::new(default_avatar_cache_dir());
            let mut reg_init = ParticipantRegistry::with_m1_default_duo();
            let mut adp_init = AdapterStore::with_m1_demo_duo();

            // ユーザーが明示的にローカル保存したマスコット接続（persist_token=true）を復元
            for cfg in AdapterStore::load_persisted_configs(&default_adapters_path()) {
                if let Ok(adapter) = MascotMcpAdapter::new(cfg.clone()) {
                    let cached_manifest = avatar_cache
                        .load_manifest(&cfg.participant_id)
                        .ok()
                        .flatten();
                    let manifest = ParticipantManifest {
                        avatar_label: cfg
                            .display_name
                            .chars()
                            .next()
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "M".to_string()),
                        accent_color: cfg.accent_color.clone(),
                        voice_id: cfg.voice_id.clone(),
                        voice_engine: if cfg.supports_render_voice {
                            "mascot_render".to_string()
                        } else {
                            "chibi-tts".to_string()
                        },
                        role_tagline: format!("マスコット MCP 参加者 ({})", cfg.tool_prefix),
                        emotions: vec![
                            "neutral".to_string(),
                            "happy".to_string(),
                            "serious".to_string(),
                        ],
                        avatar_revision: cached_manifest.as_ref().map(|m| m.revision.clone()),
                        has_avatar_sprites: cached_manifest
                            .as_ref()
                            .map(|m| !m.sprites.is_empty())
                            .unwrap_or(false),
                        supports_render_voice: cfg.supports_render_voice,
                        ..ParticipantManifest::default()
                    };
                    let p = reg_init.register_mascot_participant(
                        Some(&cfg.participant_id),
                        &cfg.display_name,
                        manifest,
                    );
                    adp_init.insert(p.participant_id, ParticipantAdapter::MascotMcp(adapter));
                }
            }

            let registry = Arc::new(Mutex::new(reg_init));
            let adapters = Arc::new(Mutex::new(adp_init));

            let mut init_speech_cfg = SpeechConfig::default();
            if let Ok(reg) = registry.lock() {
                for p in reg.list() {
                    init_speech_cfg
                        .participants
                        .insert(p.participant_id, p.permissions.tts_enabled);
                }
            }
            let speech_config = Arc::new(Mutex::new(init_speech_cfg));
            let reg_for_emit = Arc::clone(&registry);
            let handle = app.handle().clone();

            let audio = SpeechOrchestrator::new(
                store.clone(),
                SpeechTimeouts::default(),
                Arc::new(move |ev: SpeechUiEvent| match ev {
                    SpeechUiEvent::Dispatch(d) => {
                        if let Ok(mut reg) = reg_for_emit.lock() {
                            if let Ok(updated) =
                                reg.update_presence(&d.speaker, PresenceState::Speaking)
                            {
                                let _ = handle.emit("stage:participant_updated", &updated);
                            }
                        }
                        let _ = handle.emit("stage:speech_dispatch", &d);
                    }
                    SpeechUiEvent::Cancel(c) => {
                        let _ = handle.emit("stage:speech_cancel", &c);
                    }
                    SpeechUiEvent::Status(s) => {
                        if s.speaking_speaker.is_none() {
                            if let Ok(mut reg) = reg_for_emit.lock() {
                                let ids: Vec<String> = reg
                                    .list()
                                    .into_iter()
                                    .filter(|p| p.presence == PresenceState::Speaking)
                                    .map(|p| p.participant_id)
                                    .collect();
                                for id in ids {
                                    if let Ok(u) = reg.update_presence(&id, PresenceState::Online) {
                                        let _ = handle.emit("stage:participant_updated", &u);
                                    }
                                }
                            }
                        }
                        let _ = handle.emit("stage:speech_status", &s);
                    }
                    SpeechUiEvent::Result(r) => {
                        let _ = handle.emit("stage:speech_result", &r);
                    }
                }),
            );
            tauri::async_runtime::spawn(Arc::clone(&audio).run_worker_loop());

            // 動的リレー調停コア（M3）
            let relay_app = app.handle().clone();
            let relay_speech_cfg = Arc::clone(&speech_config);
            let relay_audio = Arc::clone(&audio);
            let relay = RelayCoordinator::new(
                store.clone(),
                Arc::clone(&registry),
                Arc::clone(&adapters),
                RatePacerConfig::production(),
                Arc::new(move |ev: RelayEvent| match ev {
                    RelayEvent::Status(s) => {
                        let _ = relay_app.emit("stage:relay_status", &s);
                    }
                    RelayEvent::PostAdded { post, participant } => {
                        let _ = relay_app.emit("stage:post_added", &post);
                        enqueue_post_speech(&relay_speech_cfg, &relay_audio, &post, &participant);
                    }
                    RelayEvent::Stopped(rec) => {
                        let _ = relay_app.emit("stage:stopped", &rec);
                    }
                }),
            );

            // 127.0.0.1 限定 掲示板 MCP HTTP サーバー（M2）
            let mcp_app = app.handle().clone();
            let mcp_speech_cfg = Arc::clone(&speech_config);
            let mcp_audio = Arc::clone(&audio);
            let mcp_started = tauri::async_runtime::block_on(start_mcp_http_server(
                store.clone(),
                Arc::clone(&registry),
                McpServerConfig {
                    preferred_port: DEFAULT_MCP_PORT,
                    info_file_path: Some(default_mcp_info_path()),
                    presence_ttl_secs: 30,
                    pacer_config: RatePacerConfig::production(),
                },
                Arc::new(move |ev: McpServerEvent| match ev {
                    McpServerEvent::ParticipantUpdated(p) => {
                        let _ = mcp_app.emit("stage:participant_updated", &p);
                    }
                    McpServerEvent::PostAdded { post, participant } => {
                        let _ = mcp_app.emit("stage:post_added", &post);
                        enqueue_post_speech(&mcp_speech_cfg, &mcp_audio, &post, &participant);
                    }
                    McpServerEvent::PostApprovalRequested(req) => {
                        let _ = mcp_app.emit("stage:post_approval_requested", &req);
                    }
                }),
            ))
            .ok();

            app.manage(AppState {
                store,
                registry,
                adapters,
                avatar_cache,
                render_speech_limiter: Arc::new(Semaphore::new(1)),
                render_pacer: Arc::new(Mutex::new(ParticipantRatePacer::default())),
                speech_config,
                audio,
                relay,
                mcp_handle: Arc::new(Mutex::new(mcp_started)),
                demo_stop_tx: Arc::new(Mutex::new(None)),
                active_demo_thread_id: Arc::new(Mutex::new(None)),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_initial_state,
            get_mcp_status,
            get_mcp_token_for_copy,
            register_mascot_adapter,
            remove_mascot_adapter,
            parse_stage_manifest_text,
            refresh_mascot_profile,
            get_participant_avatars,
            render_mascot_speech,
            start_relay_conversation,
            list_threads,
            load_thread,
            get_replay_timeline,
            export_thread_html,
            create_thread,
            submit_post,
            start_demo_dialogue,
            stop_stage,
            update_speech_config,
            update_participant_permissions,
            report_speech_progress,
            report_speech_result,
        ])
        .build(tauri::generate_context!())
        .expect("error while building AI on Stage");

    app.run(|app_handle, event| {
        if matches!(event, RunEvent::Exit) {
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.relay.request_stop();
                state.audio.cancel_all("アプリ終了");
                if let Ok(mut guard) = state.mcp_handle.lock() {
                    if let Some(handle) = guard.take() {
                        handle.shutdown();
                    }
                }
            }
        }
    });
}
