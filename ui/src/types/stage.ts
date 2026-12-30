export interface ParticipantPermissions {
  can_read: boolean;
  can_post: boolean;
  can_relay: boolean;
  tts_enabled: boolean;
}

export interface ParticipantManifest {
  avatar_label: string;
  accent_color: string;
  voice_id: string;
  voice_engine: string;
  role_tagline: string;
  emotions: string[];
  capabilities?: string[];
  avatar_revision?: string | null;
  has_avatar_sprites?: boolean;
  supports_render_voice?: boolean;
}

export type PresenceState = "online" | "thinking" | "speaking" | "away" | "offline";

export interface DeclaredMascotEndpoint {
  endpoint_url: string;
  tool_prefix: string;
  tools: string[];
  version: string;
}

export interface DeclaredCapabilitiesRecord {
  status: "none" | "pending_approval" | "approved" | "rejected" | "fallback" | string;
  extension_version: string;
  voice_mode: string;
  voice_fallback: string;
  avatar_mode: string;
  lease_supported: boolean;
  mascot_mcp?: DeclaredMascotEndpoint | null;
  approved_tools: string[];
  fallback_reason?: string | null;
  declared_at: string;
}

export interface Participant {
  participant_id: string;
  session_id?: string;
  display_name: string;
  owner_label?: string | null;
  identity_key?: string | null;
  client_kind: "local_demo" | "mascot" | "agent" | "human";
  permissions: ParticipantPermissions;
  presence: PresenceState;
  manifest: ParticipantManifest;
  declared_capabilities?: DeclaredCapabilitiesRecord | null;
  last_seen_at: string;
}

export interface ThreadMeta {
  thread_id: string;
  mode: string;
  participants: string[];
  title: string;
  topic: string;
  max_rounds: number;
  moderator_id?: string | null;
  display_names: Record<string, string>;
  created_at: string;
}

export interface PostRecord {
  seq: number;
  thread_id: string;
  post_id: string;
  res_no: number;
  speaker: string;
  speaker_name: string;
  target?: string | null;
  reply_to_post_id?: string | null;
  mentions: string[];
  body: string;
  raw_text: string;
  emotion_tags: string[];
  voice_snapshot: Record<string, unknown>;
  speech_enabled: boolean;
  speech_started_at?: string | null;
  speech_ended_at?: string | null;
  speech_status?: string | null;
  speech_reason?: string | null;
  prefix_decision: string;
  detected_first_line: string;
  round: number;
  is_demo?: boolean;
  source_kind?: string;
  retracted?: boolean;
  retracted_at?: string | null;
  retracted_reason?: string | null;
  created_at: string;
}

export interface PostRetractedRecord {
  seq: number;
  thread_id: string;
  post_id: string;
  res_no: number;
  retracted_by: string;
  reason?: string | null;
  created_at: string;
}

export interface PresenceRecord {
  seq: number;
  thread_id: string;
  participant_id: string;
  display_name: string;
  event_kind: string;
  state: string;
  created_at: string;
}

export interface SpeechResultRecord {
  seq: number;
  thread_id: string;
  post_id: string;
  res_no: number;
  speaker: string;
  engine: string;
  voice_id: string;
  speech_started_at?: string | null;
  speech_ended_at?: string | null;
  duration_ms?: number | null;
  status: string;
  reason?: string | null;
  created_at: string;
}

export interface StoppedRecord {
  thread_id?: string;
  reason: string;
  sub_reason?: string | null;
  possible_sent: boolean;
  detail: string;
  round: number;
  is_demo?: boolean;
  source_kind?: string;
  retracted?: boolean;
  retracted_at?: string | null;
  retracted_reason?: string | null;
  created_at: string;
}

export interface PostRetractedRecord {
  seq: number;
  thread_id: string;
  post_id: string;
  res_no: number;
  retracted_by: string;
  reason?: string | null;
  created_at: string;
}

export interface ThreadSummary {
  thread_id: string;
  mode: string;
  title: string;
  topic: string;
  max_rounds: number;
  post_count: number;
  completed_rounds: number;
  running: boolean;
  stop_reason?: string | null;
  moderator_id?: string | null;
  moderator_name?: string | null;
  member_count?: number;
  created_at: string;
}

export interface ModeratorAssignedRecord {
  seq: number;
  thread_id: string;
  moderator_id: string;
  moderator_name: string;
  after_res_no?: number;
  created_at: string;
}

export interface ThreadMembershipRecord {
  seq: number;
  thread_id: string;
  participant_id: string;
  display_name: string;
  event_kind: string;
  actor?: string;
  after_res_no?: number;
  created_at: string;
}

export interface ThreadMembershipUiState {
  thread_id: string;
  tracked: boolean;
  member_ids: string[];
  explicitly_left_ids: string[];
}

export interface ThreadDetail {
  meta: ThreadMeta;
  posts: PostRecord[];
  presence_events: PresenceRecord[];
  permission_events: unknown[];
  scene_events?: SceneChangedRecord[];
  moderator_events?: ModeratorAssignedRecord[];
  membership_events?: ThreadMembershipRecord[];
  speech_results: SpeechResultRecord[];
  stopped?: StoppedRecord | null;
  last_seq: number;
  corrupt_lines: number;
}

export type BackgroundKind = "preset" | "user" | "user_video";
export type DimOverride = "auto" | "light" | "strong" | "off";
export type BlurOverride = "off" | "light" | "strong";
export type SpeechDisplayMode = "bubble" | "subtitle";
export type CastLayoutPreset = "auto_even" | "auto_spotlight" | "custom";
export type CastDisplayMode = "auto" | "bust" | "circle";
export type LogPanelMode = "dock_right" | "dock_left" | "dock_bottom" | "floating";
export type LogDrawerPlacement = "right" | "bottom";

export interface CastPlacement {
  participant_id: string;
  display_name_hint?: string | null;
  x_pct: number;
  y_pct: number;
  scale: number;
  z_index: number;
  display_mode?: CastDisplayMode;
}

export interface LogPanelLayout {
  mode: LogPanelMode;
  open: boolean;
  dock_size: number;
  float_x_pct: number;
  float_y_pct: number;
  float_w_pct: number;
  float_h_pct: number;
}

export interface SceneState {
  schema_version: number;
  background_kind: BackgroundKind;
  background_id: string;
  dim_override: DimOverride;
  blur_override: BlurOverride;
  speech_display_mode: SpeechDisplayMode;
  layout_preset: CastLayoutPreset;
  cast_placements: CastPlacement[];
  log_layout: LogPanelLayout;
}

export interface SavedSceneLayout {
  scene_key: string;
  dim_override: DimOverride;
  blur_override: BlurOverride;
  speech_display_mode: SpeechDisplayMode;
  layout_preset: CastLayoutPreset;
  cast_placements: CastPlacement[];
  log_layout: LogPanelLayout;
  updated_at?: string;
}

export interface SceneChangedRecord extends SceneState {
  seq: number;
  thread_id: string;
  actor: string;
  created_at: string;
}

export interface TimelineSceneEvent {
  seq: number;
  at_ms: number;
  state: SceneState;
}

export interface BackgroundItem {
  background_id: string;
  background_kind: BackgroundKind;
  label: string;
  mime: string;
  width?: number | null;
  height?: number | null;
  size_bytes?: number | null;
  duration_ms?: number | null;
  preset_url?: string | null;
}

export interface StageCapabilitiesResponse {
  schema_version: number;
  runtime_mode: string;
  demo_mode?: boolean;
  capabilities: {
    scene_http_api: boolean;
    diary_http_api?: boolean;
    user_background_upload: boolean;
    video_background_upload?: boolean;
    scene_layout_persistence?: boolean;
    local_mascot_lease: boolean;
    native_download_dir: boolean;
    window_exit_auto_leave: boolean;
  };
  limits?: {
    max_image_bytes: number;
    max_video_bytes: number;
    max_video_width: number;
    max_video_height: number;
    max_video_duration_secs: number;
  };
}

export interface UiBridgeInfo {
  api_base_url: string;
  ui_auth_token: string;
}

export interface DiaryPostItem {
  thread_id: string;
  thread_title: string;
  post_id: string;
  res_no: number;
  seq: number;
  speaker: string;
  speaker_name: string;
  body: string;
  emotion_tags: string[];
  source_kind: string;
  is_demo: boolean;
  retracted: boolean;
  retracted_at?: string | null;
  retracted_reason?: string | null;
  created_at: string;
  can_retract_from_ui: boolean;
}

export interface DiaryParticipantSummary {
  participant_id: string;
  display_name: string;
  active_post_count: number;
  retracted_post_count: number;
  can_retract_from_ui: boolean;
}

export interface DiaryQueryParams {
  participant_id?: string;
  speaker_name?: string;
  q?: string;
  emotion?: string;
  date_from?: string;
  date_to?: string;
  include_retracted?: boolean;
  limit?: number;
  offset?: number;
}

export interface DiarySearchResponse {
  items: DiaryPostItem[];
  participants: DiaryParticipantSummary[];
  total_matched: number;
  total_active: number;
  total_retracted: number;
  scanned_threads: number;
  has_more: boolean;
}

export interface DiaryRetractResponse {
  record: PostRetractedRecord;
  newly_retracted: boolean;
  placeholder: string;
}

export interface SpeechConfig {
  enabled: boolean;
  participants: Record<string, boolean>;
}

export interface SpeechRuntimeStatus {
  speaking_speech_id?: string | null;
  speaking_thread_id?: string | null;
  speaking_post_id?: string | null;
  speaking_res_no?: number | null;
  speaking_speaker?: string | null;
  queue_len: number;
  max_queue_len: number;
}

export interface SpeechSegment {
  index: number;
  emotion: string;
  text: string;
  audio_base64?: string;
}

export interface SpeechDispatchPayload {
  speech_id: string;
  thread_id: string;
  post_id: string;
  res_no: number;
  speaker: string;
  speaker_name: string;
  engine: string;
  voice_id: string;
  emotion?: string;
  text: string;
  segments?: SpeechSegment[];
  synth_start_timeout_secs: number;
  first_audio_timeout_secs: number;
  playback_stall_timeout_secs: number;
  overall_max_secs: number;
}

export interface SpeechCancelPayload {
  speech_id?: string | null;
  reason: string;
}

export interface McpPublicStatus {
  running: boolean;
  port: number;
  endpoint_url: string;
  token_masked: string;
  info_file_path?: string | null;
  stage_protocol_version: string;
}

export interface PostApprovalRequestEvent {
  participant_id: string;
  display_name: string;
  thread_id: string;
  requested_permission: string;
  requested_at: string;
}

export interface CapabilityApprovalRequestEvent {
  participant_id: string;
  display_name: string;
  owner_label?: string | null;
  endpoint_url: string;
  tool_prefix: string;
  tools: string[];
  voice_mode: string;
  avatar_mode: string;
  lease_supported: boolean;
  declared_at: string;
}

export interface RelayTurnTarget {
  participant_id: string;
  display_name: string;
  reply_prefix: string;
}

export interface RelayRuntimeStatus {
  running: boolean;
  thread_id?: string | null;
  moderator_id?: string | null;
  moderator_name?: string | null;
  active_speaker?: string | null;
  active_speaker_name?: string | null;
  phase: string;
  current_round: number;
  max_rounds: number;
  cooldown_remaining_secs?: number | null;
  waiting_elapsed_secs?: number | null;
  last_stop_reason?: string | null;
  human_turn_active?: boolean;
  human_turn_id?: string | null;
  human_turn_is_moderator?: boolean;
  human_turn_targets?: RelayTurnTarget[];
  prefetch_speaker_name?: string | null;
}

export interface NearbyMascotInfo {
  mascot_id: string;
  display_name: string;
  kind?: string | null;
  endpoint_url: string;
  pid?: number | null;
  updated_at?: string | null;
  voice_id?: string | null;
  accent_color?: string | null;
  supports_stage_profile: boolean;
  supports_render_voice: boolean;
  supports_stage_participation: boolean;
  reachable: boolean;
  has_saved_token: boolean;
  saved_participant_id?: string | null;
  in_stage: boolean;
  lease_active: boolean;
  source: string;
}

export interface MascotAdapterPublicInfo {
  participant_id: string;
  display_name: string;
  endpoint_url: string;
  token_masked: string;
  tool_prefix: string;
  voice_id: string;
  accent_color: string;
  persist_token: boolean;
  supports_stage_profile?: boolean;
  supports_render_voice?: boolean;
  supports_stage_participation?: boolean;
  avatar_revision?: string | null;
}

export interface ImportedStageManifest {
  stage_manifest_version: string;
  display_name: string;
  accent_color: string;
  role_tagline: string;
  endpoint_url: string;
  tool_prefix: string;
  voice_hint: string;
  capabilities: string[];
  ignored_sensitive_fields: string[];
}

export interface AvatarSpriteDataUrl {
  emotion: string;
  mouth: "closed" | "half" | "open" | string;
  data_url: string;
  width: number;
  height: number;
}

export interface CustomAvatarInfo {
  key: string;
  mime: string;
  data_url: string;
  width: number;
  height: number;
  size_bytes: number;
}

export interface RenderedMascotSpeech {
  mime: string;
  audio_base64: string;
  sample_rate?: number | null;
  duration_ms?: number | null;
  lip_sync_envelope?: number[] | null;
}

export interface IrodoriCpuGlobalConfig {
  endpoint_url: string;
  model: string;
}

export interface ParticipantVoicePref {
  engine: "chibi-tts" | "irodori_cpu" | string;
  chibi_voice_id?: string;
  mode: "reference_voice" | "voice_caption" | string;
  voice_name: string;
  voice_caption: string;
  model: string;
  speed?: number | null;
}

export interface ManagedReferenceVoice {
  voice_id: string;
  label: string;
  participant_key: string;
  wsl_distro: string;
  wsl_voice_path: string;
  retain_on_pc: boolean;
  registered_at_ms: number;
  rights_confirmed: boolean;
  rights_confirmed_at_ms: number;
  duration_secs: number;
}

export interface WavInspectionResult {
  duration_secs: number;
  sample_rate: number;
  channels: number;
  bits_per_sample: number;
  peak: number;
  rms: number;
  clipped_ratio: number;
  warnings: string[];
}

export interface WslIrodoriEnvInfo {
  available: boolean;
  distro: string;
  home_dir: string;
  binary_path: string;
  voices_dir: string;
  error?: string | null;
}

export interface RegisterReferenceVoiceResult {
  voice: ManagedReferenceVoice;
  inspection: WavInspectionResult;
  restart_notice: string;
  manual_serve_restart_hint: string;
}

export interface DeleteReferenceVoiceResult {
  voice_id: string;
  file_deleted: boolean;
  notice: string;
  warning?: string | null;
}

export interface EphemeralCleanupSummary {
  removed_voice_ids: string[];
  failed_voice_ids: string[];
  notice?: string | null;
}

export interface VoicePrefsState {
  schema_version: number;
  irodori_cpu: IrodoriCpuGlobalConfig;
  participants: Record<string, ParticipantVoicePref>;
  managed_voices: ManagedReferenceVoice[];
}

export interface IrodoriCpuModelInfo {
  id: string;
  supports_voice_caption: boolean;
  voices: string[];
}

export interface IrodoriCpuProbeResult {
  reachable: boolean;
  endpoint_url: string;
  models: IrodoriCpuModelInfo[];
  voices: string[];
  supports_voice_caption: boolean;
  error?: string | null;
}

export interface BridgeSetupInfo {
  bridge_command_path: string;
  bridge_available: boolean;
}

export interface InitialStateResponse {
  data_dir: string;
  threads: ThreadSummary[];
  participants: Participant[];
  speech_config: SpeechConfig;
  speech_status: SpeechRuntimeStatus;
  relay_status: RelayRuntimeStatus;
  mcp_status?: McpPublicStatus | null;
  bridge_setup?: BridgeSetupInfo;
  mascot_adapters: MascotAdapterPublicInfo[];
  active_mascot_leases?: string[];
  demo_running: boolean;
  demo_mode?: boolean;
}

export interface TimelineParticipant {
  participant_id: string;
  display_name: string;
  accent_color: string;
  avatar_label: string;
  voice_id: string;
}

export interface TimelineCue {
  cue_index: number;
  post_id: string;
  res_no: number;
  speaker: string;
  speaker_name: string;
  accent_color: string;
  voice_id: string;
  is_demo: boolean;
  emotion_tags: string[];
  subtitle_text: string;
  body: string;
  start_ms: number;
  duration_ms: number;
  speech_status?: string | null;
  speech_reason?: string | null;
  lip_sync_step_ms: number;
  lip_sync_track: number[];
  background_theme: "stage_dark" | "warm_talk" | "serious_focus" | string;
  created_at: string;
}

export interface TimelineStopped {
  reason: string;
  sub_reason?: string | null;
  possible_sent: boolean;
  detail: string;
  round: number;
  created_at: string;
}

export interface ReplayTimeline {
  schema_version: number;
  thread_id: string;
  title: string;
  topic: string;
  mode: string;
  created_at: string;
  total_duration_ms: number;
  total_post_count: number;
  participants: TimelineParticipant[];
  cues: TimelineCue[];
  initial_scene?: SceneState;
  scene_events?: TimelineSceneEvent[];
  stopped?: TimelineStopped | null;
}

export interface ExportHtmlSummary {
  file_path: string;
  bytes: number;
  total_post_count: number;
  exported_post_count: number;
  truncated: boolean;
}
