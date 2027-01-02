import { mountArrival } from "./stage/arrival";
import { stalledSessionJob } from "./stage/stalledSession";
import { invoke, listen, reader } from "./platform/desktop";
import { ChibiSpeechPlayer } from "./audio/player";
import { AvatarCutoutManager } from "./avatar/cutout";
import { DEFAULT_SCENE_STATE, probeVideoPlayability, StageClient } from "./client/stageClient";
import {
  canRetractDiaryItem,
  computeDiaryDateRange,
  formatDiaryDateTime,
  formatDiarySourceLabel,
  formatDiarySummaryText,
  groupDiaryParticipantsByName,
  type DiaryDatePreset,
  type DiaryViewMode,
} from "./diary/helpers";
import {
  computeVoiceWaveHeights,
  resolveDefaultAvatar,
  resolveDefaultAvatarEmotionEffect,
  type DefaultAvatarKind,
} from "./stage/defaultAvatar";
import {
  buildJoinPresetPermissions,
  clampRelayMaxRounds,
  DEFAULT_RELAY_MAX_ROUNDS,
  resolveCreateThreadActionState,
  resolveLobbyThreadStatus,
  resolveParticipantVisualState,
  shouldTriggerArrivalFxOnCurrentStage,
  sortThreadsForLobby,
  type AvatarVisualState,
} from "./stage/phase1Helpers";
import {
  filterManualComposerParticipants,
  HUMAN_HOST_DISPLAY_NAME,
  HUMAN_HOST_PARTICIPANT_ID,
  resolveComposerUiConfig,
  resolveThreadMetaDisplay,
} from "./stage/releaseMode";
import {
  RecordingCancelledError,
  StageRecorder,
  type RecordingQualityPreset,
  type StageRecordingResult,
} from "./stage/stageRecorder";
import {
  buildBridgeJoinPrompt,
  buildClaudeRegisterCommand,
  buildCodexLaunchCommand,
  buildCodexRegisterCommand,
  type InviteToolTab,
} from "./mcp/bridgeSetup";
import {
  computeExternalJoinSummary,
  formatCapabilityApprovalSummary,
  formatOwnerLabelChip,
  isApprovalDismissed,
  recordApprovalDismissal,
  RETRACTED_POST_PLACEHOLDER,
  summarizeDeclaredCapabilities,
} from "./mcp/joinHelpers";
import {
  findActiveCueIndex,
  findSeekTargetCueIndex,
  formatReplayTime,
  resolveAvatarSpriteEntry,
  resolveSceneAtMs,
  sampleLipSyncLevel,
} from "./replay/helpers";
import {
  alignCastPlacements,
  clamp,
  clampCastPlacement,
  clampLogPanelLayout,
  DEFAULT_LOG_PANEL_LAYOUT,
  detectLogDockZone,
  normalizeCastDisplayMode,
  resolveCastPlacements,
  resolveEffectiveCastDisplayMode,
  round3,
  sceneKeyFromState,
  snapPctToGrid,
  type CastAlignOperation,
} from "./scene/layout";
import {
  analyzeImageElementLuminance,
  analyzeVideoElementLuminance,
  evaluateBackdropTreatment,
  type LuminanceMetrics,
} from "./scene/luminance";
import {
  computeAutoImmersiveTransition,
  renderStageSpeechDisplay,
  type StageSpeechDisplayView,
  resolveEffectiveSpeechMode,
  resolveLogDrawerPlacement,
} from "./scene/speechDisplay";
import type {
  AvatarSpriteDataUrl,
  BackgroundItem,
  BackgroundKind,
  BlurOverride,
  BridgeSetupInfo,
  CapabilityApprovalRequestEvent,
  CastDisplayMode,
  CastLayoutPreset,
  CastPlacement,
  CustomAvatarInfo,
  DeleteReferenceVoiceResult,
  NearbyMascotInfo,
  DiaryParticipantSummary,
  DiaryPostItem,
  DiarySearchResponse,
  DimOverride,
  EphemeralCleanupSummary,
  ExportHtmlSummary,
  ImportedStageManifest,
  InitialStateResponse,
  IrodoriCpuProbeResult,
  LogDrawerPlacement,
  LogPanelLayout,
  LogPanelMode,
  ManagedReferenceVoice,
  MascotAdapterPublicInfo,
  McpPublicStatus,
  Participant,
  ParticipantPermissions,
  ParticipantVoicePref,
  PostApprovalRequestEvent,
  PostRecord,
  PostRetractedRecord,
  RegisterReferenceVoiceResult,
  RelayRuntimeStatus,
  RenderedMascotSpeech,
  ReplayTimeline,
  SavedSceneLayout,
  SceneChangedRecord,
  SceneState,
  SpeechCancelPayload,
  SpeechConfig,
  SpeechDispatchPayload,
  SpeechDisplayMode,
  SpeechResultRecord,
  SpeechRuntimeStatus,
  StageCapabilitiesResponse,
  StoppedRecord,
  ThreadDetail,
  ThreadMembershipUiState,
  ThreadSummary,
  TimelineCue,
  UiBridgeInfo,
  VoicePrefsState,
  WavInspectionResult,
  WslIrodoriEnvInfo,
} from "./types/stage";

export function escapeHtml(str: string): string {
  return str
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

export function formatShortTime(iso: string): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString("ja-JP", { hour12: false });
}

interface ReplayUiState {
  active: boolean;
  playing: boolean;
  audioEnabled: boolean;
  timeline: ReplayTimeline | null;
  currentMs: number;
  activeCueIndex: number | null;
  rafId: number | null;
  lastTickTs: number | null;
  audioRunId: number;
  audioProgressRafId: number | null;
}

interface ActiveSpeechDisplay extends StageSpeechDisplayView {
  postId: string | null;
}

interface LogDrawerState {
  open: boolean;
  autoFollow: boolean;
  placement: LogDrawerPlacement;
}

interface UiState {
  dataDir: string;
  threads: ThreadSummary[];
  currentThread: ThreadDetail | null;
  threadMembershipByThread: Record<string, ThreadMembershipUiState>;
  participants: Participant[];
  speechConfig: SpeechConfig;
  speechStatus: SpeechRuntimeStatus;
  relayStatus: RelayRuntimeStatus;
  mcpStatus: McpPublicStatus | null;
  bridgeSetup: BridgeSetupInfo | null;
  inviteTab: InviteToolTab;
  mascotAdapters: MascotAdapterPublicInfo[];
  nearbyMascots: NearbyMascotInfo[];
  nearbyMascotsLoading: boolean;
  mascotLeaseActive: Record<string, boolean>;
  pendingApproval: PostApprovalRequestEvent | null;
  pendingCapApproval: CapabilityApprovalRequestEvent | null;
  dismissedApprovals: Map<string, number>;
  joinToasts: Array<{
    participant_id: string;
    display_name: string;
    owner_label?: string | null;
    accent_color: string;
    collapsed: boolean;
    interacted: boolean;
    customPerms: ParticipantPermissions;
    collapseTimer: number | null;
  }>;
  pendingKickParticipantId: string | null;
  bulkLeaveConfirmSource: "sidebar" | "banner" | null;
  bulkLeaveBusy: boolean;
  moderatorChangeBusy: boolean;
  settingsModalOpen: boolean;
  settingsTab: "invite" | "voice" | "advanced" | "prompt" | "recording";
  recordingQuality: RecordingQualityPreset;
  recordingEffectiveDir: string;
  recordingDefaultDir: string;
  threadRecordings: Array<{
    recording_id: string;
    thread_id: string | null;
    mode: string;
    file_path: string;
    file_name: string;
    extension: string;
    duration_ms: number;
    bytes_written: number;
    created_at: string;
    stream_url: string;
  }>;
  recordingReplayModalOpen: boolean;
  activeReplayRecordingId: string | null;
  relayPromptDefault: string;
  relayPromptMaxChars: number;
  relayPromptIsCustom: boolean;
  humanSelectedTargetId: string | null;
  participantVisualPrev: Record<string, AvatarVisualState>;
  enteringUntil: Record<string, number>;
  reconnectingUntil: Record<string, number>;
  demoRunning: boolean;
  demoMode: boolean;
  lipSyncLevels: Record<string, number>;
  participantEmotions: Record<string, string>;
  avatarSprites: Map<string, { revision: string; sprites: AvatarSpriteDataUrl[] }>;
  customAvatars: Map<string, CustomAvatarInfo>;
  pendingCustomAvatarParticipantId: string | null;
  voicePrefs: VoicePrefsState | null;
  irodoriProbe: IrodoriCpuProbeResult | null;
  wslIrodoriEnv: WslIrodoriEnvInfo | null;
  participantVoicePrefs: Map<string, ParticipantVoicePref>;
  voicePanelDrafts: Map<string, { engine: string; mode: string; chibiVoiceId?: string }>;
  openVoicePanelParticipantId: string | null;
  pendingRefVoiceParticipantId: string | null;
  refVoiceDrafts: Map<
    string,
    {
      fileName: string;
      wavBase64: string;
      inspection: WavInspectionResult | null;
      error: string | null;
      rightsConfirmed: boolean;
      retainOnPc: boolean;
      busy: boolean;
      registerResult: RegisterReferenceVoiceResult | null;
      registerError: string | null;
      fallbackCommand: string | null;
    }
  >;
  renderedStageKey: string;
  latestAddedPostId: string | null;
  replay: ReplayUiState;
  stageClient: StageClient | null;
  capabilities: StageCapabilitiesResponse | null;
  backgrounds: BackgroundItem[];
  savedSceneLayouts: Record<string, SavedSceneLayout>;
  liveScene: SceneState;
  activeScene: SceneState;
  appliedBgUrl: string;
  appliedBgKind: BackgroundKind;
  lastLuminanceMetrics: LuminanceMetrics | null;
  sceneApplyNonce: number;
  editMode: boolean;
  selectedCastId: string | null;
  gridVisible: boolean;
  snapEnabled: boolean;
  immersiveMode: boolean;
  immersiveAutoEntered: boolean;
  immersiveDismissedForSession: boolean;
  immersiveHintShown: boolean;
  immersiveHintTimer: number | null;
  logDrawer: LogDrawerState;
  wasNarrowViewport: boolean;
  activeSpeechDisplay: ActiveSpeechDisplay | null;
  scenePersistTimer: number | null;
  resizeTimer: number | null;
  exportToastTimer: number | null;
  exportBtnResetTimer: number | null;
  diary: {
    open: boolean;
    mode: DiaryViewMode;
    actorId: string;
    participantFilter: string;
    keyword: string;
    emotion: string;
    datePreset: DiaryDatePreset;
    dateFrom: string;
    dateTo: string;
    includeRetracted: boolean;
    loading: boolean;
    lastResponse: DiarySearchResponse | null;
    pendingRetract: DiaryPostItem | null;
    searchTimer: number | null;
  };
}

const APPROVAL_DISMISS_COOLDOWN_MS = 60_000;

const FALLBACK_PRESET_BACKGROUNDS: BackgroundItem[] = [
  {
    background_kind: "preset",
    background_id: "preset_cyberspace_video",
    label: "電脳空間（動画・既定）",
    mime: "video/mp4",
    duration_ms: 12_000,
    preset_url: "/backgrounds/preset_cyberspace_video.mp4?v=2",
  },
  {
    background_kind: "preset",
    background_id: "preset_pop_room_video",
    label: "ポップルーム（動画）",
    mime: "video/mp4",
    duration_ms: 20_000,
    preset_url: "/backgrounds/preset_pop_room_video.mp4",
  },
  {
    background_kind: "preset",
    background_id: "preset_stage_dark",
    label: "夜のステージ",
    mime: "image/webp",
    preset_url: "/backgrounds/preset_stage_dark.webp",
  },
  {
    background_kind: "preset",
    background_id: "preset_warm_lounge",
    label: "夕暮れの広場",
    mime: "image/webp",
    preset_url: "/backgrounds/preset_warm_lounge.webp",
  },
  {
    background_kind: "preset",
    background_id: "preset_daylight_sky",
    label: "明るい青空テラス",
    mime: "image/webp",
    preset_url: "/backgrounds/preset_daylight_sky.webp",
  },
  {
    background_kind: "preset",
    background_id: "preset_board_minimal",
    label: "明るいスタジオ",
    mime: "image/webp",
    preset_url: "/backgrounds/preset_board_minimal.webp",
  },
];

const state: UiState = {
  dataDir: "",
  threads: [],
  currentThread: null,
  threadMembershipByThread: {},
  participants: [],
  speechConfig: { enabled: true, participants: {} },
  speechStatus: { queue_len: 0, max_queue_len: 8 },
  relayStatus: {
    running: false,
    phase: "idle",
    current_round: 0,
    max_rounds: DEFAULT_RELAY_MAX_ROUNDS,
  },
  mcpStatus: null,
  bridgeSetup: null,
  inviteTab: "codex",
  mascotAdapters: [],
  nearbyMascots: [],
  nearbyMascotsLoading: false,
  mascotLeaseActive: {},
  pendingApproval: null,
  pendingCapApproval: null,
  dismissedApprovals: new Map(),
  joinToasts: [],
  pendingKickParticipantId: null,
  bulkLeaveConfirmSource: null,
  bulkLeaveBusy: false,
  moderatorChangeBusy: false,
  settingsModalOpen: false,
  settingsTab: "invite",
  recordingQuality: "standard",
  recordingEffectiveDir: "",
  recordingDefaultDir: "",
  threadRecordings: [],
  recordingReplayModalOpen: false,
  activeReplayRecordingId: null,
  relayPromptDefault: "",
  relayPromptMaxChars: 1200,
  relayPromptIsCustom: false,
  humanSelectedTargetId: null,
  participantVisualPrev: {},
  enteringUntil: {},
  reconnectingUntil: {},
  demoRunning: false,
  demoMode: false,
  lipSyncLevels: {},
  participantEmotions: {},
  avatarSprites: new Map(),
  customAvatars: new Map(),
  pendingCustomAvatarParticipantId: null,
  voicePrefs: null,
  irodoriProbe: null,
  wslIrodoriEnv: null,
  participantVoicePrefs: new Map(),
  voicePanelDrafts: new Map(),
  openVoicePanelParticipantId: null,
  pendingRefVoiceParticipantId: null,
  refVoiceDrafts: new Map(),
  renderedStageKey: "",
  latestAddedPostId: null,
  replay: {
    active: false,
    playing: false,
    audioEnabled: true,
    timeline: null,
    currentMs: 0,
    activeCueIndex: null,
    rafId: null,
    lastTickTs: null,
    audioRunId: 0,
    audioProgressRafId: null,
  },
  stageClient: null,
  capabilities: null,
  backgrounds: [...FALLBACK_PRESET_BACKGROUNDS],
  savedSceneLayouts: {},
  liveScene: {
    ...DEFAULT_SCENE_STATE,
    background_id: "preset_pop_room_video",
    cast_placements: [],
    log_layout: { ...DEFAULT_LOG_PANEL_LAYOUT, open: false },
  },
  activeScene: {
    ...DEFAULT_SCENE_STATE,
    background_id: "preset_pop_room_video",
    cast_placements: [],
    log_layout: { ...DEFAULT_LOG_PANEL_LAYOUT, open: false },
  },
  appliedBgUrl: "",
  appliedBgKind: "preset",
  lastLuminanceMetrics: null,
  sceneApplyNonce: 0,
  editMode: false,
  selectedCastId: null,
  gridVisible: false,
  snapEnabled: true,
  immersiveMode: false,
  immersiveAutoEntered: false,
  immersiveDismissedForSession: false,
  immersiveHintShown: false,
  immersiveHintTimer: null,
  logDrawer: {
    open: true,
    autoFollow: true,
    placement: resolveLogDrawerPlacement(window.innerWidth, window.innerHeight),
  },
  wasNarrowViewport: window.innerWidth <= 960,
  activeSpeechDisplay: null,
  scenePersistTimer: null,
  resizeTimer: null,
  exportToastTimer: null,
  exportBtnResetTimer: null,
  diary: {
    open: false,
    mode: "mine",
    actorId: HUMAN_HOST_PARTICIPANT_ID,
    participantFilter: "all",
    keyword: "",
    emotion: "all",
    datePreset: "all",
    dateFrom: "",
    dateTo: "",
    includeRetracted: false,
    loading: false,
    lastResponse: null,
    pendingRetract: null,
    searchTimer: null,
  },
};

let activeDropSummonName: string | null = null;
let activeDropSummonPct = 0;
let activePushDropSummonPid: string | null = null;
let activePushDropSummonStartedAt = 0;
let showPushDropJoinBannerFn: ((p: Participant) => void) | null = null;
let completePushDropSummonFn: ((p: Participant) => void) | null = null;
let cancelPushDropJoinBannerIfPidFn: ((participantId: string) => void) | null = null;
const playedArrivalFxParticipantIds = new Set<string>();

function isPendingPushDndMascot(p: Participant): boolean {
  return (
    p.client_kind === "mascot" &&
    !p.permissions.can_post &&
    !p.permissions.can_relay &&
    (p.manifest.capabilities ?? []).includes("drag_and_drop_join")
  );
}

let arrivalFxTimer: number | null = null;

function triggerParticipantArrivalFx(displayName: string, participantId: string): void {
  if (activeDropSummonName || els.stageDropArrivalFx.classList.contains("is-summoning")) {
    return;
  }
  if (window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches) {
    return;
  }
  const locateActor = (): { actorEl: HTMLElement; imgEl: HTMLElement } | null => {
    const actorEl = els.stageGrid.querySelector<HTMLElement>(
      `[data-participant-id="${CSS.escape(participantId)}"]`,
    );
    if (!actorEl) return null;
    const imgEl = actorEl.querySelector<HTMLElement>("img") ?? actorEl;
    return { actorEl, imgEl };
  };
  const syncCyclonePos = (actorEl: HTMLElement): void => {
    const avatarEl =
      actorEl.querySelector<HTMLElement>(".stage-avatar-shell, .stage-avatar, img") ?? actorEl;
    const r = avatarEl.getBoundingClientRect();
    if (r.width > 0 && r.height > 0 && els.stageCycloneWrap) {
      els.stageCycloneWrap.style.left = `${Math.round(r.left + r.width / 2)}px`;
      els.stageCycloneWrap.style.top = `${Math.round(r.top + r.height / 2)}px`;
      els.stageCycloneWrap.classList.add("is-positioned");
    }
  };
  const initial = locateActor();
  if (!initial) return;

  if (arrivalFxTimer !== null) {
    window.clearInterval(arrivalFxTimer);
    arrivalFxTimer = null;
  }

  let pct = 18;
  syncCyclonePos(initial.actorEl);
  initial.imgEl.classList.add("stage-actor-summoning");
  initial.imgEl.style.setProperty("--summon-clip-top", `${100 - pct}%`);
  els.stageDropArrivalFx.classList.remove("hidden");
  els.stageDropArrivalFx.classList.add("is-summoning");
  els.stageDropArrivalText.textContent = `✨ ${displayName} を舞台へ転送しています… (${pct}%)`;

  arrivalFxTimer = window.setInterval(() => {
    if (activeDropSummonName) {
      if (arrivalFxTimer !== null) {
        window.clearInterval(arrivalFxTimer);
        arrivalFxTimer = null;
      }
      const cur = locateActor();
      if (cur) {
        cur.imgEl.classList.remove("stage-actor-summoning");
        cur.imgEl.style.removeProperty("--summon-clip-top");
      }
      return;
    }
    pct = Math.min(100, pct + 4);
    const cur = locateActor();
    if (cur) {
      syncCyclonePos(cur.actorEl);
      if (pct < 100) {
        const clipTop = Math.max(6, Math.min(84, 100 - pct));
        cur.imgEl.classList.add("stage-actor-summoning");
        cur.imgEl.style.setProperty("--summon-clip-top", `${clipTop}%`);
        els.stageDropArrivalText.textContent = `✨ ${displayName} を舞台へ転送しています… (${pct}%)`;
        return;
      }
      cur.imgEl.classList.remove("stage-actor-summoning");
      cur.imgEl.style.removeProperty("--summon-clip-top");
      cur.actorEl.classList.remove("stage-actor-drop-enter");
      void cur.actorEl.offsetWidth;
      cur.actorEl.classList.add("stage-actor-drop-enter");
      window.setTimeout(() => cur.actorEl.classList.remove("stage-actor-drop-enter"), 1200);
    }

    if (arrivalFxTimer !== null) {
      window.clearInterval(arrivalFxTimer);
      arrivalFxTimer = null;
    }
    els.stageDropArrivalFx.classList.remove("is-summoning");
    els.stageDropArrivalFx.classList.add("hidden");
    void els.stageDropArrivalFx.offsetWidth;
    els.stageDropArrivalText.textContent = `✨ ${displayName} が舞台に登場しました！`;
    els.stageDropArrivalFx.classList.remove("hidden");
    window.setTimeout(() => {
      if (!els.stageDropArrivalFx.classList.contains("is-summoning")) {
        els.stageDropArrivalFx.classList.add("hidden");
      }
    }, 2250);
  }, 100);
}

mountArrival();
const els = {
  sidebar: document.getElementById("sidebar") as HTMLElement,
  demoModeBadge: document.getElementById("demo-mode-badge") as HTMLElement,
  btnToggleSidebar: document.getElementById("btn-toggle-sidebar") as HTMLButtonElement,
  speechGlobalToggle: document.getElementById("speech-global-toggle") as HTMLInputElement,
  btnToggleHumanJoin: document.getElementById("btn-toggle-human-join") as HTMLButtonElement,
  participantList: document.getElementById("participant-list") as HTMLElement,
  customAvatarFileInput: document.getElementById("custom-avatar-file-input") as HTMLInputElement,
  mcpStatusTag: document.getElementById("mcp-status-tag") as HTMLElement,
  inviteTabGroup: document.getElementById("invite-tab-group") as HTMLElement,
  invitePanelCodex: document.getElementById("invite-panel-codex") as HTMLElement,
  invitePanelClaude: document.getElementById("invite-panel-claude") as HTMLElement,
  invitePanelHttp: document.getElementById("invite-panel-http") as HTMLElement,
  btnCopyCodexRegister: document.getElementById("btn-copy-codex-register") as HTMLButtonElement,
  btnCopyCodexLaunch: document.getElementById("btn-copy-codex-launch") as HTMLButtonElement,
  btnCopyBridgeJoin: document.getElementById("btn-copy-bridge-join") as HTMLButtonElement,
  btnCopyClaudeRegister: document.getElementById("btn-copy-claude-register") as HTMLButtonElement,
  btnCopyClaudeJoin: document.getElementById("btn-copy-claude-join") as HTMLButtonElement,
  mcpEndpointUrl: document.getElementById("mcp-endpoint-url") as HTMLElement,
  mcpTokenMasked: document.getElementById("mcp-token-masked") as HTMLElement,
  btnCopyMcpUrl: document.getElementById("btn-copy-mcp-url") as HTMLButtonElement,
  btnCopyMcpToken: document.getElementById("btn-copy-mcp-token") as HTMLButtonElement,
  btnCopyJoinGuide: document.getElementById("btn-copy-join-guide") as HTMLButtonElement,
  joinStep3Status: document.getElementById("join-step3-status") as HTMLElement,
  mcpHint: document.getElementById("mcp-hint") as HTMLElement,
  mascotConnectForm: document.getElementById("mascot-connect-form") as HTMLFormElement,
  mascotManifestFile: document.getElementById("mascot-manifest-file") as HTMLInputElement,
  btnImportManifest: document.getElementById("btn-import-manifest") as HTMLButtonElement,
  manifestConfirmBox: document.getElementById("manifest-confirm-box") as HTMLElement,
  mascotAccentInput: document.getElementById("mascot-accent-input") as HTMLInputElement,
  mascotNameInput: document.getElementById("mascot-name-input") as HTMLInputElement,
  mascotUrlInput: document.getElementById("mascot-url-input") as HTMLInputElement,
  mascotPrefixSelect: document.getElementById("mascot-prefix-select") as HTMLSelectElement,
  mascotVoiceSelect: document.getElementById("mascot-voice-select") as HTMLSelectElement,
  mascotTokenInput: document.getElementById("mascot-token-input") as HTMLInputElement,
  mascotPersistToken: document.getElementById("mascot-persist-token") as HTMLInputElement,
  mascotConnectDetails: document.getElementById("mascot-connect-details") as HTMLDetailsElement,
  nearbyMascotsList: document.getElementById("nearby-mascots-list") as HTMLElement,
  btnRefreshNearbyMascots: document.getElementById("btn-refresh-nearby-mascots") as HTMLButtonElement,
  irodoriEndpointInput: document.getElementById("irodori-endpoint-input") as HTMLInputElement,
  irodoriModelInput: document.getElementById("irodori-model-input") as HTMLInputElement,
  btnSaveIrodoriConfig: document.getElementById("btn-save-irodori-config") as HTMLButtonElement,
  btnProbeIrodori: document.getElementById("btn-probe-irodori") as HTMLButtonElement,
  irodoriStatusBox: document.getElementById("irodori-status-box") as HTMLElement,
  irodoriManagedVoicesList: document.getElementById("irodori-managed-voices-list") as HTMLElement,
  btnCleanupEphemeralVoices: document.getElementById(
    "btn-cleanup-ephemeral-voices",
  ) as HTMLButtonElement,
  refVoiceWavInput: document.getElementById("ref-voice-wav-input") as HTMLInputElement,
  btnCopyIrodoriInstall: document.getElementById("btn-copy-irodori-install") as HTMLButtonElement,
  btnCopyIrodoriVoice: document.getElementById("btn-copy-irodori-voice") as HTMLButtonElement,
  btnCopyIrodoriServe: document.getElementById("btn-copy-irodori-serve") as HTMLButtonElement,
  btnConnectMascot: document.getElementById("btn-connect-mascot") as HTMLButtonElement,
  mascotError: document.getElementById("mascot-error") as HTMLElement,
  mascotAdapterList: document.getElementById("mascot-adapter-list") as HTMLElement,
  createThreadForm: document.getElementById("create-thread-form") as HTMLFormElement,
  topicInput: document.getElementById("topic-input") as HTMLTextAreaElement,
  topicPremiseDetails: document.getElementById("topic-premise-details") as HTMLDetailsElement,
  topicPremiseInput: document.getElementById("topic-premise-input") as HTMLTextAreaElement,
  relayFirstSelect: document.getElementById("relay-first-select") as HTMLSelectElement,
  relayAdvancedDetails: document.getElementById("relay-advanced-details") as HTMLDetailsElement,
  relayAdvancedSummary: document.getElementById("relay-advanced-summary") as HTMLElement,
  relayWaitSpeechCheckbox: document.getElementById("relay-wait-speech-checkbox") as HTMLInputElement,
  relayPrefetchCheckbox: document.getElementById("relay-prefetch-checkbox") as HTMLInputElement,
  relayPrefetchLabel: document.getElementById("relay-prefetch-label") as HTMLElement,
  relayAutoRecordCheckbox: document.getElementById("relay-auto-record-checkbox") as HTMLInputElement,
  relayMaxRounds: document.getElementById("relay-max-rounds") as HTMLInputElement,
  btnCreateAndRelay: document.getElementById("btn-create-and-relay") as HTMLButtonElement,
  btnCreateThreadOnly: document.getElementById("btn-create-thread-only") as HTMLButtonElement,
  relayReadyHint: document.getElementById("relay-ready-hint") as HTMLElement,
  formError: document.getElementById("form-error") as HTMLElement,
  joinToastStack: document.getElementById("join-toast-stack") as HTMLElement,
  exportToastHost: document.getElementById("export-toast-host") as HTMLElement,
  btnOpenThreadHistory: document.getElementById("btn-open-thread-history") as HTMLButtonElement,
  btnRefreshThreads: document.getElementById("btn-refresh-threads") as HTMLButtonElement,
  threadList: document.getElementById("thread-list") as HTMLElement,
  dataDirNote: document.getElementById("data-dir-note") as HTMLElement,
  stageStatePill: document.getElementById("stage-state-pill") as HTMLElement,
  relayModeratorPill: document.getElementById("relay-moderator-pill") as HTMLElement,
  relayRoundPill: document.getElementById("relay-round-pill") as HTMLElement,
  ttsEnginePill: document.getElementById("tts-engine-pill") as HTMLElement,
  queuePill: document.getElementById("queue-pill") as HTMLElement,
  recStatusPill: document.getElementById("rec-status-pill") as HTMLElement,
  btnBackToLobby: document.getElementById("btn-back-to-lobby") as HTMLButtonElement,
  btnReturnRunningThread: document.getElementById("btn-return-running-thread") as HTMLButtonElement,
  btnStartRelay: document.getElementById("btn-start-relay") as HTMLButtonElement,
  btnDemoDialogue: document.getElementById("btn-demo-dialogue") as HTMLButtonElement,
  btnReplayToggle: document.getElementById("btn-replay-toggle") as HTMLButtonElement,
  btnExportHtml: document.getElementById("btn-export-html") as HTMLButtonElement,
  recordingReplayModal: document.getElementById("recording-replay-modal") as HTMLElement,
  recordingReplayTitle: document.getElementById("recording-replay-title") as HTMLElement,
  recordingReplaySub: document.getElementById("recording-replay-sub") as HTMLElement,
  btnOpenRecordingExternal: document.getElementById("btn-open-recording-external") as HTMLButtonElement,
  btnRevealRecordingModal: document.getElementById("btn-reveal-recording-modal") as HTMLButtonElement,
  btnCloseRecordingReplay: document.getElementById("btn-close-recording-replay") as HTMLButtonElement,
  recordingReplayPicker: document.getElementById("recording-replay-picker") as HTMLElement,
  recordingReplaySelect: document.getElementById("recording-replay-select") as HTMLSelectElement,
  recordingReplayMeta: document.getElementById("recording-replay-meta") as HTMLElement,
  recordingReplayVideo: document.getElementById("recording-replay-video") as HTMLVideoElement,
  recordingReplayEmpty: document.getElementById("recording-replay-empty") as HTMLElement,
  btnOpenDiary: document.getElementById("btn-open-diary") as HTMLButtonElement,
  btnToggleEdit: document.getElementById("btn-toggle-edit") as HTMLButtonElement,
  btnToggleLog: document.getElementById("btn-toggle-log") as HTMLButtonElement,
  btnToggleImmersive: document.getElementById("btn-toggle-immersive") as HTMLButtonElement,
  btnLiveRecordToggle: document.getElementById("btn-live-record-toggle") as HTMLButtonElement,
  btnStop: document.getElementById("btn-stop") as HTMLButtonElement,
  sceneEditBar: document.getElementById("scene-edit-bar") as HTMLElement,
  sceneBgList: document.getElementById("scene-bg-list") as HTMLElement,
  sceneBgUploadInput: document.getElementById("scene-bg-upload-input") as HTMLInputElement,
  btnSceneBgUpload: document.getElementById("btn-scene-bg-upload") as HTMLButtonElement,
  sceneBgVideoInput: document.getElementById("scene-bg-video-input") as HTMLInputElement,
  btnSceneBgVideo: document.getElementById("btn-scene-bg-video") as HTMLButtonElement,
  sceneDimGroup: document.getElementById("scene-dim-group") as HTMLElement,
  sceneBlurGroup: document.getElementById("scene-blur-group") as HTMLElement,
  sceneLuminanceHint: document.getElementById("scene-luminance-hint") as HTMLElement,
  sceneSpeechGroup: document.getElementById("scene-speech-group") as HTMLElement,
  sceneLayoutGroup: document.getElementById("scene-layout-group") as HTMLElement,
  sceneGridToggle: document.getElementById("scene-grid-toggle") as HTMLInputElement,
  sceneSnapToggle: document.getElementById("scene-snap-toggle") as HTMLInputElement,
  btnAlignHorizontal: document.getElementById("btn-align-horizontal") as HTMLButtonElement,
  btnAlignDistribute: document.getElementById("btn-align-distribute") as HTMLButtonElement,
  btnAlignScale: document.getElementById("btn-align-scale") as HTMLButtonElement,
  selectedCastName: document.getElementById("selected-cast-name") as HTMLElement,
  btnCastScaleDown: document.getElementById("btn-cast-scale-down") as HTMLButtonElement,
  btnCastScaleReset: document.getElementById("btn-cast-scale-reset") as HTMLButtonElement,
  btnCastScaleUp: document.getElementById("btn-cast-scale-up") as HTMLButtonElement,
  btnCastZDown: document.getElementById("btn-cast-z-down") as HTMLButtonElement,
  btnCastZUp: document.getElementById("btn-cast-z-up") as HTMLButtonElement,
  castDisplayModeGroup: document.getElementById("cast-display-mode-group") as HTMLElement,
  sceneLogModeGroup: document.getElementById("scene-log-mode-group") as HTMLElement,
  btnSceneReset: document.getElementById("btn-scene-reset") as HTMLButtonElement,
  sceneEditError: document.getElementById("scene-edit-error") as HTMLElement,
  workspace: document.getElementById("workspace") as HTMLElement,
  dockDropIndicator: document.getElementById("dock-drop-indicator") as HTMLElement,
  stageBgImg: document.getElementById("stage-bg-img") as HTMLImageElement,
  stageBgVideo: document.getElementById("stage-bg-video") as HTMLVideoElement,
  stageBgOverlay: document.getElementById("stage-bg-overlay") as HTMLElement,
  stageBgMissing: document.getElementById("stage-bg-missing") as HTMLElement,
  stageLocationPlate: document.getElementById("stage-location-plate") as HTMLElement,
  stageLocationBadge: document.getElementById("stage-location-badge") as HTMLElement,
  stageLocationSub: document.getElementById("stage-location-sub") as HTMLElement,
  stageArena: document.getElementById("stage-arena") as HTMLElement,
  stageGridOverlay: document.getElementById("stage-grid-overlay") as HTMLElement,
  immersiveFab: document.getElementById("immersive-fab") as HTMLElement,
  immersiveEscHint: document.getElementById("immersive-esc-hint") as HTMLElement,
  immersiveRecPill: document.getElementById("immersive-rec-pill") as HTMLElement,
  btnImmersiveRecord: document.getElementById("btn-immersive-record") as HTMLButtonElement,
  btnImmersiveStop: document.getElementById("btn-immersive-stop") as HTMLButtonElement,
  btnImmersiveLog: document.getElementById("btn-immersive-log") as HTMLButtonElement,
  btnImmersiveEdit: document.getElementById("btn-immersive-edit") as HTMLButtonElement,
  btnImmersiveExit: document.getElementById("btn-immersive-exit") as HTMLButtonElement,
  logDrawer: document.getElementById("log-drawer") as HTMLElement,
  logDockResizer: document.getElementById("log-dock-resizer") as HTMLElement,
  logDrawerHead: document.getElementById("log-drawer-head") as HTMLElement,
  logFloatResizer: document.getElementById("log-float-resizer") as HTMLElement,
  btnCloseLog: document.getElementById("btn-close-log") as HTMLButtonElement,
  btnJumpLatest: document.getElementById("btn-jump-latest") as HTMLButtonElement,
  boardScroll: document.getElementById("board-scroll") as HTMLElement,
  approvalBanner: document.getElementById("approval-banner") as HTMLElement,
  approvalBannerText: document.getElementById("approval-banner-text") as HTMLElement,
  btnApprovePost: document.getElementById("btn-approve-post") as HTMLButtonElement,
  btnDismissApproval: document.getElementById("btn-dismiss-approval") as HTMLButtonElement,
  capApprovalBanner: document.getElementById("capability-approval-banner") as HTMLElement,
  capApprovalText: document.getElementById("cap-approval-text") as HTMLElement,
  capApprovalToken: document.getElementById("cap-approval-token") as HTMLInputElement,
  btnApproveCapability: document.getElementById("btn-approve-capability") as HTMLButtonElement,
  btnRejectCapability: document.getElementById("btn-reject-capability") as HTMLButtonElement,
  capApprovalError: document.getElementById("cap-approval-error") as HTMLElement,
  replayBar: document.getElementById("replay-bar") as HTMLElement,
  btnReplayPlayPause: document.getElementById("btn-replay-play-pause") as HTMLButtonElement,
  btnReplayStop: document.getElementById("btn-replay-stop") as HTMLButtonElement,
  replaySeek: document.getElementById("replay-seek") as HTMLInputElement,
  replayTime: document.getElementById("replay-time") as HTMLElement,
  replayAudioToggle: document.getElementById("replay-audio-toggle") as HTMLInputElement,
  threadTitle: document.getElementById("thread-title") as HTMLElement,
  threadMetaLine: document.getElementById("thread-meta-line") as HTMLElement,
  resList: document.getElementById("res-list") as HTMLElement,
  stopBanner: document.getElementById("stop-banner") as HTMLElement,
  stopBannerText: document.getElementById("stop-banner-text") as HTMLElement,
  stopBannerCode: document.getElementById("stop-banner-code") as HTMLElement,
  btnCloseStoppedThread: document.getElementById("btn-close-stopped-thread") as HTMLButtonElement,
  btnBackToLobbyBanner: document.getElementById("btn-back-to-lobby-banner") as HTMLButtonElement,
  stopBannerResume: document.getElementById("stop-banner-resume") as HTMLElement,
  stopBannerModeratorSelect: document.getElementById("stop-banner-moderator-select") as HTMLSelectElement,
  btnResumeWithModerator: document.getElementById("btn-resume-with-moderator") as HTMLButtonElement,
  bulkLeaveSidebarArea: document.getElementById("bulk-leave-sidebar-area") as HTMLElement,
  btnBulkLeaveSidebar: document.getElementById("btn-bulk-leave-sidebar") as HTMLButtonElement,
  bulkLeaveConfirmSidebar: document.getElementById("bulk-leave-confirm-sidebar") as HTMLElement,
  bulkLeaveConfirmSidebarText: document.getElementById("bulk-leave-confirm-sidebar-text") as HTMLElement,
  btnBulkLeaveConfirmSidebar: document.getElementById("btn-bulk-leave-confirm-sidebar") as HTMLButtonElement,
  btnBulkLeaveCancelSidebar: document.getElementById("btn-bulk-leave-cancel-sidebar") as HTMLButtonElement,
  btnBulkLeaveBanner: document.getElementById("btn-bulk-leave-banner") as HTMLButtonElement,
  bulkLeaveConfirmBanner: document.getElementById("bulk-leave-confirm-banner") as HTMLElement,
  bulkLeaveConfirmBannerText: document.getElementById("bulk-leave-confirm-banner-text") as HTMLElement,
  btnBulkLeaveConfirmBanner: document.getElementById("btn-bulk-leave-confirm-banner") as HTMLButtonElement,
  btnBulkLeaveCancelBanner: document.getElementById("btn-bulk-leave-cancel-banner") as HTMLButtonElement,
  btnOpenSettings: document.getElementById("btn-open-settings") as HTMLButtonElement,
  settingsModal: document.getElementById("settings-modal") as HTMLElement,
  btnCloseSettings: document.getElementById("btn-close-settings") as HTMLButtonElement,
  settingsTabInvite: document.getElementById("settings-tab-invite") as HTMLButtonElement,
  settingsTabVoice: document.getElementById("settings-tab-voice") as HTMLButtonElement,
  settingsTabAdvanced: document.getElementById("settings-tab-advanced") as HTMLButtonElement,
  settingsTabPrompt: document.getElementById("settings-tab-prompt") as HTMLButtonElement,
  settingsTabRecording: document.getElementById("settings-tab-recording") as HTMLButtonElement,
  settingsPanelInvite: document.getElementById("settings-panel-invite") as HTMLElement,
  settingsPanelVoice: document.getElementById("settings-panel-voice") as HTMLElement,
  settingsPanelAdvanced: document.getElementById("settings-panel-advanced") as HTMLElement,
  settingsPanelPrompt: document.getElementById("settings-panel-prompt") as HTMLElement,
  settingsPanelRecording: document.getElementById("settings-panel-recording") as HTMLElement,
  recordingQualityBadge: document.getElementById("recording-quality-badge") as HTMLElement,
  recordingQualityGroup: document.getElementById("recording-quality-group") as HTMLElement,
  recordingQualityDesc: document.getElementById("recording-quality-desc") as HTMLElement,
  recordingSaveDirInput: document.getElementById("recording-save-dir-input") as HTMLInputElement,
  btnPickRecordingDir: document.getElementById("btn-pick-recording-dir") as HTMLButtonElement,
  btnOpenRecordingDir: document.getElementById("btn-open-recording-dir") as HTMLButtonElement,
  recordingDefaultDirHint: document.getElementById("recording-default-dir-hint") as HTMLElement,
  btnResetRecordingDir: document.getElementById("btn-reset-recording-dir") as HTMLButtonElement,
  btnSaveRecordingPrefs: document.getElementById("btn-save-recording-prefs") as HTMLButtonElement,
  recordingPrefsStatusBox: document.getElementById("recording-prefs-status-box") as HTMLElement,
  relayPromptShortcutState: document.getElementById("relay-prompt-shortcut-state") as HTMLElement,
  btnEditRelayPrompt: document.getElementById("btn-edit-relay-prompt") as HTMLButtonElement,
  relayPromptModeBadge: document.getElementById("relay-prompt-mode-badge") as HTMLElement,
  relayPromptTextarea: document.getElementById("relay-prompt-textarea") as HTMLTextAreaElement,
  relayPromptCharCount: document.getElementById("relay-prompt-char-count") as HTMLElement,
  btnResetRelayPrompt: document.getElementById("btn-reset-relay-prompt") as HTMLButtonElement,
  btnSaveRelayPrompt: document.getElementById("btn-save-relay-prompt") as HTMLButtonElement,
  relayPromptStatusBox: document.getElementById("relay-prompt-status-box") as HTMLElement,
  btnPendingApprovalsBadge: document.getElementById("btn-pending-approvals-badge") as HTMLButtonElement,
  btnOpenInviteMini: document.getElementById("btn-open-invite-mini") as HTMLButtonElement,
  participantConnectionStatus: document.getElementById("participant-connection-status") as HTMLElement,
  inviteEmptyState: document.getElementById("invite-empty-state") as HTMLElement,
  btnEmptyInviteAi: document.getElementById("btn-empty-invite-ai") as HTMLButtonElement,
  dropJoinBanner: document.getElementById("drop-join-banner") as HTMLElement,
  dropJoinBannerText: document.getElementById("drop-join-banner-text") as HTMLElement,
  btnAcceptDropJoin: document.getElementById("btn-accept-drop-join") as HTMLButtonElement,
  btnRejectDropJoin: document.getElementById("btn-reject-drop-join") as HTMLButtonElement,
  stageDropHoverOverlay: document.getElementById("stage-drop-hover-overlay") as HTMLElement,
  stageDropHoverLabel: document.getElementById("stage-drop-hover-label") as HTMLElement,
  stageDropArrivalFx: document.getElementById("stage-drop-arrival-fx") as HTMLElement,
  stageDropArrivalText: document.getElementById("stage-drop-arrival-text") as HTMLElement,
  stageCycloneWrap: document.querySelector(".stage-cyclone-wrap") as HTMLElement,
  noticeBanner: document.getElementById("notice-banner") as HTMLElement,
  stagePane: document.getElementById("stage-pane") as HTMLElement,
  stageGrid: document.getElementById("stage-grid") as HTMLElement,
  stageSubtitle: document.getElementById("stage-subtitle") as HTMLElement,
  stageSubtitleDot: document.getElementById("stage-subtitle-dot") as HTMLElement,
  stageSubtitleSpeaker: document.getElementById("stage-subtitle-speaker") as HTMLElement,
  stageSubtitleTag: document.getElementById("stage-subtitle-tag") as HTMLElement,
  stageSubtitleText: document.getElementById("stage-subtitle-text") as HTMLElement,
  postForm: document.getElementById("post-form") as HTMLFormElement,
  humanTurnBar: document.getElementById("human-turn-bar") as HTMLElement,
  humanTurnBadge: document.getElementById("human-turn-badge") as HTMLElement,
  btnHumanPass: document.getElementById("btn-human-pass") as HTMLButtonElement,
  btnHumanClose: document.getElementById("btn-human-close") as HTMLButtonElement,
  humanTargetChips: document.getElementById("human-target-chips") as HTMLElement,
  humanSpeakerBadge: document.getElementById("human-speaker-badge") as HTMLElement,
  speakerSelectWrap: document.getElementById("speaker-select-wrap") as HTMLElement,
  speakerSelect: document.getElementById("speaker-select") as HTMLSelectElement,
  postBodyInput: document.getElementById("post-body-input") as HTMLTextAreaElement,
  btnSubmitPost: document.getElementById("btn-submit-post") as HTMLButtonElement,
  composerSub: document.getElementById("composer-sub") as HTMLElement,
  simulateTtsFail: document.getElementById("simulate-tts-fail") as HTMLInputElement,
  footerThreadId: document.getElementById("footer-thread-id") as HTMLElement,
  diaryModal: document.getElementById("diary-modal") as HTMLElement,
  btnCloseDiary: document.getElementById("btn-close-diary") as HTMLButtonElement,
  diaryModeGroup: document.getElementById("diary-mode-group") as HTMLElement,
  diaryActorWrap: document.getElementById("diary-actor-wrap") as HTMLElement,
  diaryActorSelect: document.getElementById("diary-actor-select") as HTMLSelectElement,
  diaryRetractedWrap: document.getElementById("diary-retracted-wrap") as HTMLElement,
  diaryIncludeRetracted: document.getElementById("diary-include-retracted") as HTMLInputElement,
  diarySearchInput: document.getElementById("diary-search-input") as HTMLInputElement,
  diaryParticipantSelect: document.getElementById("diary-participant-select") as HTMLSelectElement,
  diaryEmotionSelect: document.getElementById("diary-emotion-select") as HTMLSelectElement,
  diaryDatePresetGroup: document.getElementById("diary-date-preset-group") as HTMLElement,
  diaryDateFrom: document.getElementById("diary-date-from") as HTMLInputElement,
  diaryDateTo: document.getElementById("diary-date-to") as HTMLInputElement,
  btnDiaryRefresh: document.getElementById("btn-diary-refresh") as HTMLButtonElement,
  diaryRetractConfirm: document.getElementById("diary-retract-confirm") as HTMLElement,
  diaryRetractTargetMeta: document.getElementById("diary-retract-target-meta") as HTMLElement,
  diaryRetractExcerpt: document.getElementById("diary-retract-excerpt") as HTMLElement,
  diaryRetractReason: document.getElementById("diary-retract-reason") as HTMLInputElement,
  btnDiaryRetractExecute: document.getElementById("btn-diary-retract-execute") as HTMLButtonElement,
  btnDiaryRetractCancel: document.getElementById("btn-diary-retract-cancel") as HTMLButtonElement,
  diaryRetractError: document.getElementById("diary-retract-error") as HTMLElement,
  diarySummaryText: document.getElementById("diary-summary-text") as HTMLElement,
  diaryNotice: document.getElementById("diary-notice") as HTMLElement,
  diaryList: document.getElementById("diary-list") as HTMLElement,
};

const EMOTION_IDLE_RESET_MS = 1200;
const emotionResetTimers = new Map<string, number>();
const avatarCutoutManager = new AvatarCutoutManager();

function clearEmotionResetTimer(speakerId: string): void {
  const existing = emotionResetTimers.get(speakerId);
  if (existing !== undefined) {
    window.clearTimeout(existing);
    emotionResetTimers.delete(speakerId);
  }
}

function scheduleEmotionNeutralReset(speakerId: string, immediate: boolean): void {
  clearEmotionResetTimer(speakerId);
  if (immediate) {
    if ((state.participantEmotions[speakerId] ?? "neutral") !== "neutral") {
      state.participantEmotions[speakerId] = "neutral";
      updateMouthSvgs();
    }
    return;
  }
  const timerId = window.setTimeout(() => {
    emotionResetTimers.delete(speakerId);
    if ((state.participantEmotions[speakerId] ?? "neutral") !== "neutral") {
      state.participantEmotions[speakerId] = "neutral";
      updateMouthSvgs();
    }
  }, EMOTION_IDLE_RESET_MS);
  emotionResetTimers.set(speakerId, timerId);
}

function resetAllEmotionsToNeutral(): void {
  for (const timerId of emotionResetTimers.values()) {
    window.clearTimeout(timerId);
  }
  emotionResetTimers.clear();
  let changed = false;
  for (const pid of Object.keys(state.participantEmotions)) {
    if (state.participantEmotions[pid] !== "neutral") {
      state.participantEmotions[pid] = "neutral";
      changed = true;
    }
  }
  if (changed) {
    updateMouthSvgs();
  }
}

const speechPlayer = new ChibiSpeechPlayer({
  onEngineStatus(phase, detail) {
    els.ttsEnginePill.textContent = `🔊 ${detail}`;
    els.ttsEnginePill.className = `pill tts-pill tts-${phase}`;
  },
  onLipSyncLevel(speakerId, level) {
    for (const key of Object.keys(state.lipSyncLevels)) {
      state.lipSyncLevels[key] = 0;
    }
    if (speakerId) {
      state.lipSyncLevels[speakerId] = level;
    }
    updateMouthSvgs();
  },
  onSegmentEmotionChange(speakerId, emotion) {
    clearEmotionResetTimer(speakerId);
    state.participantEmotions[speakerId] = emotion || "neutral";
    updateMouthSvgs();
  },
  onSpeechEnd(speakerId, cancelled) {
    scheduleEmotionNeutralReset(speakerId, cancelled);
  },
  async onRenderMascotSpeech(speakerId, text, emotion, engine) {
    if (engine === "irodori_cpu") {
      return invoke<RenderedMascotSpeech>("render_irodori_cpu_speech", {
        participantId: speakerId,
        text,
        emotion,
      });
    }
    return invoke<RenderedMascotSpeech>("render_mascot_speech", {
      participantId: speakerId,
      text,
      emotion,
    });
  },
  async onReportProgress(speechId, stage) {
    await invoke("report_speech_progress", { speechId, stage });
  },
  async onReportResult(speechId, status, durationMs, reason) {
    await invoke("report_speech_result", {
      payload: {
        speech_id: speechId,
        status,
        duration_ms: durationMs,
        reason,
      },
    });
  },
});

function showFormError(msg: string | null): void {
  if (!msg) {
    els.formError.textContent = "";
    els.formError.classList.add("hidden");
  } else {
    els.formError.textContent = msg;
    els.formError.classList.remove("hidden");
  }
}

function showMascotError(msg: string | null): void {
  if (!msg) {
    els.mascotError.textContent = "";
    els.mascotError.classList.add("hidden");
  } else {
    els.mascotError.textContent = msg;
    els.mascotError.classList.remove("hidden");
  }
}

function showNotice(msg: string | null): void {
  if (!msg) {
    els.noticeBanner.textContent = "";
    els.noticeBanner.classList.add("hidden");
  } else {
    els.noticeBanner.textContent = msg;
    els.noticeBanner.classList.remove("hidden");
  }
}

function showSceneEditError(msg: string | null): void {
  if (!msg) {
    els.sceneEditError.textContent = "";
    els.sceneEditError.classList.add("hidden");
  } else {
    els.sceneEditError.textContent = msg;
    els.sceneEditError.classList.remove("hidden");
  }
}

function normalizeSceneState(raw: Partial<SceneState> | null | undefined): SceneState {
  return {
    schema_version: raw?.schema_version || 2,
    background_kind:
      raw?.background_kind === "user" || raw?.background_kind === "user_video"
        ? raw.background_kind
        : "preset",
    background_id: raw?.background_id || DEFAULT_SCENE_STATE.background_id,
    dim_override:
      raw?.dim_override === "light" ||
      raw?.dim_override === "strong" ||
      raw?.dim_override === "off"
        ? raw.dim_override
        : "auto",
    blur_override:
      raw?.blur_override === "light" || raw?.blur_override === "strong"
        ? raw.blur_override
        : "off",
    speech_display_mode: raw?.speech_display_mode === "bubble" ? "bubble" : "subtitle",
    layout_preset:
      raw?.layout_preset === "auto_spotlight" || raw?.layout_preset === "custom"
        ? raw.layout_preset
        : "auto_even",
    cast_placements: Array.isArray(raw?.cast_placements)
      ? raw.cast_placements.map((p) => clampCastPlacement(p))
      : [],
    log_layout: clampLogPanelLayout(raw?.log_layout),
  };
}

function scenesEqual(a: SceneState, b: SceneState): boolean {
  return (
    a.background_kind === b.background_kind &&
    a.background_id === b.background_id &&
    a.dim_override === b.dim_override &&
    a.blur_override === b.blur_override &&
    a.speech_display_mode === b.speech_display_mode &&
    a.layout_preset === b.layout_preset &&
    JSON.stringify(a.cast_placements) === JSON.stringify(b.cast_placements) &&
    JSON.stringify(a.log_layout) === JSON.stringify(b.log_layout)
  );
}

const LOBBY_SCENE_STORAGE_KEY = "ai_on_stage_lobby_scene_v2";
const DEFAULT_LOBBY_SCENE_STATE: SceneState = {
  ...DEFAULT_SCENE_STATE,
  background_kind: "preset",
  background_id: "preset_pop_room_video",
};

function loadSavedLobbyScene(): SceneState {
  try {
    const raw = window.localStorage.getItem(LOBBY_SCENE_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<SceneState>;
      const normalized = normalizeSceneState(parsed);
      if (parsed && typeof parsed.background_id === "string" && parsed.background_id.trim()) {
        return normalized;
      }
    }
  } catch {
    // localStorage 読込失敗時は既定ロビー背景へフォールバック
  }
  const fallback = normalizeSceneState(DEFAULT_LOBBY_SCENE_STATE);
  const key = sceneKeyFromState(fallback);
  const savedLayout = state.savedSceneLayouts[key];
  if (savedLayout) {
    return normalizeSceneState({
      ...fallback,
      dim_override: savedLayout.dim_override,
      blur_override: savedLayout.blur_override,
      speech_display_mode: savedLayout.speech_display_mode,
      layout_preset: savedLayout.layout_preset,
      cast_placements: savedLayout.cast_placements,
      log_layout: savedLayout.log_layout,
    });
  }
  return fallback;
}

function saveLobbyScene(scene: SceneState): void {
  try {
    window.localStorage.setItem(
      LOBBY_SCENE_STORAGE_KEY,
      JSON.stringify(normalizeSceneState(scene)),
    );
  } catch {
    // localStorage 書き込み失敗時は無視
  }
}

function extractLatestThreadScene(detail: ThreadDetail | null): SceneState {
  const evs = detail?.scene_events;
  if (!evs || evs.length === 0) {
    return normalizeSceneState(DEFAULT_SCENE_STATE);
  }
  const last = evs[evs.length - 1];
  return normalizeSceneState(last);
}

function presetIconFor(bgId: string): string {
  switch (bgId) {
    case "preset_cyberspace_video":
    case "preset_pop_room_video":
      return "🎬";
    case "preset_stage_dark":
      return "🌌";
    case "preset_warm_lounge":
      return "🌅";
    case "preset_daylight_sky":
      return "☀️";
    case "preset_board_minimal":
      return "📋";
    default:
      return "🖼";
  }
}

function renderSceneEditControlsState(): void {
  const sc = state.activeScene;
  const bgBtns = els.sceneBgList.querySelectorAll<HTMLButtonElement>(".bg-chip");
  for (const btn of bgBtns) {
    const match =
      btn.dataset.bgKind === sc.background_kind && btn.dataset.bgId === sc.background_id;
    btn.classList.toggle("active", match);
    btn.setAttribute("aria-pressed", String(match));
  }
  const dimBtns = els.sceneDimGroup.querySelectorAll<HTMLButtonElement>("[data-dim-override]");
  for (const btn of dimBtns) {
    const match = btn.dataset.dimOverride === sc.dim_override;
    btn.classList.toggle("active", match);
    btn.setAttribute("aria-pressed", String(match));
  }
  const blurBtns = els.sceneBlurGroup.querySelectorAll<HTMLButtonElement>("[data-blur-override]");
  for (const btn of blurBtns) {
    const match = btn.dataset.blurOverride === sc.blur_override;
    btn.classList.toggle("active", match);
    btn.setAttribute("aria-pressed", String(match));
  }
  const modeBtns = els.sceneSpeechGroup.querySelectorAll<HTMLButtonElement>("[data-speech-mode]");
  for (const btn of modeBtns) {
    const match = btn.dataset.speechMode === sc.speech_display_mode;
    btn.classList.toggle("active", match);
    btn.setAttribute("aria-pressed", String(match));
  }
  const layoutBtns = els.sceneLayoutGroup.querySelectorAll<HTMLButtonElement>("[data-layout-preset]");
  for (const btn of layoutBtns) {
    const match = btn.dataset.layoutPreset === sc.layout_preset;
    btn.classList.toggle("active", match);
    btn.setAttribute("aria-pressed", String(match));
  }
  const logBtns = els.sceneLogModeGroup.querySelectorAll<HTMLButtonElement>("[data-log-mode]");
  for (const btn of logBtns) {
    const match = btn.dataset.logMode === sc.log_layout.mode;
    btn.classList.toggle("active", match);
    btn.setAttribute("aria-pressed", String(match));
  }
}

function renderSceneBgList(): void {
  els.sceneBgList.innerHTML = "";
  const items =
    state.backgrounds.length > 0 ? state.backgrounds : FALLBACK_PRESET_BACKGROUNDS;
  for (const item of items) {
    const icon =
      item.background_kind === "preset"
        ? presetIconFor(item.background_id)
        : item.background_kind === "user_video"
          ? "🎬"
          : "🖼";
    const titleText =
      item.background_kind === "user_video"
        ? `背景動画 (${item.background_id}${item.width && item.height ? ` / ${item.width}x${item.height}` : ""}${item.duration_ms ? ` / ${Math.round(item.duration_ms / 1000)}s` : ""})`
        : item.background_kind === "user"
          ? `ユーザー背景 (${item.background_id}${item.width && item.height ? ` / ${item.width}x${item.height}` : ""})`
          : item.label;

    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "bg-chip";
    btn.dataset.bgKind = item.background_kind;
    btn.dataset.bgId = item.background_id;
    btn.textContent = `${icon} ${item.label}`;
    btn.title = titleText;

    if (item.background_kind === "preset") {
      els.sceneBgList.appendChild(btn);
    } else {
      const wrap = document.createElement("span");
      wrap.className = "bg-chip-wrap";
      const del = document.createElement("button");
      del.type = "button";
      del.className = "bg-chip-del";
      del.dataset.deleteBgId = item.background_id;
      del.dataset.deleteBgLabel = item.label;
      del.title = `ユーザー背景「${item.label}」を削除`;
      del.setAttribute("aria-label", `ユーザー背景「${item.label}」を削除`);
      del.textContent = "×";
      wrap.appendChild(btn);
      wrap.appendChild(del);
      els.sceneBgList.appendChild(wrap);
    }
  }
  renderSceneEditControlsState();
}

function applyBackdropTreatment(
  metrics: LuminanceMetrics | null,
  dimOverride: DimOverride,
  blurOverride: BlurOverride,
  isVideo: boolean,
): void {
  state.lastLuminanceMetrics = metrics;
  const treatment = evaluateBackdropTreatment(metrics, dimOverride, blurOverride, isVideo);
  els.stageBgOverlay.style.backgroundColor = `rgba(15, 23, 42, ${treatment.overlayOpacity.toFixed(2)})`;
  const filterStr = treatment.blurPx > 0 ? `blur(${treatment.blurPx}px)` : "none";
  els.stageBgImg.style.filter = filterStr;
  els.stageBgVideo.style.filter = filterStr;

  const autoLabelMap: Record<typeof treatment.autoLevel, string> = {
    dark: "暗め",
    medium: "中間",
    bright: "明るい（自動暗転）",
    fallback: "既定フォールバック",
  };
  const overrideLabelMap: Record<DimOverride, string> = {
    auto: "自動",
    light: "弱",
    strong: "強",
    off: "なし",
  };
  const metricText = metrics
    ? ` 平均${Math.round(metrics.meanL * 100)}%/上位${Math.round(metrics.top10L * 100)}%`
    : "";
  const videoTag = isVideo ? " 🎬動画+暗転" : "";
  const manualSuffix =
    dimOverride !== "auto" ? ` → 手動:${overrideLabelMap[dimOverride]}` : "";
  els.sceneLuminanceHint.textContent = `判定: ${autoLabelMap[treatment.autoLevel]}${metricText}${videoTag}${manualSuffix}`;
}

function releaseStageBgVideo(): void {
  if (!els.stageBgVideo.classList.contains("hidden") || els.stageBgVideo.getAttribute("src")) {
    els.stageBgVideo.pause();
    els.stageBgVideo.removeAttribute("src");
    els.stageBgVideo.load();
    els.stageBgVideo.classList.add("hidden");
  }
}

function resolveParticipantSpriteDisplay(
  participantId: string,
  requestedMode?: CastDisplayMode,
): {
  effectiveMode: "bust" | "circle";
  spriteUrl: string | null;
  hasSprites: boolean;
  cutoutUnsuitable: boolean;
} {
  if (reader?.scene?.hasAvatarSprites) {
    const hasSprites = reader.scene.hasAvatarSprites(participantId);
    return {
      effectiveMode: resolveEffectiveCastDisplayMode(requestedMode, hasSprites, false),
      spriteUrl: null,
      hasSprites,
      cutoutUnsuitable: false,
    };
  }
  if (state.customAvatars.has(participantId)) {
    return {
      effectiveMode: "circle",
      spriteUrl: null,
      hasSprites: false,
      cutoutUnsuitable: false,
    };
  }
  const entry = state.avatarSprites.get(participantId);
  if (!entry || entry.sprites.length === 0) {
    return {
      effectiveMode: "circle",
      spriteUrl: null,
      hasSprites: false,
      cutoutUnsuitable: false,
    };
  }
  const level = state.lipSyncLevels[participantId] ?? 0;
  const emo = state.participantEmotions[participantId] ?? "neutral";
  const sprite = resolveAvatarSpriteEntry(entry.sprites, emo, level);
  if (!sprite) {
    return {
      effectiveMode: "circle",
      spriteUrl: null,
      hasSprites: false,
      cutoutUnsuitable: false,
    };
  }
  const normalizedReq = normalizeCastDisplayMode(requestedMode);
  if (normalizedReq === "circle") {
    return {
      effectiveMode: "circle",
      spriteUrl: sprite.data_url,
      hasSprites: true,
      cutoutUnsuitable: false,
    };
  }

  const cached = avatarCutoutManager.ensureCutout(
    participantId,
    entry.revision,
    sprite.emotion,
    sprite.mouth,
    sprite.data_url,
    () => {
      applyCastPlacementsToDom();
      updateMouthSvgs();
    },
  );
  if (!cached) {
    // 初回 1 枚目の切り抜き計算中（~15ms）は白い四角のチラつきを避けるため一時的に円形を維持
    return {
      effectiveMode: "circle",
      spriteUrl: sprite.data_url,
      hasSprites: true,
      cutoutUnsuitable: false,
    };
  }
  const unsuitable = cached.status === "unsuitable_opaque";
  const effectiveMode = resolveEffectiveCastDisplayMode(normalizedReq, true, unsuitable);
  return {
    effectiveMode,
    spriteUrl: effectiveMode === "bust" ? cached.url : sprite.data_url,
    hasSprites: true,
    cutoutUnsuitable: unsuitable,
  };
}

function applyCastPlacementsToDom(): void {
  const effective = getEffectiveStageParticipants();
  const seen = new Set<string>();
  const unique: Participant[] = [];
  for (const p of effective) {
    if (seen.has(p.participant_id)) continue;
    seen.add(p.participant_id);
    unique.push(p);
  }
  const placements = resolveCastPlacements(unique, state.activeScene);
  const pMap = new Map(placements.map((pl) => [pl.participant_id, pl]));

  if (state.selectedCastId && !pMap.has(state.selectedCastId)) {
    state.selectedCastId = unique[0]?.participant_id ?? null;
  }

  const cards = els.stageGrid.querySelectorAll<HTMLElement>(".stage-card");
  for (const card of cards) {
    const pid = card.dataset.participantId;
    if (!pid) continue;
    const pl = pMap.get(pid);
    if (pl) {
      card.style.setProperty("--cast-x", String(pl.x_pct));
      card.style.setProperty("--cast-y", String(pl.y_pct));
      card.style.setProperty("--cast-scale", String(pl.scale));
      card.style.setProperty("--cast-z", String(pl.z_index));
    }
    const reqMode = normalizeCastDisplayMode(pl?.display_mode);
    const displayInfo = resolveParticipantSpriteDisplay(pid, reqMode);
    card.dataset.requestedDisplayMode = reqMode;
    card.dataset.displayMode = displayInfo.effectiveMode;
    card.classList.toggle("mode-bust", displayInfo.effectiveMode === "bust");
    card.classList.toggle("mode-circle", displayInfo.effectiveMode === "circle");
    const img = card.querySelector<HTMLImageElement>(".avatar-sprite-img");
    if (img && displayInfo.spriteUrl && img.src !== displayInfo.spriteUrl) {
      img.src = displayInfo.spriteUrl;
    }
    syncScanlineMask(card, displayInfo.effectiveMode === "bust" ? displayInfo.spriteUrl : null);
    card.classList.toggle("is-selected", Boolean(state.editMode && state.selectedCastId === pid));
  }

  const selPid = state.selectedCastId ?? unique[0]?.participant_id ?? null;
  const selParticipant = unique.find((p) => p.participant_id === selPid);
  const selPlacement = selPid ? pMap.get(selPid) : null;
  if (selParticipant && selPlacement) {
    const reqMode = normalizeCastDisplayMode(selPlacement.display_mode);
    const selDisplay = resolveParticipantSpriteDisplay(selParticipant.participant_id, reqMode);
    const modeTag = selDisplay.effectiveMode === "bust" ? "住人" : "円形";
    els.selectedCastName.textContent = `選択: ${selParticipant.display_name} (${modeTag} / ${Math.round(selPlacement.scale * 100)}% / Z:${selPlacement.z_index})`;

    const modeBtns = els.castDisplayModeGroup.querySelectorAll<HTMLButtonElement>("[data-cast-display-mode]");
    for (const btn of modeBtns) {
      const m = btn.dataset.castDisplayMode as CastDisplayMode | undefined;
      btn.classList.toggle("active", m === reqMode);
      if (m === "bust") {
        btn.disabled = !selDisplay.hasSprites || selDisplay.cutoutUnsuitable;
        btn.title = !selDisplay.hasSprites
          ? "立ち絵なし参加者は円形固定です"
          : selDisplay.cutoutUnsuitable
            ? "この画像は自動切り抜き不適合のため円形表示に固定されています"
            : "円形から飛び出した上半身住人表示（足元影付き）";
      } else {
        btn.disabled = false;
      }
    }
  } else {
    els.selectedCastName.textContent = "選択: なし";
    const modeBtns = els.castDisplayModeGroup.querySelectorAll<HTMLButtonElement>("[data-cast-display-mode]");
    for (const btn of modeBtns) {
      btn.classList.toggle("active", btn.dataset.castDisplayMode === "auto");
      btn.disabled = true;
    }
  }
}

function applyLogLayoutVisual(rawLayout: LogPanelLayout): void {
  const layout = clampLogPanelLayout(rawLayout);
  state.logDrawer.open = layout.open;
  els.workspace.dataset.logMode = layout.mode;
  els.workspace.dataset.drawerOpen = String(layout.open);
  els.workspace.style.setProperty(
    "--log-dock-w",
    `${layout.mode === "dock_bottom" ? 390 : layout.dock_size}px`,
  );
  els.workspace.style.setProperty(
    "--log-dock-h",
    `${layout.mode === "dock_bottom" ? layout.dock_size : 240}px`,
  );
  els.workspace.style.setProperty("--log-fx", String(layout.float_x_pct));
  els.workspace.style.setProperty("--log-fy", String(layout.float_y_pct));
  els.workspace.style.setProperty("--log-fw", String(layout.float_w_pct));
  els.workspace.style.setProperty("--log-fh", String(layout.float_h_pct));
  els.logFloatResizer.classList.toggle(
    "hidden",
    !(state.editMode && !state.replay.active && layout.mode === "floating"),
  );
  syncLogDrawerLayout();
}

async function applySceneVisual(rawScene: SceneState): Promise<void> {
  const scene = normalizeSceneState(rawScene);
  state.activeScene = scene;
  renderSceneEditControlsState();
  applyCastPlacementsToDom();
  applyLogLayoutVisual(scene.log_layout);
  reader?.scene?.onSceneApplied?.(scene);

  const nonce = ++state.sceneApplyNonce;
  let targetUrl = "/backgrounds/preset_stage_dark.webp";
  let isVideo = scene.background_kind === "user_video";
  let missingUserBg = false;

  if (scene.background_kind === "preset") {
    const matched = state.backgrounds.find(
      (b) => b.background_kind === "preset" && b.background_id === scene.background_id,
    );
    const fallbackMatched = FALLBACK_PRESET_BACKGROUNDS.find(
      (b) => b.background_id === scene.background_id,
    );
    const presetMeta = matched ?? fallbackMatched;
    targetUrl =
      presetMeta?.preset_url ??
      `/backgrounds/${encodeURIComponent(scene.background_id)}.webp`;
    if (
      presetMeta?.mime?.startsWith("video/") ||
      targetUrl.endsWith(".mp4") ||
      targetUrl.endsWith(".webm")
    ) {
      isVideo = true;
    }
  } else if (reader?.scene) {
    const resolved = await reader.scene.resolveMediaUrl(
      scene.background_id,
      scene.background_kind,
    );
    if (nonce !== state.sceneApplyNonce) return;
    if (resolved) {
      targetUrl = resolved;
    } else {
      missingUserBg = true;
      isVideo = false;
    }
  } else if (state.stageClient) {
    const resolved = await state.stageClient.resolveUserMediaUrl(
      scene.background_id,
      scene.background_kind,
    );
    if (nonce !== state.sceneApplyNonce) return;
    if (resolved) {
      targetUrl = resolved;
    } else {
      missingUserBg = true;
      isVideo = false;
    }
  } else {
    missingUserBg = true;
    isVideo = false;
  }

  if (missingUserBg) {
    els.stageBgMissing.textContent =
      "⚠ 記録されていたユーザー背景素材が見つからないため既定背景を表示しています";
    els.stageBgMissing.classList.remove("hidden");
  } else {
    els.stageBgMissing.textContent = "";
    els.stageBgMissing.classList.add("hidden");
  }

  if (isVideo) {
    els.stageBgImg.classList.add("hidden");
    els.stageBgVideo.classList.remove("hidden");
    els.stageBgVideo.muted = true;
    els.stageBgVideo.loop = true;
    els.stageBgVideo.playsInline = true;
    els.stageBgVideo.autoplay = true;

    if (
      targetUrl === state.appliedBgUrl &&
      state.appliedBgKind === "user_video" &&
      els.stageBgVideo.readyState >= 2
    ) {
      els.stageBgVideo.classList.remove("is-fading");
      applyBackdropTreatment(
        state.lastLuminanceMetrics,
        scene.dim_override,
        scene.blur_override,
        true,
      );
      if (els.stageBgVideo.paused) {
        void els.stageBgVideo.play().catch(() => {});
      }
      return;
    }

    state.appliedBgUrl = targetUrl;
    state.appliedBgKind = "user_video";
    applyBackdropTreatment(
      state.lastLuminanceMetrics,
      scene.dim_override,
      scene.blur_override,
      true,
    );
    els.stageBgVideo.classList.add("is-fading");
    els.stageBgVideo.onloadeddata = () => {
      if (nonce !== state.sceneApplyNonce) return;
      els.stageBgVideo.classList.remove("is-fading");
      const metrics = analyzeVideoElementLuminance(els.stageBgVideo);
      applyBackdropTreatment(
        metrics,
        state.activeScene.dim_override,
        state.activeScene.blur_override,
        true,
      );
      void els.stageBgVideo.play().catch(() => {});
    };
    els.stageBgVideo.onerror = () => {
      if (nonce !== state.sceneApplyNonce) return;
      releaseStageBgVideo();
      els.stageBgImg.classList.remove("hidden");
      els.stageBgMissing.textContent =
        "⚠ 背景動画の再生に失敗したため既定背景を表示しています";
      els.stageBgMissing.classList.remove("hidden");
      state.appliedBgKind = "preset";
      state.appliedBgUrl = "/backgrounds/preset_stage_dark.webp";
      els.stageBgImg.src = state.appliedBgUrl;
    };
    els.stageBgVideo.src = targetUrl;
    els.stageBgVideo.load();
    void els.stageBgVideo.play().catch(() => {});
    return;
  }

  // 画像（プリセットまたはユーザー画像）
  releaseStageBgVideo();
  els.stageBgImg.classList.remove("hidden");

  if (
    targetUrl === state.appliedBgUrl &&
    state.appliedBgKind !== "user_video" &&
    els.stageBgImg.complete &&
    els.stageBgImg.naturalWidth > 0
  ) {
    els.stageBgImg.classList.remove("is-fading");
    applyBackdropTreatment(
      analyzeImageElementLuminance(els.stageBgImg),
      scene.dim_override,
      scene.blur_override,
      false,
    );
    return;
  }

  state.appliedBgUrl = targetUrl;
  state.appliedBgKind = scene.background_kind;
  els.stageBgImg.classList.add("is-fading");

  const finalizeLoad = () => {
    if (nonce !== state.sceneApplyNonce) return;
    els.stageBgImg.classList.remove("is-fading");
    applyBackdropTreatment(
      analyzeImageElementLuminance(els.stageBgImg),
      state.activeScene.dim_override,
      state.activeScene.blur_override,
      false,
    );
  };

  els.stageBgImg.onload = finalizeLoad;
  els.stageBgImg.onerror = () => {
    if (nonce !== state.sceneApplyNonce) return;
    els.stageBgImg.classList.remove("is-fading");
    if (targetUrl !== "/backgrounds/preset_stage_dark.webp") {
      state.appliedBgUrl = "/backgrounds/preset_stage_dark.webp";
      state.appliedBgKind = "preset";
      els.stageBgMissing.textContent =
        "⚠ 背景画像の読み込みに失敗したため既定背景を表示しています";
      els.stageBgMissing.classList.remove("hidden");
      els.stageBgImg.onload = finalizeLoad;
      els.stageBgImg.onerror = null;
      els.stageBgImg.src = "/backgrounds/preset_stage_dark.webp";
    } else {
      applyBackdropTreatment(
        analyzeImageElementLuminance(els.stageBgImg),
        state.activeScene.dim_override,
        state.activeScene.blur_override,
        false,
      );
    }
  };
  els.stageBgImg.src = targetUrl;

  if (els.stageBgImg.complete && els.stageBgImg.naturalWidth > 0) {
    finalizeLoad();
  }
}

function updateLiveScene(
  patch: Partial<SceneState>,
  options?: {
    persistSceneLayout?: boolean;
    restoreSavedForBgSwitch?: boolean;
    skipLobbySave?: boolean;
  },
): void {
  if (state.replay.active) {
    showSceneEditError(
      "振り返り再生中は場面編集を保存できません（再生を終了してから編集してください）",
    );
    return;
  }
  showSceneEditError(null);
  const prevMode = state.liveScene.speech_display_mode;

  let merged: SceneState = normalizeSceneState({
    ...state.liveScene,
    ...patch,
    schema_version: 2,
  });

  // 背景切替時: 該当場面（scene_key）に保存済みレイアウトがあれば既定値として復元する
  if (options?.restoreSavedForBgSwitch) {
    const key = sceneKeyFromState(merged);
    const saved = state.savedSceneLayouts[key];
    if (saved) {
      merged = normalizeSceneState({
        ...merged,
        dim_override: saved.dim_override,
        blur_override: saved.blur_override,
        speech_display_mode: saved.speech_display_mode,
        layout_preset: saved.layout_preset,
        cast_placements: saved.cast_placements,
        log_layout: saved.log_layout,
      });
    }
  }

  state.liveScene = merged;
  void applySceneVisual(merged);

  // ユーザーが明示的に言葉表示形式を切り替えた場合のみ、表示中の発話へ即時反映
  if (merged.speech_display_mode !== prevMode && state.activeSpeechDisplay) {
    const resolved = resolveEffectiveSpeechMode(
      merged.speech_display_mode,
      state.activeSpeechDisplay.text,
    );
    state.activeSpeechDisplay = {
      ...state.activeSpeechDisplay,
      mode: resolved.mode,
      overflowed: resolved.overflowedToSubtitle,
    };
    renderSpeechDisplay();
  }

  if (state.scenePersistTimer !== null) {
    window.clearTimeout(state.scenePersistTimer);
    state.scenePersistTimer = null;
  }
  const threadId = state.currentThread?.meta.thread_id;
  const snapshot: SceneState = normalizeSceneState(merged);
  if (reader?.scene) {
    // Save personal state immediately and let platform.ts queue/serialize server sharing per thread.
    reader.scene.saveScene(threadId ?? null, snapshot, patch);
    return;
  }
  if (!state.stageClient) {
    return;
  }
  const shouldSaveLayout = options?.persistSceneLayout !== false;
  const sceneKey = sceneKeyFromState(snapshot);

  // Issue #57: ロビー表示中（threadId なし）の場面編集はロビー専用設定として永続保存する
  if (!threadId && !options?.skipLobbySave) {
    saveLobbyScene(snapshot);
  }

  state.scenePersistTimer = window.setTimeout(() => {
    state.scenePersistTimer = null;
    if (!state.stageClient || state.replay.active) return;
    if (threadId) {
      void state.stageClient.setThreadScene(threadId, snapshot, "human").catch((err) => {
        showSceneEditError(`場面の保存に失敗しました（会話は継続します）: ${String(err)}`);
      });
    }
    if (shouldSaveLayout) {
      void state.stageClient
        .saveSceneLayout(sceneKey, snapshot)
        .then((saved) => {
          state.savedSceneLayouts[sceneKey] = saved;
        })
        .catch(() => {
          // 場面既定保存失敗でも会話と表示は止めない
        });
    }
  }, 250);
}

function getCurrentResolvedCastPlacements(): CastPlacement[] {
  const seen = new Set<string>();
  const unique: Participant[] = [];
  for (const p of getEffectiveStageParticipants()) {
    if (seen.has(p.participant_id)) continue;
    seen.add(p.participant_id);
    unique.push(p);
  }
  return resolveCastPlacements(unique, state.liveScene);
}

function mutateSelectedCast(mutator: (p: CastPlacement) => CastPlacement): void {
  if (state.replay.active) return;
  const current = getCurrentResolvedCastPlacements();
  if (current.length === 0) return;
  const targetId =
    state.selectedCastId && current.some((c) => c.participant_id === state.selectedCastId)
      ? state.selectedCastId
      : current[0].participant_id;
  state.selectedCastId = targetId;
  const nextPlacements = current.map((p) =>
    p.participant_id === targetId ? clampCastPlacement(mutator(p)) : p,
  );
  updateLiveScene({
    layout_preset: "custom",
    cast_placements: nextPlacements,
  });
}

function mutateSelectedCastDisplayMode(mode: CastDisplayMode): void {
  if (state.replay.active) return;
  const current = getCurrentResolvedCastPlacements();
  if (current.length === 0) return;
  const targetId =
    state.selectedCastId && current.some((c) => c.participant_id === state.selectedCastId)
      ? state.selectedCastId
      : current[0].participant_id;
  state.selectedCastId = targetId;
  const nextPlacements = current.map((p) =>
    p.participant_id === targetId
      ? clampCastPlacement({ ...p, display_mode: normalizeCastDisplayMode(mode) })
      : p,
  );
  // 自動配置プリセット（等分・スポット）を崩さずに表示形式だけを保存・記録する
  updateLiveScene({
    cast_placements: nextPlacements,
  });
}

function applyCastAlignment(op: CastAlignOperation): void {
  if (state.replay.active) return;
  const current = getCurrentResolvedCastPlacements();
  if (current.length === 0) return;
  const aligned = alignCastPlacements(current, op);
  updateLiveScene({
    layout_preset: "custom",
    cast_placements: aligned,
  });
}

function setEditMode(open: boolean): void {
  state.editMode = open;
  document.body.classList.toggle("edit-mode", open);
  els.sceneEditBar.classList.toggle("hidden", !open);
  els.stageGridOverlay.classList.toggle("hidden", !(open && state.gridVisible));
  els.btnToggleEdit.setAttribute("aria-pressed", String(open));
  els.btnToggleEdit.textContent = open ? "✏️ 場面編集（開）" : "✏️ 場面編集";
  els.btnImmersiveEdit.textContent = open ? "✏️ 編集閉" : "✏️ 編集";
  if (open && !state.selectedCastId && state.participants.length > 0) {
    state.selectedCastId = state.participants[0].participant_id;
  }
  if (!open) {
    showSceneEditError(null);
  }
  applyCastPlacementsToDom();
  applyLogLayoutVisual(state.activeScene.log_layout);
}

function syncLogDrawerLayout(): void {
  const isNarrow = window.innerWidth <= 960;
  if (isNarrow && !state.wasNarrowViewport) {
    els.sidebar.classList.add("collapsed");
  }
  state.wasNarrowViewport = isNarrow;
  const placement = resolveLogDrawerPlacement(window.innerWidth, window.innerHeight);
  state.logDrawer.placement = placement;
  els.workspace.dataset.drawerPlacement = placement;
  els.workspace.dataset.drawerOpen = String(state.logDrawer.open);
  els.btnToggleLog.setAttribute("aria-pressed", String(state.logDrawer.open));
  els.btnToggleLog.textContent = state.logDrawer.open ? "📋 ログ（開）" : "📋 ログ";
  els.btnImmersiveLog.textContent = state.logDrawer.open ? "📋 ログ閉" : "📋 ログ";
}

function setLogDrawerOpen(open: boolean): void {
  state.logDrawer.open = open;
  if (reader?.scene) {
    // Treat log open/close in Web mode as ephemeral viewing state, never a saved personal override.
    const nextLayout = clampLogPanelLayout({ ...state.liveScene.log_layout, open });
    state.liveScene = { ...state.liveScene, log_layout: nextLayout };
    state.activeScene = { ...state.activeScene, log_layout: nextLayout };
    applyLogLayoutVisual(nextLayout);
  } else if (!state.replay.active) {
    updateLiveScene(
      {
        log_layout: { ...state.liveScene.log_layout, open },
      },
      { skipLobbySave: !state.currentThread },
    );
  } else {
    els.workspace.dataset.drawerOpen = String(open);
    syncLogDrawerLayout();
  }
  if (open && state.logDrawer.autoFollow) {
    window.requestAnimationFrame(() => {
      els.boardScroll.scrollTop = els.boardScroll.scrollHeight;
    });
  }
}

function hasActiveDraftOrFocus(): boolean {
  const active = document.activeElement;
  if (active === els.postBodyInput || active === els.topicInput) {
    return true;
  }
  if (els.postBodyInput.value.trim().length > 0) {
    return true;
  }
  if (els.topicInput.value.trim().length > 0) {
    return true;
  }
  return false;
}

function setImmersiveMode(active: boolean, auto = false): void {
  const sessionActive =
    state.relayStatus.running ||
    state.demoRunning ||
    state.replay.active ||
    Boolean(state.speechStatus.speaking_speech_id) ||
    state.speechStatus.queue_len > 0;
  state.immersiveMode = active;
  state.immersiveAutoEntered = active ? auto : false;
  if (!auto) {
    if (!active && sessionActive) {
      state.immersiveDismissedForSession = true;
    } else if (active) {
      state.immersiveDismissedForSession = false;
    }
  }
  document.body.classList.toggle("immersive-mode", active);
  els.immersiveFab.classList.toggle("hidden", !active);
  els.btnToggleImmersive.setAttribute("aria-pressed", String(active));
  els.btnImmersiveStop.disabled = els.btnStop.disabled;

  if (state.immersiveHintTimer !== null) {
    window.clearTimeout(state.immersiveHintTimer);
    state.immersiveHintTimer = null;
  }
  if (active && !state.immersiveHintShown) {
    state.immersiveHintShown = true;
    els.immersiveEscHint.classList.remove("hidden");
    state.immersiveHintTimer = window.setTimeout(() => {
      els.immersiveEscHint.classList.add("hidden");
      state.immersiveHintTimer = null;
    }, 4500);
  } else if (!active) {
    els.immersiveEscHint.classList.add("hidden");
  }
}

function syncAutoImmersiveState(): void {
  // Manual turn checks and replies must stay reachable on the hosted stage.
  if (reader) return;
  // Issue #57: 会場ロビー表示中（スレッド未選択）は自動没入へ切り替えない
  const sessionStarted =
    Boolean(state.currentThread) &&
    (state.relayStatus.running || state.demoRunning || state.replay.active);
  const speechStillActive =
    Boolean(state.currentThread) &&
    (Boolean(state.speechStatus.speaking_speech_id) || state.speechStatus.queue_len > 0);
  const decision = computeAutoImmersiveTransition({
    immersiveMode: state.immersiveMode,
    immersiveAutoEntered: state.immersiveAutoEntered,
    dismissedForSession: state.immersiveDismissedForSession,
    sessionStarted,
    speechStillActive,
    hasDraftOrFocus: hasActiveDraftOrFocus(),
    recordingActive: stageRecorder.isRecording(),
  });
  state.immersiveDismissedForSession = decision.nextDismissedForSession;
  if (decision.changed) {
    setImmersiveMode(decision.nextImmersiveMode, decision.nextAutoEntered);
  }
}

function renderSpeechDisplay(): void {
  renderStageSpeechDisplay(els, state.activeSpeechDisplay);
}

function setLiveSpeechDisplay(
  postId: string | null,
  speakerId: string,
  speakerName: string,
  accentColor: string,
  text: string,
  speaking: boolean,
): void {
  const cleanText = text.trim();
  if (!cleanText) return;
  const resolved = resolveEffectiveSpeechMode(
    state.liveScene.speech_display_mode,
    cleanText,
  );
  state.activeSpeechDisplay = {
    postId,
    speakerId,
    speakerName,
    accentColor: accentColor || "#fb923c",
    text: cleanText,
    mode: resolved.mode,
    overflowed: resolved.overflowedToSubtitle,
    speaking,
  };
  renderSpeechDisplay();
}

async function stopStageAction(): Promise<void> {
  if (stageRecorder.isRecording()) {
    await stopAndSaveStageRecording(false);
  }
  if (state.replay.active) {
    exitReplayMode();
  }
  resetAllEmotionsToNeutral();
  try {
    await invoke("stop_stage", {
      threadId: state.currentThread?.meta.thread_id ?? null,
    });
  } catch (err) {
    showNotice(String(err));
  }
}

function showCapApprovalError(msg: string | null): void {
  if (!msg) {
    els.capApprovalError.textContent = "";
    els.capApprovalError.classList.add("hidden");
  } else {
    els.capApprovalError.textContent = msg;
    els.capApprovalError.classList.remove("hidden");
  }
}

function syncInviteTabUi(): void {
  const tab = state.inviteTab;
  els.invitePanelCodex.classList.toggle("hidden", tab !== "codex");
  els.invitePanelClaude.classList.toggle("hidden", tab !== "claude");
  els.invitePanelHttp.classList.toggle("hidden", tab !== "http");
  els.inviteTabGroup.querySelectorAll<HTMLButtonElement>("[data-invite-tab]").forEach((btn) => {
    const active = btn.dataset.inviteTab === tab;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-selected", active ? "true" : "false");
  });
}

function renderMcpCard(): void {
  syncInviteTabUi();
  const m = state.mcpStatus;
  if (!m || !m.running) {
    els.mcpStatusTag.textContent = "停止";
    els.mcpEndpointUrl.textContent = "未起動";
    els.mcpTokenMasked.textContent = "—";
    els.btnCopyMcpUrl.disabled = true;
    els.btnCopyMcpToken.disabled = true;
    els.btnCopyJoinGuide.disabled = true;
    els.joinStep3Status.textContent = "MCP サーバー停止中";
    return;
  }
  els.mcpStatusTag.textContent = `稼働中 v${m.stage_protocol_version}`;
  els.mcpEndpointUrl.textContent = m.endpoint_url;
  els.mcpTokenMasked.textContent = m.token_masked;
  els.btnCopyMcpUrl.disabled = false;
  els.btnCopyMcpToken.disabled = false;
  els.btnCopyJoinGuide.disabled = false;

  const summary = computeExternalJoinSummary(state.participants);
  const parts: string[] = [`外部参加者 ${summary.connectedCount}名`];
  if (summary.pendingPostCount > 0) {
    parts.push(`投稿承認待ち ${summary.pendingPostCount}名`);
  }
  if (summary.pendingCapCount > 0) {
    parts.push(`能力承認待ち ${summary.pendingCapCount}名`);
  }
  if (summary.connectedCount === 0) {
    parts.push("接続待機中（初回は参照のみ）");
  }
  els.joinStep3Status.textContent = parts.join(" / ");
  renderParticipantHeaderGuides();
}

function setSettingsTab(tab: "invite" | "voice" | "advanced" | "prompt" | "recording"): void {
  state.settingsTab = tab;
  const pairs: Array<[typeof tab, HTMLButtonElement, HTMLElement]> = [
    ["invite", els.settingsTabInvite, els.settingsPanelInvite],
    ["advanced", els.settingsTabAdvanced, els.settingsPanelAdvanced],
    ["voice", els.settingsTabVoice, els.settingsPanelVoice],
    ["prompt", els.settingsTabPrompt, els.settingsPanelPrompt],
    ["recording", els.settingsTabRecording, els.settingsPanelRecording],
  ];
  for (const [key, btn, panel] of pairs) {
    const active = key === tab;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-selected", active ? "true" : "false");
    panel.classList.toggle("hidden", !active);
  }
}

function openSettingsModal(tab?: "invite" | "voice" | "advanced" | "prompt" | "recording"): void {
  if (tab) {
    setSettingsTab(tab);
  } else {
    setSettingsTab(state.settingsTab);
  }
  state.settingsModalOpen = true;
  els.settingsModal.classList.remove("hidden");
  renderMcpCard();
}

const RECORDING_QUALITY_META: Record<
  RecordingQualityPreset,
  { badge: string; desc: string }
> = {
  standard: {
    badge: "標準",
    desc: "標準（軽量・既定）：4.5 Mbps（ウィンドウ録画）・目安 約 34 MB/分。長めの会議でも容量を抑えて保存できます。",
  },
  high: {
    badge: "高画質",
    desc: "高画質：8 Mbps（ウィンドウ録画）・目安 約 60 MB/分。文字や立ち絵の輪郭をくっきり残せます。",
  },
  ultra: {
    badge: "超高画質",
    desc: "超高画質：12 Mbps（ウィンドウ録画）・目安 約 90 MB/分。高解像度画面を鮮明に残したいとき向けです。",
  },
};

function renderRecordingQualitySelection(preset: RecordingQualityPreset): void {
  const meta = RECORDING_QUALITY_META[preset] ?? RECORDING_QUALITY_META.standard;
  els.recordingQualityBadge.textContent = meta.badge;
  els.recordingQualityDesc.textContent = meta.desc;
  const btns = els.recordingQualityGroup.querySelectorAll<HTMLButtonElement>(
    "[data-recording-quality]",
  );
  for (const btn of btns) {
    const active = btn.dataset.recordingQuality === preset;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-checked", active ? "true" : "false");
  }
}

function showRecordingPrefsStatus(msg: string | null, isError = false): void {
  if (!msg) {
    els.recordingPrefsStatusBox.textContent = "";
    els.recordingPrefsStatusBox.classList.add("hidden");
    els.recordingPrefsStatusBox.classList.remove("is-error");
    return;
  }
  els.recordingPrefsStatusBox.textContent = msg;
  els.recordingPrefsStatusBox.classList.remove("hidden");
  els.recordingPrefsStatusBox.classList.toggle("is-error", isError);
}

function applyRecordingPrefsResponse(res: {
  quality: string;
  custom_save_dir: string | null;
  effective_save_dir: string;
  default_save_dir: string;
  previous_save_dir?: string | null;
}): void {
  const q: RecordingQualityPreset =
    res.quality === "high" || res.quality === "ultra" ? res.quality : "standard";
  state.recordingQuality = q;
  state.recordingEffectiveDir = res.effective_save_dir;
  state.recordingDefaultDir = res.default_save_dir;
  renderRecordingQualitySelection(q);
  els.recordingSaveDirInput.value = res.custom_save_dir ?? res.effective_save_dir;
  els.recordingDefaultDirHint.textContent = `既定: ${formatPrivacySafeExportPath(res.default_save_dir)}`;
}

async function loadRecordingPrefs(): Promise<void> {
  try {
    const res = await invoke<{
      quality: string;
      custom_save_dir: string | null;
      effective_save_dir: string;
      default_save_dir: string;
      previous_save_dir?: string | null;
    }>("get_recording_prefs");
    applyRecordingPrefsResponse(res);
  } catch (err) {
    showRecordingPrefsStatus(`録画設定の読み込みに失敗しました: ${String(err)}`, true);
  }
}

async function saveRecordingPrefs(resetDir = false): Promise<void> {
  showRecordingPrefsStatus(null);
  const selectedBtn = els.recordingQualityGroup.querySelector<HTMLButtonElement>(
    "[data-recording-quality].active",
  );
  const quality = (selectedBtn?.dataset.recordingQuality ?? state.recordingQuality) as RecordingQualityPreset;
  const customSaveDir = resetDir ? "" : els.recordingSaveDirInput.value.trim();

  els.btnSaveRecordingPrefs.disabled = true;
  els.btnResetRecordingDir.disabled = true;
  try {
    const res = await invoke<{
      quality: string;
      custom_save_dir: string | null;
      effective_save_dir: string;
      default_save_dir: string;
      previous_save_dir?: string | null;
    }>("update_recording_prefs", {
      quality,
      customSaveDir,
    });
    applyRecordingPrefsResponse(res);
    const prevNote = res.previous_save_dir
      ? `（以前の録画ファイルは ${formatPrivacySafeExportPath(res.previous_save_dir)} に残っています）`
      : "";
    showRecordingPrefsStatus(
      resetDir
        ? `保存先を既定フォルダへ戻しました。${prevNote}`
        : `録画設定を保存しました（次回の録画開始から反映されます）。${prevNote}`,
    );
  } catch (err) {
    showRecordingPrefsStatus(`保存に失敗しました: ${String(err)}`, true);
  } finally {
    els.btnSaveRecordingPrefs.disabled = false;
    els.btnResetRecordingDir.disabled = false;
  }
}

function syncRelayPromptCharCount(): void {
  const len = Array.from(els.relayPromptTextarea.value).length;
  els.relayPromptCharCount.textContent = `${len} / ${state.relayPromptMaxChars} 文字`;
}

function showRelayPromptStatus(msg: string | null, isErr = false): void {
  if (!msg) {
    els.relayPromptStatusBox.classList.add("hidden");
    els.relayPromptStatusBox.classList.remove("ok", "err");
    els.relayPromptStatusBox.textContent = "";
    return;
  }
  els.relayPromptStatusBox.classList.remove("hidden", "ok", "err");
  els.relayPromptStatusBox.classList.add(isErr ? "err" : "ok");
  els.relayPromptStatusBox.textContent = msg;
}

function applyRelayPromptPrefsUi(res: {
  custom_style_prompt: string | null;
  default_style_prompt: string;
  effective_style_prompt: string;
  is_custom: boolean;
  max_chars: number;
}): void {
  state.relayPromptDefault = res.default_style_prompt;
  state.relayPromptMaxChars = res.max_chars || 1200;
  state.relayPromptIsCustom = res.is_custom;
  els.relayPromptTextarea.maxLength = state.relayPromptMaxChars;
  els.relayPromptTextarea.value = res.effective_style_prompt;
  els.relayPromptModeBadge.textContent = res.is_custom ? "カスタム適用中" : "既定";
  els.relayPromptShortcutState.textContent = res.is_custom ? "カスタム適用中" : "既定";
  syncRelayPromptCharCount();
}

async function loadRelayPromptPrefs(): Promise<void> {
  try {
    const res = await invoke<{
      custom_style_prompt: string | null;
      default_style_prompt: string;
      effective_style_prompt: string;
      is_custom: boolean;
      max_chars: number;
    }>("get_relay_prompt_prefs");
    applyRelayPromptPrefsUi(res);
  } catch (err) {
    console.warn("get_relay_prompt_prefs failed:", err);
  }
}

async function saveRelayPromptPrefs(resetToDefault: boolean): Promise<void> {
  els.btnSaveRelayPrompt.disabled = true;
  els.btnResetRelayPrompt.disabled = true;
  showRelayPromptStatus(null);
  try {
    const raw = resetToDefault ? null : els.relayPromptTextarea.value;
    const isSameAsDefault =
      !resetToDefault &&
      raw !== null &&
      raw.replace(/\r\n/g, "\n").trim() === state.relayPromptDefault.replace(/\r\n/g, "\n").trim();
    const res = await invoke<{
      custom_style_prompt: string | null;
      default_style_prompt: string;
      effective_style_prompt: string;
      is_custom: boolean;
      max_chars: number;
    }>("update_relay_prompt_prefs", {
      customStylePrompt: resetToDefault || isSameAsDefault ? null : raw,
    });
    applyRelayPromptPrefsUi(res);
    showRelayPromptStatus(
      res.is_custom
        ? "カスタム会話プロンプトを保存しました（次回の会話開始から適用されます）"
        : "既定の会話プロンプトへ戻しました",
      false,
    );
  } catch (err) {
    showRelayPromptStatus(`保存エラー: ${String(err)}`, true);
  } finally {
    els.btnSaveRelayPrompt.disabled = false;
    els.btnResetRelayPrompt.disabled = false;
  }
}

function closeSettingsModal(): void {
  state.settingsModalOpen = false;
  els.settingsModal.classList.add("hidden");
}

function renderParticipantHeaderGuides(): void {
  const hasAnyParticipant = state.participants.length > 0;
  els.inviteEmptyState.classList.toggle("hidden", hasAnyParticipant);
  els.btnOpenInviteMini.classList.toggle("hidden", !hasAnyParticipant);

  const summary = computeExternalJoinSummary(state.participants);
  const pendingPost = Math.max(summary.pendingPostCount, state.pendingApproval ? 1 : 0);
  const pendingCap = Math.max(summary.pendingCapCount, state.pendingCapApproval ? 1 : 0);
  const pendingTotal = pendingPost + pendingCap;

  els.btnPendingApprovalsBadge.classList.toggle("hidden", pendingTotal === 0);
  if (pendingTotal > 0) {
    els.btnPendingApprovalsBadge.textContent = `🔔 承認待ち ${pendingTotal}`;
    const details: string[] = [];
    if (pendingPost > 0) details.push(`投稿承認待ち ${pendingPost}名`);
    if (pendingCap > 0) details.push(`能力承認待ち ${pendingCap}名`);
    els.participantConnectionStatus.textContent = `🔌 外部接続あり（${summary.connectedCount}名）: ${details.join(" / ")} — 下の参加者カードまたはバナーで許可できます`;
    els.participantConnectionStatus.classList.remove("hidden");
  } else {
    els.participantConnectionStatus.classList.add("hidden");
  }
}

function openMascotFirstApprovalForm(item: NearbyMascotInfo, reasonMsg?: string): void {
  openSettingsModal("advanced");
  els.mascotConnectDetails.open = true;
  els.mascotNameInput.value = item.display_name;
  els.mascotUrlInput.value = item.endpoint_url;
  els.mascotTokenInput.value = "";
  if (item.kind === "muse" || item.kind === "gemini") {
    els.mascotPrefixSelect.value = item.kind;
  } else {
    els.mascotPrefixSelect.value = "auto";
  }
  if (item.voice_id === "mio" || item.voice_id === "yamato") {
    els.mascotVoiceSelect.value = item.voice_id;
  }
  els.mascotPersistToken.checked = true;
  showMascotError(reasonMsg ?? null);
  els.mascotConnectDetails.scrollIntoView({ behavior: "smooth", block: "nearest" });
  els.mascotTokenInput.focus();
}

function renderNearbyMascots(): void {
  els.nearbyMascotsList.innerHTML = "";
  if (state.nearbyMascotsLoading && state.nearbyMascots.length === 0) {
    els.nearbyMascotsList.innerHTML = `<div class="nearby-mascots-empty">近くのマスコットを検索中…</div>`;
    return;
  }
  if (state.nearbyMascots.length === 0) {
    els.nearbyMascotsList.innerHTML = `<div class="nearby-mascots-empty">起動中のマスコットが見つかりません。<br>マスコットを起動して「↻ 再検索」を押すか、下の「⚙ 上級者向け」から初回接続してください。</div>`;
    return;
  }
  for (const m of state.nearbyMascots) {
    const row = document.createElement("div");
    row.className = `nearby-mascot-item${m.reachable ? " is-reachable" : " is-stopped"}`;
    const statusHtml = !m.reachable
      ? `<span class="nearby-status-pill stopped">⚪ 停止中</span>`
      : m.in_stage
        ? `<span class="nearby-status-pill active">🟢 舞台参加中</span>`
        : m.has_saved_token
          ? `<span class="nearby-status-pill ready">🟢 待機中</span>`
          : `<span class="nearby-status-pill pending">🟡 初回承認待ち</span>`;

    let actionBtnHtml = "";
    if (!m.reachable) {
      actionBtnHtml = `<span class="nearby-muted-hint">未起動</span>`;
    } else if (m.in_stage && m.saved_participant_id) {
      actionBtnHtml = `<button type="button" class="btn-mini" data-nearby-release="${escapeHtml(m.saved_participant_id)}">🔓 単体へ戻す</button>`;
    } else if (m.has_saved_token && m.saved_participant_id) {
      actionBtnHtml = `<button type="button" class="btn-primary btn-mini" data-nearby-summon="${escapeHtml(m.saved_participant_id)}">🎭 舞台へ呼ぶ</button>`;
    } else {
      actionBtnHtml = `<button type="button" class="btn-secondary btn-mini" data-nearby-approve="${escapeHtml(m.endpoint_url)}">🔑 初回接続</button>`;
    }

    const kindChip = m.kind ? `<span class="cap-chip">${escapeHtml(m.kind)}</span>` : "";
    row.innerHTML = `
      <div class="nearby-mascot-meta">
        <div class="nearby-mascot-title">
          <strong>${escapeHtml(m.display_name)}</strong>
          ${kindChip}
          ${statusHtml}
        </div>
        <div class="nearby-mascot-url">${escapeHtml(m.endpoint_url)}</div>
      </div>
      <div class="nearby-mascot-actions">
        ${actionBtnHtml}
      </div>
    `;
    els.nearbyMascotsList.appendChild(row);
  }
}

async function refreshNearbyMascots(): Promise<void> {
  state.nearbyMascotsLoading = true;
  if (state.nearbyMascots.length === 0) {
    renderNearbyMascots();
  }
  try {
    const list = await invoke<NearbyMascotInfo[]>("discover_nearby_mascots");
    state.nearbyMascots = list;
  } catch {
    // 検索失敗時は既存表示を維持
  } finally {
    state.nearbyMascotsLoading = false;
    renderNearbyMascots();
  }
}

function renderMascotAdapterList(): void {
  els.mascotAdapterList.innerHTML = "";
  if (state.mascotAdapters.length === 0) {
    return;
  }
  for (const a of state.mascotAdapters) {
    const row = document.createElement("div");
    row.className = "mascot-adapter-item";
    const leaseReleased =
      a.supports_stage_participation && state.mascotLeaseActive[a.participant_id] === false;
    const leaseBadge = a.supports_stage_participation
      ? leaseReleased
        ? `<span class="cap-chip" title="マスコット側で単体表示へ復帰しました。🔄 で舞台参加を再開できます">🔓 単体復帰中</span>`
        : `<span class="cap-chip">🎭 舞台参加中</span>`
      : "";
    const capBadges = `${a.supports_stage_profile ? `<span class="cap-chip">🖼 立ち絵</span>` : ""}${a.supports_render_voice ? `<span class="cap-chip">🎙 専用声</span>` : ""}${leaseBadge}`;
    const leaseActionBtn =
      a.supports_stage_participation && !leaseReleased
        ? `<button type="button" class="btn-mini" data-release-mascot="${escapeHtml(a.participant_id)}" title="舞台登録を残したまま単体マスコットへ戻します（MCP応答不能時の回復用）">🔓 単体へ戻す</button>`
        : "";
    row.innerHTML = `
      <div>
        <strong>${escapeHtml(a.display_name)}</strong> (${escapeHtml(a.tool_prefix)})${capBadges}<br>
        <span>${escapeHtml(a.endpoint_url)} / ${escapeHtml(a.token_masked)}</span>
      </div>
      <div class="mascot-adapter-actions">
        ${leaseActionBtn}
        <button type="button" class="btn-mini" data-refresh-mascot="${escapeHtml(a.participant_id)}" title="公開プロフィールと立ち絵を再取得・舞台へ戻す">🔄</button>
        <button type="button" class="btn-mini" data-remove-mascot="${escapeHtml(a.participant_id)}">解除</button>
      </div>
    `;
    els.mascotAdapterList.appendChild(row);
  }
}

function renderApprovalBanner(): void {
  const req = state.pendingApproval;
  // 右下入室ポップアップを主導線とし、同一参加者（または展開中ポップアップ）がある場合はトップバーの二重表示を抑止する
  const coveredByToast = Boolean(
    req && state.joinToasts.some((t) => t.participant_id === req.participant_id),
  );
  if (!req || coveredByToast) {
    els.approvalBanner.classList.add("hidden");
    els.approvalBannerText.textContent = "";
    return;
  }
  els.approvalBannerText.textContent = `⚠ 外部参加者「${req.display_name}」(${req.participant_id}) が投稿権限（${req.requested_permission}）を要求しています（本文は未保持・承認後に再送されます）`;
  els.approvalBanner.classList.remove("hidden");
}

function removeJoinToast(participantId: string): void {
  const idx = state.joinToasts.findIndex((t) => t.participant_id === participantId);
  if (idx < 0) return;
  const [removed] = state.joinToasts.splice(idx, 1);
  if (removed.collapseTimer !== null) {
    window.clearTimeout(removed.collapseTimer);
  }
  renderJoinToasts();
  renderApprovalBanner();
}

function upsertJoinToast(p: {
  participant_id: string;
  display_name: string;
  owner_label?: string | null;
  accent_color?: string | null;
  permissions?: ParticipantPermissions;
}): void {
  const existing = state.joinToasts.find((t) => t.participant_id === p.participant_id);
  if (existing) {
    existing.display_name = p.display_name;
    existing.collapsed = false;
    renderJoinToasts();
    renderApprovalBanner();
    return;
  }
  const toastItem = {
    participant_id: p.participant_id,
    display_name: p.display_name,
    owner_label: p.owner_label ?? null,
    accent_color: p.accent_color || "#38bdf8",
    collapsed: false,
    interacted: false,
    customPerms: {
      can_read: p.permissions?.can_read ?? true,
      can_post: p.permissions?.can_post ?? true,
      can_relay: p.permissions?.can_relay ?? true,
      tts_enabled: p.permissions?.tts_enabled ?? true,
    },
    collapseTimer: null as number | null,
  };
  toastItem.collapseTimer = window.setTimeout(() => {
    toastItem.collapseTimer = null;
    if (!toastItem.interacted && !toastItem.collapsed) {
      toastItem.collapsed = true;
      renderJoinToasts();
    }
  }, 20_000);
  state.joinToasts.push(toastItem);
  renderJoinToasts();
  renderApprovalBanner();
}

function renderJoinToasts(): void {
  if (!els.joinToastStack) return;
  els.joinToastStack.innerHTML = "";
  for (const item of state.joinToasts) {
    const card = document.createElement("div");
    card.className = "join-toast";
    card.dataset.toastPid = item.participant_id;
    card.style.setProperty("--toast-accent", item.accent_color || "#38bdf8");
    const ownerChip = formatOwnerLabelChip(item.owner_label);
    const ownerSub = ownerChip ? `（${escapeHtml(ownerChip)}）` : "";

    if (item.collapsed) {
      card.innerHTML = `
        <div class="join-toast-collapsed">
          <span>🚪 <strong>${escapeHtml(item.display_name)}</strong> 入室（権限待ち）</span>
          <span>
            <button type="button" class="btn-mini" data-toast-expand="${escapeHtml(item.participant_id)}">設定</button>
            <button type="button" class="join-toast-close" data-toast-dismiss="${escapeHtml(item.participant_id)}" title="閉じる">×</button>
          </span>
        </div>
      `;
    } else {
      card.innerHTML = `
        <div class="join-toast-head">
          <div>
            <div class="join-toast-title">🚪 ${escapeHtml(item.display_name)} さんが入室しました</div>
            <div class="join-toast-sub">現在は「見学のみ（参照）」で待機中です${ownerSub}。渡す権限を選んでください。</div>
          </div>
          <button type="button" class="join-toast-close" data-toast-dismiss="${escapeHtml(item.participant_id)}" title="後で決める（閉じる）">×</button>
        </div>
        <div class="join-toast-presets">
          <button type="button" class="btn-approve" data-toast-preset="full" data-toast-pid="${escapeHtml(item.participant_id)}">✓ フル参加</button>
          <button type="button" class="btn-toast-observer" data-toast-preset="observer" data-toast-pid="${escapeHtml(item.participant_id)}">👀 見学のみ</button>
        </div>
        <details class="join-toast-details" data-toast-details="${escapeHtml(item.participant_id)}">
          <summary>⚙ 詳細権限を個別設定</summary>
          <div class="join-toast-custom-grid">
            <label><input type="checkbox" data-toast-perm="can_read" data-toast-pid="${escapeHtml(item.participant_id)}" ${item.customPerms.can_read ? "checked" : ""}> 参照</label>
            <label><input type="checkbox" data-toast-perm="can_post" data-toast-pid="${escapeHtml(item.participant_id)}" ${item.customPerms.can_post ? "checked" : ""}> 投稿</label>
            <label><input type="checkbox" data-toast-perm="can_relay" data-toast-pid="${escapeHtml(item.participant_id)}" ${item.customPerms.can_relay ? "checked" : ""}> リレー</label>
            <label><input type="checkbox" data-toast-perm="tts_enabled" data-toast-pid="${escapeHtml(item.participant_id)}" ${item.customPerms.tts_enabled ? "checked" : ""}> 声</label>
          </div>
          <button type="button" class="btn-secondary btn-full" data-toast-apply-custom="${escapeHtml(item.participant_id)}">✓ この権限で確定</button>
        </details>
      `;
    }
    els.joinToastStack.appendChild(card);
  }
}

function syncCreateThreadActionUi(): void {
  const action = resolveCreateThreadActionState(state.participants);
  els.btnCreateAndRelay.textContent = action.primaryLabel;
  if (action.hint) {
    els.relayReadyHint.textContent = action.hint;
    els.relayReadyHint.classList.remove("hidden");
  } else {
    els.relayReadyHint.textContent = "";
    els.relayReadyHint.classList.add("hidden");
  }
  const rounds = clampRelayMaxRounds(els.relayMaxRounds.value);
  els.relayAdvancedSummary.textContent =
    rounds === DEFAULT_RELAY_MAX_ROUNDS
      ? `⚙ 上限設定（既定 ${DEFAULT_RELAY_MAX_ROUNDS} 回）`
      : `⚙ 上限設定（現在 ${rounds} 回）`;
}

function renderCapabilityApprovalBanner(): void {
  let req = state.pendingCapApproval;
  if (!req) {
    const pendingParticipant = state.participants.find(
      (p) => p.declared_capabilities?.status === "pending_approval" && p.declared_capabilities.mascot_mcp,
    );
    if (pendingParticipant?.declared_capabilities?.mascot_mcp) {
      const decl = pendingParticipant.declared_capabilities;
      const ep = decl.mascot_mcp;
      if (ep) {
        req = {
          participant_id: pendingParticipant.participant_id,
          display_name: pendingParticipant.display_name,
          owner_label: pendingParticipant.owner_label ?? null,
          endpoint_url: ep.endpoint_url,
          tool_prefix: ep.tool_prefix,
          tools: ep.tools,
          voice_mode: decl.voice_mode,
          avatar_mode: decl.avatar_mode,
          lease_supported: decl.lease_supported,
          declared_at: decl.declared_at,
        };
        state.pendingCapApproval = req;
      }
    }
  }
  if (!req) {
    els.capApprovalBanner.classList.add("hidden");
    els.capApprovalText.textContent = "";
    showCapApprovalError(null);
    return;
  }
  els.capApprovalText.textContent = formatCapabilityApprovalSummary(req);
  els.capApprovalBanner.classList.remove("hidden");
}

function applyDemoModeUi(): void {
  const cfg = resolveComposerUiConfig(state.demoMode);
  els.demoModeBadge.classList.toggle("hidden", !state.demoMode);
  els.btnDemoDialogue.classList.toggle("hidden", !state.demoMode);
  els.speakerSelectWrap.classList.toggle("hidden", !cfg.showSpeakerSelect);
  els.humanSpeakerBadge.classList.toggle("hidden", !cfg.showHumanBadge);
  els.composerSub.classList.toggle("hidden", !cfg.showDevSubRow);
  els.postBodyInput.placeholder = cfg.placeholder;
  els.btnSubmitPost.textContent = cfg.submitLabel;
  if (!state.demoMode) {
    els.simulateTtsFail.checked = false;
    speechPlayer.setSimulateNextFailure(false);
  }
}

let stalledMascotSessions: Record<string, string> = {};
let refreshingStalledMascots = false;
const openingMascotSessions = new Set<string>();

async function refreshStalledMascotSessions(): Promise<void> {
  if (refreshingStalledMascots) return;
  refreshingStalledMascots = true;
  try {
    const sessions = Object.values(state.mascotLeaseActive).some(Boolean)
      ? await invoke<Record<string, string>>("stalled_mascot_sessions")
      : {};
    const changed = Object.keys(sessions).length !== Object.keys(stalledMascotSessions).length
      || Object.entries(sessions).some(([id, job]) => stalledMascotSessions[id] !== job);
    if (changed) {
      stalledMascotSessions = sessions;
      renderParticipantsSidebar();
    }
  } catch {
    if (Object.keys(stalledMascotSessions).length > 0) {
      stalledMascotSessions = {};
      renderParticipantsSidebar();
    }
  } finally {
    refreshingStalledMascots = false;
  }
}

function renderParticipantsSidebar(): void {
  els.speechGlobalToggle.checked = state.speechConfig.enabled;
  const humanJoined = state.participants.some((p) => p.participant_id === HUMAN_HOST_PARTICIPANT_ID);
  if (els.btnToggleHumanJoin) {
    els.btnToggleHumanJoin.textContent = humanJoined ? "✓ 参加中（離席）" : "🙋 自分も参加";
    els.btnToggleHumanJoin.classList.toggle("active", humanJoined);
    els.btnToggleHumanJoin.setAttribute("aria-pressed", humanJoined ? "true" : "false");
  }
  els.participantList.innerHTML = "";

  for (const p of state.participants) {
    const row = document.createElement("div");
    row.className = "participant-row";
    const ttsOn =
      state.speechConfig.participants[p.participant_id] ?? p.permissions.tts_enabled;
    const isExternal = p.client_kind !== "local_demo";
    const mascotAdapter = state.mascotAdapters.find((a) => a.participant_id === p.participant_id);
    const leaseReleased = Boolean(
      mascotAdapter?.supports_stage_participation &&
        state.mascotLeaseActive[p.participant_id] === false,
    );
    const leaseActive = Boolean(
      mascotAdapter?.supports_stage_participation &&
        state.mascotLeaseActive[p.participant_id] !== false,
    );
    const badgeHtml =
      leaseReleased
        ? `<span class="perm-badge observer" title="単体マスコットとして表示中です。回復後に「🔄 舞台へ戻す」を押してください">🔓 単体復帰中</span><button type="button" class="btn-mini" data-rejoin-mascot="${escapeHtml(p.participant_id)}" title="マスコットを再び舞台へ参加させます（単体非表示・二重発話抑止）">🔄 舞台へ戻す</button>`
        : leaseActive
          ? `<span class="perm-badge approved">🤖 MCP</span><span class="perm-badge approved">🎭 舞台参加中</span><button type="button" class="btn-mini" data-release-mascot="${escapeHtml(p.participant_id)}" title="舞台登録を残したまま単体マスコットへ戻します（MCP応答不能時の回復用）">🔓 単体へ戻す</button>`
          : p.client_kind === "mascot" && !p.session_id
            ? `<span class="perm-badge approved">🤖 MCP</span>`
            : isExternal
              ? p.permissions.can_post
                ? `<span class="perm-badge approved">✍ 投稿可</span>`
                : `<span class="perm-badge observer">👀 参照のみ</span>`
              : "";

    const ownerText = formatOwnerLabelChip(p.owner_label);
    const ownerHtml = ownerText
      ? `<span class="owner-chip" title="参加者による自己申告の帰属ラベル">${escapeHtml(ownerText)}</span>`
      : "";
    const capSummary = summarizeDeclaredCapabilities(p.declared_capabilities);
    const capRowHtml = capSummary
      ? `<div class="cap-status-row">
          <span>${escapeHtml(capSummary)}</span>
          ${
            p.declared_capabilities?.status === "pending_approval" ||
            p.declared_capabilities?.status === "fallback"
              ? `<button type="button" class="btn-mini" data-review-cap="${escapeHtml(p.participant_id)}">確認</button>`
              : ""
          }
        </div>`
      : "";

    const permsRowHtml = `
      <div class="participant-perms-row">
        <label class="toggle-inline">
          <input type="checkbox" data-perm-field="can_read" data-participant-id="${escapeHtml(p.participant_id)}" ${p.permissions.can_read ? "checked" : ""}>
          <span>参照</span>
        </label>
        <label class="toggle-inline">
          <input type="checkbox" data-perm-field="can_post" data-participant-id="${escapeHtml(p.participant_id)}" ${p.permissions.can_post ? "checked" : ""}>
          <span>投稿</span>
        </label>
        <label class="toggle-inline">
          <input type="checkbox" data-perm-field="can_relay" data-participant-id="${escapeHtml(p.participant_id)}" ${p.permissions.can_relay ? "checked" : ""}>
          <span>リレー</span>
        </label>
        <label class="toggle-inline">
          <input type="checkbox" data-perm-field="tts_enabled" data-participant-id="${escapeHtml(p.participant_id)}" ${ttsOn ? "checked" : ""}>
          <span>声</span>
        </label>
      </div>
    `;

    const canKick = p.client_kind !== "local_demo";
    const isKickConfirming = canKick && state.pendingKickParticipantId === p.participant_id;
    const hasCustomAvatar = state.customAvatars.has(p.participant_id);
    const voicePref = state.participantVoicePrefs.get(p.participant_id);
    const isIrodoriActive =
      p.manifest.voice_engine === "irodori_cpu" || voicePref?.engine === "irodori_cpu";
    const isVoicePanelOpen = state.openVoicePanelParticipantId === p.participant_id;
    const canConfigureIrodori = !p.manifest.supports_render_voice;
    const voiceBtnHtml = canConfigureIrodori
      ? `<button type="button" class="btn-mini btn-voice-pref${isIrodoriActive ? " active" : ""}" data-toggle-voice-panel="${escapeHtml(p.participant_id)}" title="参加者の音声エンジン（chibi-tts / ローカルCPU irodori-cpu）を設定します">🎙 声${isIrodoriActive ? "★" : ""}</button>`
      : "";
    const customAvatarBtnsHtml = `
      ${voiceBtnHtml}
      <button type="button" class="btn-mini btn-custom-avatar" data-set-custom-avatar="${escapeHtml(p.participant_id)}" title="カスタムアバター画像（PNG / WebP / JPG・最大4MB）を設定・差し替えます">🖼 画像</button>
      ${
        hasCustomAvatar
          ? `<button type="button" class="btn-mini btn-reset-avatar" data-clear-custom-avatar="${escapeHtml(p.participant_id)}" title="カスタム画像を解除して既定（またはマスコット立ち絵）へ戻します">↺ 既定</button>`
          : ""
      }
    `;
    const voicePanelHtml =
      canConfigureIrodori && isVoicePanelOpen
        ? renderParticipantVoicePanelHtml(p, voicePref)
        : "";
    const wakeJob = stalledSessionJob(
      p, Boolean(state.mascotLeaseActive[p.participant_id]), stalledMascotSessions,
    );
    const wakeButtonHtml = wakeJob
      ? '<button type="button" class="btn-mini" data-open-stalled-session '
        + 'data-participant-id="' + escapeHtml(p.participant_id) + '" '
        + 'data-job-id="' + escapeHtml(wakeJob) + '" '
        + (openingMascotSessions.has(p.participant_id) ? 'disabled' : '')
        + '>セッション画面を開く</button>'
      : "";
    const currentTid = state.currentThread?.meta.thread_id ?? null;
    const isClosedThread = state.currentThread?.stopped?.reason === "moderator_closed";
    const inCurrentThread = isParticipantInCurrentThread(p.participant_id);
    const threadMembershipBadgeHtml =
      currentTid && !isClosedThread
        ? inCurrentThread
          ? `<span class="perm-badge approved" title="このスレッドの舞台表示と司会指名候補に登壇中です">📌 登壇中</span>`
          : `<span class="perm-badge observer" title="会場に接続中ですが、このスレッドは観覧のみ（舞台・指名対象外）です">👁 観覧のみ</span>`
        : "";
    const threadToggleBtnHtml =
      currentTid && !isClosedThread
        ? inCurrentThread
          ? `<button type="button" class="btn-mini btn-thread-leave" data-leave-thread="${escapeHtml(p.participant_id)}" title="会場セッションや別スレッドを維持したまま、このスレッドの客席へ戻ります">客席へ戻る</button>`
          : `<button type="button" class="btn-mini btn-thread-join" data-join-thread="${escapeHtml(p.participant_id)}" title="このスレッドの舞台へ登壇し、舞台表示と指名候補に加えます">＋ 登壇</button>`
        : "";
    const kickBtnHtml = `<div class="participant-row-actions">
      ${threadToggleBtnHtml}
      ${customAvatarBtnsHtml}
      ${wakeButtonHtml}
      ${
        canKick
          ? `<button type="button" class="btn-mini btn-kick" data-kick-request="${escapeHtml(p.participant_id)}" title="この参加者を会場全体から強制退出させます（確認あり）">🚪 会場退出</button>`
          : ""
      }
    </div>`;
    const kickConfirmHtml = isKickConfirming
      ? `<div class="kick-confirm-bar" role="alertdialog" aria-label="強制退出の確認">
          <span>「${escapeHtml(p.display_name)}」を退出させますか？</span>
          <span class="kick-confirm-actions">
            <button type="button" class="btn-kick-execute" data-kick-confirm="${escapeHtml(p.participant_id)}">実行</button>
            <button type="button" class="btn-mini" data-kick-cancel="${escapeHtml(p.participant_id)}">キャンセル</button>
          </span>
        </div>`
      : "";

    row.innerHTML = `
      <div class="participant-row-top">
        <div class="participant-row-main">
          <span class="dot ${escapeHtml(p.presence)}"></span>
          <span class="participant-name" style="color:${escapeHtml(p.manifest.accent_color || "#1e293b")}">${escapeHtml(p.display_name)}</span>
          <span class="voice-chip">${escapeHtml(p.manifest.voice_id || "mio")}</span>
          ${ownerHtml}
          ${threadMembershipBadgeHtml}
          ${badgeHtml}
        </div>
        ${kickBtnHtml}
      </div>
      ${kickConfirmHtml}
      ${voicePanelHtml}
      ${capRowHtml}
      ${permsRowHtml}
    `;
    els.participantList.appendChild(row);
  }

  renderMcpCard();
  syncCreateThreadActionUi();

  // 発言者セレクト同期（--demo 起動時のみ表示。外部 AI なりすまし防止のため人間＋local_demo のみ許可）
  const prevSpeaker = els.speakerSelect.value;
  els.speakerSelect.innerHTML = "";
  const humanOpt = document.createElement("option");
  humanOpt.value = HUMAN_HOST_PARTICIPANT_ID;
  humanOpt.textContent = `${HUMAN_HOST_DISPLAY_NAME}（司会・読み上げなし）`;
  els.speakerSelect.appendChild(humanOpt);
  for (const p of filterManualComposerParticipants(state.participants)) {
    const opt = document.createElement("option");
    opt.value = p.participant_id;
    opt.textContent = `${p.display_name}（声: ${p.manifest.voice_id || "mio"}）`;
    els.speakerSelect.appendChild(opt);
  }
  if (
    prevSpeaker &&
    Array.from(els.speakerSelect.options).some((o) => o.value === prevSpeaker)
  ) {
    els.speakerSelect.value = prevSpeaker;
  } else if (state.demoMode && els.speakerSelect.options.length > 1) {
    els.speakerSelect.value = els.speakerSelect.options[1].value;
  } else {
    els.speakerSelect.value = HUMAN_HOST_PARTICIPANT_ID;
  }

  // 司会（Moderator）セレクト一元同期（左サイドバー＆停止バナーの両方を常に一致させる）
  syncModeratorSelects();
  updateStageStatusOnly();
  renderBulkLeaveControls();
  renderParticipantHeaderGuides();
}

function isCurrentThreadClosed(): boolean {
  return state.currentThread?.stopped?.reason === "moderator_closed";
}

function getCurrentThreadMembership(): ThreadMembershipUiState | null {
  const tid = state.currentThread?.meta.thread_id;
  if (!tid) return null;
  return state.threadMembershipByThread[tid] ?? null;
}

function isParticipantInCurrentThread(participantId: string): boolean {
  if (!state.currentThread) return true;
  const ms = getCurrentThreadMembership();
  if (ms) {
    return ms.tracked ? ms.member_ids.includes(participantId) : false;
  }
  return state.currentThread.meta.participants.includes(participantId);
}

function syncModeratorSelects(preferredId?: string | null): void {
  const prevValue = els.relayFirstSelect.value;
  const venueEligible = state.participants.filter(
    (p) => p.permissions.can_relay && p.permissions.can_post && p.presence !== "offline",
  );
  const hasOpenThread = Boolean(state.currentThread && !isCurrentThreadClosed());
  const threadEligible = hasOpenThread
    ? venueEligible.filter((p) => isParticipantInCurrentThread(p.participant_id))
    : venueEligible;
  const sidebarEligible =
    hasOpenThread && !els.topicInput.value.trim() ? threadEligible : venueEligible;

  const populateSelect = (sel: HTMLSelectElement, list: Participant[]) => {
    sel.innerHTML = "";
    for (const p of list) {
      const opt = document.createElement("option");
      opt.value = p.participant_id;
      opt.textContent = p.display_name;
      sel.appendChild(opt);
    }
  };
  populateSelect(els.relayFirstSelect, sidebarEligible);
  populateSelect(els.stopBannerModeratorSelect, threadEligible);

  const candidates = [
    preferredId ?? null,
    state.currentThread?.meta.moderator_id ?? null,
    prevValue || null,
  ];
  const resolvedSidebar =
    candidates.find((id) => id && sidebarEligible.some((p) => p.participant_id === id)) ??
    sidebarEligible[0]?.participant_id ??
    "";
  const resolvedBanner =
    candidates.find((id) => id && threadEligible.some((p) => p.participant_id === id)) ??
    threadEligible[0]?.participant_id ??
    "";

  els.relayFirstSelect.value = resolvedSidebar;
  els.stopBannerModeratorSelect.value = resolvedBanner;
  els.relayFirstSelect.disabled = state.moderatorChangeBusy;
  els.stopBannerModeratorSelect.disabled = state.moderatorChangeBusy || threadEligible.length === 0;
  els.btnResumeWithModerator.disabled = state.moderatorChangeBusy || threadEligible.length === 0;
}

async function applyModeratorChangeForCurrentThread(nextModeratorId: string): Promise<boolean> {
  if (!nextModeratorId) return false;
  // まず両セレクトの表示値を即座に一致させる
  syncModeratorSelects(nextModeratorId);

  const thread = state.currentThread;
  const isClosed = thread?.stopped?.reason === "moderator_closed";
  if (!thread || state.relayStatus.running || isClosed) {
    updateStageStatusOnly();
    renderTopbarStatus();
    return true;
  }
  if (thread.meta.moderator_id === nextModeratorId) {
    updateStageStatusOnly();
    renderTopbarStatus();
    return true;
  }
  if (state.moderatorChangeBusy) return false;

  state.moderatorChangeBusy = true;
  syncModeratorSelects(nextModeratorId);
  try {
    const updatedDetail = await invoke<ThreadDetail>("change_thread_moderator", {
      threadId: thread.meta.thread_id,
      moderatorId: nextModeratorId,
    });
    if (state.currentThread?.meta.thread_id === updatedDetail.meta.thread_id) {
      state.currentThread = updatedDetail;
    }
    const modName =
      updatedDetail.meta.display_names[nextModeratorId] ??
      state.participants.find((p) => p.participant_id === nextModeratorId)?.display_name ??
      nextModeratorId;
    showNotice(`🎙 司会を「${modName}」に変更しました。そのまま「▶ リレー再開」で続きから進行できます。`);
    renderThreadDetail();
    renderTopbarStatus();
    await refreshThreads();
    return true;
  } catch (err) {
    showNotice(`司会を変更できませんでした: ${String(err)}`);
    syncModeratorSelects(state.currentThread?.meta.moderator_id ?? null);
    return false;
  } finally {
    state.moderatorChangeBusy = false;
    syncModeratorSelects(state.currentThread?.meta.moderator_id ?? nextModeratorId);
    updateStageStatusOnly();
  }
}

function getBulkLeaveTargetParticipants(): Participant[] {
  return state.participants.filter(
    (p) => p.client_kind === "agent" || p.client_kind === "mascot",
  );
}

function isBulkLeaveBlocked(): boolean {
  return Boolean(
    state.relayStatus.running ||
      state.demoRunning ||
      state.speechStatus.speaking_speech_id ||
      (state.speechStatus.queue_len || 0) > 0,
  );
}

function renderBulkLeaveControls(): void {
  const targets = getBulkLeaveTargetParticipants();
  const blocked = isBulkLeaveBlocked();
  const canBulkLeave = targets.length > 0 && !blocked;

  if (!canBulkLeave) {
    state.bulkLeaveConfirmSource = null;
  }

  // 1. 左サイドバーの全員退出ボタン＆2段階確認バー
  els.bulkLeaveSidebarArea.classList.toggle("hidden", !canBulkLeave);
  els.btnBulkLeaveSidebar.disabled = !canBulkLeave || state.bulkLeaveBusy;
  els.btnBulkLeaveSidebar.textContent = state.bulkLeaveBusy
    ? "⏳ 退出処理中…"
    : `🚪 全員退出 (${targets.length}名)`;

  const showSidebarConfirm = canBulkLeave && state.bulkLeaveConfirmSource === "sidebar";
  els.bulkLeaveConfirmSidebar.classList.toggle("hidden", !showSidebarConfirm);
  if (showSidebarConfirm) {
    els.bulkLeaveConfirmSidebarText.textContent = `参加中の AI／マスコット ${targets.length} 名を全員退出（マスコットは単体へ安全復帰）させますか？`;
    els.btnBulkLeaveConfirmSidebar.disabled = state.bulkLeaveBusy;
    els.btnBulkLeaveCancelSidebar.disabled = state.bulkLeaveBusy;
  }

  // 2. 閉会／停止バナー内の全員退出ボタン＆2段階確認バー
  const hasStoppedBanner = Boolean(state.currentThread?.stopped);
  const showBannerBtn = canBulkLeave && hasStoppedBanner;
  els.btnBulkLeaveBanner.classList.toggle("hidden", !showBannerBtn);
  els.btnBulkLeaveBanner.disabled = !showBannerBtn || state.bulkLeaveBusy;
  els.btnBulkLeaveBanner.textContent = state.bulkLeaveBusy
    ? "⏳ 退出処理中…"
    : `🚪 参加者を全員退出 (${targets.length}名)`;

  const showBannerConfirm = showBannerBtn && state.bulkLeaveConfirmSource === "banner";
  els.bulkLeaveConfirmBanner.classList.toggle("hidden", !showBannerConfirm);
  if (showBannerConfirm) {
    els.bulkLeaveConfirmBannerText.textContent = `参加中の AI／マスコット ${targets.length} 名を全員退出（マスコットは単体へ安全復帰）させますか？`;
    els.btnBulkLeaveConfirmBanner.disabled = state.bulkLeaveBusy;
    els.btnBulkLeaveCancelBanner.disabled = state.bulkLeaveBusy;
  }
}

async function executeBulkLeaveParticipants(): Promise<void> {
  if (state.bulkLeaveBusy) return;
  if (isBulkLeaveBlocked()) {
    showNotice("会話進行中または読み上げ中のため一括退出できません。完了または停止後に実行してください。");
    state.bulkLeaveConfirmSource = null;
    renderBulkLeaveControls();
    return;
  }
  state.bulkLeaveBusy = true;
  renderBulkLeaveControls();
  try {
    const res = await invoke<{
      departed_count: number;
      departed_ids: string[];
      departed_names: string[];
      failed: Array<{ participant_id: string; display_name: string; reason: string }>;
    }>("leave_all_participants", {
      threadId: state.currentThread?.meta.thread_id ?? null,
    });
    state.bulkLeaveConfirmSource = null;
    for (const pid of res.departed_ids) {
      avatarCutoutManager.clearParticipant(pid);
      state.avatarSprites.delete(pid);
      state.customAvatars.delete(pid);
    }
    renderParticipantsSidebar();
    renderStage();
    await refreshNearbyMascots();
    if (res.failed.length > 0) {
      const failText = res.failed.map((f) => `${f.display_name}（${f.reason}）`).join(" / ");
      showNotice(
        `⚠ ${res.departed_count} 名を退出しましたが、${res.failed.length} 名は単体復帰に失敗したためリストに残しました（再試行できます）: ${failText}`,
      );
    } else if (res.departed_count > 0) {
      showNotice(
        `🚪 ${res.departed_count} 名を舞台から一括退出させました（${res.departed_names.join("・")}）`,
      );
    } else {
      showNotice("退出対象の AI／マスコットはいませんでした。");
    }
  } catch (err) {
    showNotice(`一括退出エラー: ${String(err)}`);
  } finally {
    state.bulkLeaveBusy = false;
    renderBulkLeaveControls();
  }
}

function getStageStatusText(p: Participant): {
  text: string;
  isSpeaking: boolean;
  visualState: AvatarVisualState;
} {
  if (state.replay.active && state.replay.timeline) {
    const activeCue =
      state.replay.activeCueIndex !== null
        ? state.replay.timeline.cues[state.replay.activeCueIndex]
        : null;
    const isReplaySpeaking = Boolean(activeCue && activeCue.speaker === p.participant_id);
    return {
      text: isReplaySpeaking ? "🎞 振り返り発話中…" : "🎞 振り返り待機中",
      isSpeaking: isReplaySpeaking,
      visualState: isReplaySpeaking ? "speaking" : "online",
    };
  }
  const speakingId = state.speechStatus.speaking_speaker;
  const activeRelaySpeaker = state.relayStatus.running
    ? state.relayStatus.active_speaker
    : null;
  const isSpeaking = speakingId === p.participant_id || p.presence === "speaking";
  const isWaitingReply =
    activeRelaySpeaker === p.participant_id && state.relayStatus.phase === "waiting_reply";
  const mascotAdapter = state.mascotAdapters.find((a) => a.participant_id === p.participant_id);
  const leaseReleased = Boolean(
    mascotAdapter?.supports_stage_participation &&
      state.mascotLeaseActive[p.participant_id] === false,
  );
  const visualState = resolveParticipantVisualState({
    isSpeaking,
    isWaitingReply,
    presence: p.presence,
    clientKind: p.client_kind,
    canPost: p.permissions.can_post,
    leaseReleased,
  });
  const text = isSpeaking
    ? "🔊 発話中…"
    : isWaitingReply
      ? `⏳ 返信待ち中 (${state.relayStatus.waiting_elapsed_secs ?? 0}s)`
      : leaseReleased
        ? "🔓 単体復帰中（🔄で舞台へ戻せます）"
        : p.presence === "offline"
          ? "◌ オフライン（通信断）"
          : p.presence === "online"
            ? p.client_kind !== "local_demo" && !p.permissions.can_post
              ? (reader ? "👀 見学" : "👀 参照のみ（承認待ち）")
              : "● 待機中（オンライン）"
            : `○ ${p.presence}`;
  return { text, isSpeaking, visualState };
}

function syncScanlineMask(card: HTMLElement, spriteUrl: string | null): void {
  const scan = card.querySelector<HTMLElement>(".stage-scanlines");
  if (!scan) return;
  if (spriteUrl) {
    const safeUrl = spriteUrl.replace(/"/g, '\\"');
    scan.style.setProperty("--scanline-mask", `url("${safeUrl}")`);
  } else {
    scan.style.removeProperty("--scanline-mask");
  }
}

function renderStageStatusInnerHtml(text: string, isSpeaking: boolean): string {
  if (!isSpeaking) return escapeHtml(text);
  return `${escapeHtml(text)}<span class="comm-wave" aria-hidden="true"><span></span><span></span><span></span><span></span></span>`;
}

function syncCardVisualState(card: HTMLElement, p: Participant): void {
  const { text, isSpeaking, visualState } = getStageStatusText(p);
  const prevState = state.participantVisualPrev[p.participant_id];
  if (
    prevState === "offline" &&
    (visualState === "online" || visualState === "waiting_reply" || visualState === "speaking")
  ) {
    const until = Date.now() + 780;
    state.reconnectingUntil[p.participant_id] = until;
    window.setTimeout(() => {
      if ((state.reconnectingUntil[p.participant_id] ?? 0) <= Date.now()) {
        delete state.reconnectingUntil[p.participant_id];
        updateStageStatusOnly();
      }
    }, 820);
  }
  state.participantVisualPrev[p.participant_id] = visualState;

  const now = Date.now();
  const isEntering = (state.enteringUntil[p.participant_id] ?? 0) > now;
  const isReconnecting = (state.reconnectingUntil[p.participant_id] ?? 0) > now;

  card.dataset.visualState = visualState;
  card.classList.toggle("speaking", isSpeaking);
  card.classList.toggle("is-entering", isEntering);
  card.classList.toggle("is-reconnecting", isReconnecting);

  const activeModeratorId = state.relayStatus.running
    ? state.relayStatus.moderator_id ?? null
    : els.relayFirstSelect.value || state.currentThread?.meta.moderator_id || null;
  const isModerator = Boolean(activeModeratorId && activeModeratorId === p.participant_id);
  const modBadge = card.querySelector<HTMLElement>(".stage-moderator-badge");
  if (modBadge) {
    modBadge.classList.toggle("hidden", !isModerator);
  }

  const stEl = card.querySelector<HTMLElement>(".stage-card-status");
  if (stEl) {
    const html = renderStageStatusInnerHtml(text, isSpeaking);
    if (stEl.innerHTML !== html) {
      stEl.innerHTML = html;
    }
  }
}

function getEffectiveStageParticipants(): Participant[] {
  if (!state.replay.active || !state.replay.timeline) {
    // D&D 承認待ち中の Push マスコットは承認ボタン押下まで舞台に先行表示しない（旧 Pull 型 D&D と同じ体験）
    const venueVisible = state.participants.filter((p) => !isPendingPushDndMascot(p));
    if (!state.currentThread) {
      return venueVisible;
    }
    // Issue #56: スレッド選択時は発言有無を問わず「そのスレッドの参加者」だけを舞台に表示する
    return venueVisible.filter((p) => isParticipantInCurrentThread(p.participant_id));
  }
  const existing = new Map(state.participants.map((p) => [p.participant_id, p]));
  const list: Participant[] = [];
  for (const tp of state.replay.timeline.participants) {
    const live = existing.get(tp.participant_id);
    if (live) {
      list.push(live);
    } else {
      list.push({
        participant_id: tp.participant_id,
        display_name: tp.display_name,
        client_kind: "agent",
        permissions: { can_read: true, can_post: false, can_relay: false, tts_enabled: true },
        presence: "online",
        manifest: {
          avatar_label: tp.avatar_label,
          accent_color: tp.accent_color,
          voice_id: tp.voice_id,
          voice_engine: "chibi-tts",
          role_tagline: "振り返り参加者",
          emotions: [],
        },
        last_seen_at: "",
      });
    }
  }
  return list.length > 0 ? list : state.participants;
}

function updateStageStatusOnly(): void {
  const effective = getEffectiveStageParticipants();
  const cards = els.stageGrid.querySelectorAll<HTMLElement>(".stage-card");
  const pMap = new Map(effective.map((p) => [p.participant_id, p]));
  for (const card of cards) {
    const pid = card.dataset.participantId;
    if (!pid) continue;
    const p = pMap.get(pid);
    if (!p) continue;
    syncCardVisualState(card, p);
  }
}

function findManagedVoiceById(voiceId: string): ManagedReferenceVoice | undefined {
  return state.voicePrefs?.managed_voices?.find((v) => v.voice_id === voiceId);
}

function isVoiceLoadedOnServer(voiceName: string): boolean {
  if (!voiceName || !state.irodoriProbe?.reachable) return false;
  const stem = voiceName.replace(/\.voice\.gguf$/i, "");
  return state.irodoriProbe.voices.some(
    (v) => v === voiceName || v === stem || `${v}.voice.gguf` === voiceName,
  );
}

function renderParticipantVoicePanelHtml(
  p: Participant,
  pref?: ParticipantVoicePref,
): string {
  const panelDraft = state.voicePanelDrafts.get(p.participant_id);
  const engine =
    panelDraft?.engine === "irodori_cpu" || panelDraft?.engine === "chibi-tts"
      ? panelDraft.engine
      : pref?.engine === "irodori_cpu"
        ? "irodori_cpu"
        : "chibi-tts";
  const mode =
    panelDraft?.mode === "voice_caption" || panelDraft?.mode === "reference_voice"
      ? panelDraft.mode
      : pref?.mode === "voice_caption"
        ? "voice_caption"
        : "reference_voice";
  const chibiVoice =
    panelDraft?.chibiVoiceId === "yamato" || panelDraft?.chibiVoiceId === "mio"
      ? panelDraft.chibiVoiceId
      : pref?.chibi_voice_id === "yamato" || pref?.chibi_voice_id === "mio"
        ? pref.chibi_voice_id
        : p.manifest.voice_id === "yamato"
          ? "yamato"
          : "mio";
  const voiceName = pref?.voice_name ?? "";
  const voiceCaption = pref?.voice_caption ?? "";
  const probedVoices = state.irodoriProbe?.voices ?? [];
  const vcSupported = state.irodoriProbe ? state.irodoriProbe.supports_voice_caption : true;
  const managed = voiceName ? findManagedVoiceById(voiceName) : undefined;
  const loadedOnServer = isVoiceLoadedOnServer(voiceName);
  const draft = state.refVoiceDrafts.get(p.participant_id);

  let statusBadgeHtml = `<span class="voice-status-badge unset">⚪ 既定: chibi-tts（${chibiVoice === "yamato" ? "yamato・男性" : "mio・女性"}）</span>`;
  if (engine === "irodori_cpu") {
    if (mode === "reference_voice" && voiceName) {
      if (loadedOnServer) {
        statusBadgeHtml = `<span class="voice-status-badge ready">🟢 登録済み・利用可能（${escapeHtml(managed?.label || voiceName)}）</span>`;
      } else {
        statusBadgeHtml = `<span class="voice-status-badge pending">🟡 再起動待ち（serve 再起動後に「接続テスト」で確認）</span>`;
      }
    } else if (mode === "voice_caption") {
      statusBadgeHtml = `<span class="voice-status-badge ready">🟢 Voice Caption 設定中</span>`;
    } else {
      statusBadgeHtml = `<span class="voice-status-badge pending">🟡 参照音声未選択（サーバー既定 / none）</span>`;
    }
  }

  const voiceOptionsHtml = [
    `<option value="">（サーバー既定 / none）</option>`,
    ...probedVoices.map(
      (v) =>
        `<option value="${escapeHtml(v)}" ${v === voiceName ? "selected" : ""}>${escapeHtml(v)}</option>`,
    ),
  ].join("");

  const wslEnv = state.wslIrodoriEnv;
  const envMetaHtml = wslEnv
    ? wslEnv.available
      ? `<div class="ref-voice-env-meta">対象WSL: <code>${escapeHtml(wslEnv.distro || "既定")}</code> ／ 登録先: <code>${escapeHtml(wslEnv.voices_dir)}</code></div>`
      : `<div class="ref-voice-inspect-err">⚠ WSL2 検出エラー: ${escapeHtml(wslEnv.error ?? "irodori-cpu 未検出")}</div>`
    : `<div class="ref-voice-env-meta">WSL2 登録先を確認中…</div>`;

  const draftInspectHtml = draft?.error
    ? `<div class="ref-voice-inspect-err">❌ ${escapeHtml(draft.error)}</div>`
    : draft?.inspection
      ? `<div class="ref-voice-inspect-ok">
          ✅ 検証OK: <strong>${escapeHtml(draft.fileName)}</strong>（${draft.inspection.duration_secs.toFixed(1)}秒 / ${draft.inspection.sample_rate}Hz / ${draft.inspection.channels}ch）
          ${draft.inspection.warnings.map((w) => `<div class="voice-pref-warn">⚠ ${escapeHtml(w)}</div>`).join("")}
        </div>`
      : "";

  const registerBannerHtml = draft?.registerResult
    ? `<div class="ref-voice-restart-banner">
        <div><strong>✅ ${escapeHtml(draft.registerResult.restart_notice)}</strong></div>
        <div class="voice-pref-actions">
          <button type="button" class="btn-mini" data-probe-irodori-inline="${escapeHtml(p.participant_id)}">🔌 接続テスト</button>
          <button type="button" class="btn-mini" data-preview-ref-voice="${escapeHtml(p.participant_id)}" data-preview-voice-name="${escapeHtml(draft.registerResult.voice.voice_id)}" ${isVoiceLoadedOnServer(draft.registerResult.voice.voice_id) ? "" : `disabled title="irodori-cpu serve を再起動し、接続テストで読み込みを確認すると試聴できます"`}>🔊 試聴</button>
        </div>
      </div>`
    : draft?.registerError
      ? `<div class="ref-voice-inspect-err">
          <div>❌ ${escapeHtml(draft.registerError)}</div>
          ${
            draft.fallbackCommand
              ? `<button type="button" class="btn-mini" style="margin-top:4px" data-copy-fallback-voice-cmd="${escapeHtml(p.participant_id)}">📋 手動実行コマンドをコピー</button>`
              : ""
          }
        </div>`
      : "";

  const canRegister = Boolean(
    draft &&
      draft.wavBase64 &&
      draft.inspection &&
      !draft.error &&
      draft.rightsConfirmed &&
      !draft.busy &&
      (!wslEnv || wslEnv.available),
  );

  const activeManagedControlsHtml =
    engine === "irodori_cpu" && mode === "reference_voice" && voiceName
      ? `<div class="voice-pref-actions" style="margin-bottom:4px">
          <button type="button" class="btn-mini" data-preview-ref-voice="${escapeHtml(p.participant_id)}" data-preview-voice-name="${escapeHtml(voiceName)}" ${loadedOnServer ? "" : `disabled title="irodori-cpu serve を再起動し、接続テストで読み込みを確認すると試聴できます"`}>🔊 試聴（固定フレーズ）</button>
          <button type="button" class="btn-mini" data-probe-irodori-inline="${escapeHtml(p.participant_id)}">🔌 接続テスト</button>
          ${
            managed
              ? `<button type="button" class="btn-mini btn-kick" data-delete-managed-voice="${escapeHtml(managed.voice_id)}">🗑 削除</button>`
              : ""
          }
        </div>`
      : "";

  return `
    <div class="voice-pref-panel" data-voice-panel-for="${escapeHtml(p.participant_id)}">
      <div>${statusBadgeHtml}</div>
      ${activeManagedControlsHtml}
      <div class="voice-pref-row">
        <label class="voice-pref-label">音声エンジン
          <select class="voice-pref-engine" data-voice-engine-select="${escapeHtml(p.participant_id)}">
            <option value="chibi-tts" ${engine === "chibi-tts" ? "selected" : ""}>chibi-tts（既定・軽量）</option>
            <option value="irodori_cpu" ${engine === "irodori_cpu" ? "selected" : ""}>irodori-cpu（ローカルCPU）</option>
          </select>
        </label>
      </div>
      <div class="voice-pref-chibi-fields${engine === "chibi-tts" ? "" : " hidden"}">
        <label class="voice-pref-label">chibi-tts の声（次の発言から反映）
          <select class="voice-pref-chibi-select" data-chibi-voice-select="${escapeHtml(p.participant_id)}">
            <option value="mio" ${chibiVoice === "mio" ? "selected" : ""}>mio（女性）</option>
            <option value="yamato" ${chibiVoice === "yamato" ? "selected" : ""}>yamato（男性）</option>
          </select>
        </label>
      </div>
      <div class="voice-pref-irodori-fields${engine === "irodori_cpu" ? "" : " hidden"}">
        <div class="voice-pref-mode-row">
          <label class="toggle-inline">
            <input type="radio" name="vmode_${escapeHtml(p.participant_id)}" value="reference_voice" ${mode === "reference_voice" ? "checked" : ""}>
            <span>参照音声 (.voice.gguf)</span>
          </label>
          <label class="toggle-inline">
            <input type="radio" name="vmode_${escapeHtml(p.participant_id)}" value="voice_caption" ${mode === "voice_caption" ? "checked" : ""}>
            <span>Voice Caption</span>
          </label>
        </div>
        <div class="voice-pref-ref-box${mode === "reference_voice" ? "" : " hidden"}">
          ${
            probedVoices.length > 0
              ? `<select class="voice-pref-voice-select">${voiceOptionsHtml}</select>`
              : ""
          }
          <input type="text" class="voice-pref-voice-input" value="${escapeHtml(voiceName)}" placeholder="既存の声名（例: stage_xxxx.voice.gguf / 空欄でnone）" maxlength="128">
          <div class="ref-voice-upload-box" data-ref-voice-dropzone="${escapeHtml(p.participant_id)}">
            <div class="ref-voice-drop-hint">
              <span><strong>🎙 WAV から参照音声を登録</strong>（ローカル限定・推奨 3〜15秒）</span>
              <button type="button" class="btn-mini" data-pick-ref-wav="${escapeHtml(p.participant_id)}">📂 WAV を選択</button>
            </div>
            <div style="font-size:10.5px;color:#64748b">ここへ .wav をドラッグ＆ドロップしても登録できます。※追加・完全削除には <code>irodori-cpu serve</code> の再起動が必要です。</div>
            ${envMetaHtml}
            ${draftInspectHtml}
            <label class="ref-voice-check-row">
              <input type="checkbox" data-ref-rights-check="${escapeHtml(p.participant_id)}" ${draft?.rightsConfirmed ? "checked" : ""}>
              <span>自分の声、または権利者の許諾がある音声のみ使用します（元 WAV は変換後に即時削除）</span>
            </label>
            <label class="ref-voice-check-row">
              <input type="checkbox" data-ref-retain-check="${escapeHtml(p.participant_id)}" ${draft?.retainOnPc ? "checked" : ""}>
              <span>このPCに保持して次回も使う（OFF の場合は退室・アプリ終了時に自動削除）</span>
            </label>
            <div class="voice-pref-actions">
              <button type="button" class="btn-mini btn-voice-save" data-register-ref-wav="${escapeHtml(p.participant_id)}" ${canRegister ? "" : "disabled"}>${draft?.busy ? "⏳ 変換・登録中…" : "🎙 WAV を変換して登録"}</button>
            </div>
            ${registerBannerHtml}
          </div>
        </div>
        <div class="voice-pref-caption-box${mode === "voice_caption" ? "" : " hidden"}">
          <input type="text" class="voice-pref-caption-input" value="${escapeHtml(voiceCaption)}" placeholder="例: 落ち着いた低めの男性の声、明瞭に" maxlength="240">
          ${
            !vcSupported
              ? `<div class="voice-pref-warn">※ 接続中モデル（v5-mf 等）は Voice Caption 非対応の可能性があります（pdd4 / v5 を推奨）。</div>`
              : ""
          }
        </div>
      </div>
      <div class="voice-pref-actions">
        <button type="button" class="btn-mini btn-voice-save" data-save-voice-pref="${escapeHtml(p.participant_id)}">💾 声設定を保存</button>
        <button type="button" class="btn-mini" data-close-voice-panel="${escapeHtml(p.participant_id)}">閉じる</button>
      </div>
    </div>
  `;
}

async function ensureWslIrodoriEnvLoaded(): Promise<void> {
  if (state.wslIrodoriEnv) return;
  try {
    state.wslIrodoriEnv = await invoke<WslIrodoriEnvInfo>("get_irodori_wsl_env");
    if (state.openVoicePanelParticipantId) {
      renderParticipantsSidebar();
    }
  } catch (err) {
    state.wslIrodoriEnv = {
      available: false,
      distro: "",
      home_dir: "",
      binary_path: "",
      voices_dir: "",
      error: String(err),
    };
  }
}

function renderManagedVoicesList(): void {
  if (!els.irodoriManagedVoicesList) return;
  const list = state.voicePrefs?.managed_voices ?? [];
  const hasEphemeral = list.some((v) => !v.retain_on_pc);
  els.btnCleanupEphemeralVoices?.classList.toggle("hidden", !hasEphemeral);

  if (list.length === 0) {
    els.irodoriManagedVoicesList.innerHTML = `<div class="irodori-managed-empty">登録済みの参照音声はありません</div>`;
    return;
  }

  els.irodoriManagedVoicesList.innerHTML = list
    .map((v) => {
      const dt = new Date(v.registered_at_ms);
      const dateStr = Number.isNaN(dt.getTime())
        ? ""
        : dt.toLocaleString("ja-JP", { month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit" });
      const badgeClass = v.retain_on_pc ? "retained" : "ephemeral";
      const badgeLabel = v.retain_on_pc ? "PC保持" : "一時（退室時削除）";
      return `
        <div class="irodori-managed-item">
          <div class="irodori-managed-item-top">
            <span><strong>${escapeHtml(v.label)}</strong> <span class="irodori-managed-badge ${badgeClass}">${badgeLabel}</span></span>
            <button type="button" class="btn-mini btn-kick" data-delete-managed-voice="${escapeHtml(v.voice_id)}">🗑 削除</button>
          </div>
          <div class="irodori-managed-meta">ID: <code>${escapeHtml(v.voice_id)}</code> ／ 登録: ${escapeHtml(dateStr)}</div>
        </div>
      `;
    })
    .join("");
}

async function handleRefVoiceWavFile(participantId: string, file: File): Promise<void> {
  if (!file.name.toLowerCase().endsWith(".wav") && file.type && !file.type.includes("wav")) {
    showNotice("WAV（.wav）形式の音声ファイルを選択してください");
    return;
  }
  if (file.size > 16 * 1024 * 1024) {
    showNotice("WAV ファイルサイズが上限（16 MB）を超えています");
    return;
  }
  const prev = state.refVoiceDrafts.get(participantId);
  const reader = new FileReader();
  reader.onload = async () => {
    const dataUrl = typeof reader.result === "string" ? reader.result : "";
    if (!dataUrl) {
      showNotice("WAV ファイルの読み込みに失敗しました");
      return;
    }
    try {
      const inspection = await invoke<WavInspectionResult>("inspect_reference_voice_wav", {
        wavBase64: dataUrl,
      });
      state.refVoiceDrafts.set(participantId, {
        fileName: file.name,
        wavBase64: dataUrl,
        inspection,
        error: null,
        // WAV 差し替え時は権利同意を必ずリセットする
        rightsConfirmed: false,
        retainOnPc: prev?.retainOnPc ?? false,
        busy: false,
        registerResult: null,
        registerError: null,
        fallbackCommand: null,
      });
    } catch (err) {
      state.refVoiceDrafts.set(participantId, {
        fileName: file.name,
        wavBase64: "",
        inspection: null,
        error: String(err),
        rightsConfirmed: false,
        retainOnPc: prev?.retainOnPc ?? false,
        busy: false,
        registerResult: null,
        registerError: null,
        fallbackCommand: null,
      });
    }
    void ensureWslIrodoriEnvLoaded();
    renderParticipantsSidebar();
  };
  reader.onerror = () => {
    showNotice("WAV ファイルの読み込みに失敗しました");
  };
  reader.readAsDataURL(file);
}

async function playPreviewSpeechAudio(speech: RenderedMascotSpeech): Promise<void> {
  const mime = speech.mime || "audio/wav";
  const audio = new Audio(`data:${mime};base64,${speech.audio_base64}`);
  await audio.play();
}

async function runProbeIrodoriServer(): Promise<IrodoriCpuProbeResult> {
  const endpoint = els.irodoriEndpointInput?.value.trim() || "http://127.0.0.1:8080";
  const res = await invoke<IrodoriCpuProbeResult>("probe_irodori_cpu_server", {
    endpointUrl: endpoint,
  });
  state.irodoriProbe = res;
  renderIrodoriStatusBox(res);
  renderParticipantsSidebar();
  return res;
}

async function deleteManagedVoiceWithNotice(voiceId: string): Promise<void> {
  try {
    const res = await invoke<DeleteReferenceVoiceResult>("delete_irodori_reference_voice", {
      voiceId,
    });
    const prefs = await invoke<VoicePrefsState>("get_voice_prefs");
    state.voicePrefs = prefs;
    for (const [pid, pref] of state.participantVoicePrefs.entries()) {
      if (pref.voice_name === voiceId) {
        state.participantVoicePrefs.delete(pid);
      }
    }
    renderManagedVoicesList();
    renderParticipantsSidebar();
    state.renderedStageKey = "";
    renderStage();
    showNotice(res.warning ? `${res.notice}（詳細: ${res.warning}）` : res.notice);
  } catch (err) {
    showNotice(`参照音声の削除に失敗しました: ${String(err)}`);
  }
}

async function syncVoicePrefForParticipant(p: Participant): Promise<void> {
  try {
    const pref = await invoke<ParticipantVoicePref>("get_participant_voice_pref", {
      participantId: p.participant_id,
    });
    const prev = state.participantVoicePrefs.get(p.participant_id);
    if (
      !prev ||
      prev.engine !== pref.engine ||
      prev.mode !== pref.mode ||
      prev.voice_name !== pref.voice_name ||
      prev.voice_caption !== pref.voice_caption
    ) {
      state.participantVoicePrefs.set(p.participant_id, pref);
      renderParticipantsSidebar();
    }
  } catch {
    // 読込失敗時は chibi-tts 既定を維持
  }
}

async function loadVoicePrefsInitial(): Promise<void> {
  try {
    const prefs = await invoke<VoicePrefsState>("get_voice_prefs");
    state.voicePrefs = prefs;
    if (els.irodoriEndpointInput) {
      els.irodoriEndpointInput.value = prefs.irodori_cpu.endpoint_url || "http://127.0.0.1:8080";
    }
    if (els.irodoriModelInput) {
      els.irodoriModelInput.value = prefs.irodori_cpu.model || "";
    }
    renderManagedVoicesList();
    const startupNotice = await invoke<string | null>("take_startup_voice_cleanup_notice");
    if (startupNotice) {
      showNotice(startupNotice);
    }
  } catch {
    // ignore
  }
}

function renderIrodoriStatusBox(res: IrodoriCpuProbeResult): void {
  if (!els.irodoriStatusBox) return;
  els.irodoriStatusBox.classList.remove("hidden");
  if (res.reachable) {
    const modelNames =
      res.models.length > 0 ? res.models.map((m) => m.id).join(", ") : "（モデル一覧空）";
    const voiceNames =
      res.voices.length > 0 ? res.voices.join(", ") : "（登録済み .voice.gguf なし・none で利用可）";
    const vcLabel = res.supports_voice_caption ? "対応" : "非対応（参照音声のみ）";
    els.irodoriStatusBox.className = "irodori-status-box ok";
    els.irodoriStatusBox.innerHTML = `
      <div><strong>✅ 接続OK</strong> (${escapeHtml(res.endpoint_url)})</div>
      <div>モデル: <code>${escapeHtml(modelNames)}</code></div>
      <div>登録済み声: <code>${escapeHtml(voiceNames)}</code></div>
      <div>Voice Caption: ${escapeHtml(vcLabel)}</div>
    `;
  } else {
    els.irodoriStatusBox.className = "irodori-status-box err";
    els.irodoriStatusBox.innerHTML = `
      <div><strong>⚠ 接続できませんでした</strong> (${escapeHtml(res.endpoint_url)})</div>
      <div>${escapeHtml(res.error ?? "サーバー未起動")}</div>
      <div class="irodori-troubleshoot">
        WSL2 で <code>irodori-cpu serve</code> が起動しているか確認してください。起動中なのに届かない場合は Windows 側 <code>~/.wslconfig</code> の <code>localhostForwarding=true</code>（変更後は <code>wsl --shutdown</code> で再起動）やポート番号（既定 8080）を確認してください。
      </div>
    `;
  }
}

async function syncCustomAvatarForParticipant(p: Participant): Promise<void> {
  try {
    const info = await invoke<CustomAvatarInfo | null>("get_custom_participant_avatar", {
      participantId: p.participant_id,
    });
    const prev = state.customAvatars.get(p.participant_id);
    if (info) {
      if (!prev || prev.data_url !== info.data_url) {
        state.customAvatars.set(p.participant_id, info);
        state.renderedStageKey = "";
        renderParticipantsSidebar();
        renderStage();
      }
    } else if (prev) {
      state.customAvatars.delete(p.participant_id);
      state.renderedStageKey = "";
      renderParticipantsSidebar();
      renderStage();
    }
  } catch {
    // 読込失敗時は既定アバターまたは立ち絵を維持
  }
}

function isJoinPreviewRev(rev?: string | null): boolean {
  return Boolean(rev && (rev === "join_png" || rev.startsWith("join_png#")));
}

async function syncAvatarCacheForParticipant(p: Participant): Promise<void> {
  void syncCustomAvatarForParticipant(p);
  void syncVoicePrefForParticipant(p);
  // セキュリティ要件（Muse レビュー）：未承認（observer）中はプレビュー画像を含め UI へロード・表示しない
  if (!p.permissions.can_post && !p.permissions.can_relay) {
    return;
  }
  if (!p.manifest.has_avatar_sprites) {
    avatarCutoutManager.clearParticipant(p.participant_id);
    if (state.avatarSprites.delete(p.participant_id)) {
      state.renderedStageKey = "";
      renderStage();
    }
    return;
  }
  const rev = p.manifest.avatar_revision ?? "cached";
  const existing = state.avatarSprites.get(p.participant_id);
  if (existing && existing.revision === rev) {
    return;
  }
  try {
    const sprites = await invoke<AvatarSpriteDataUrl[]>("get_participant_avatars", {
      participantId: p.participant_id,
    });
    avatarCutoutManager.clearParticipant(p.participant_id);
    state.avatarSprites.set(p.participant_id, { revision: rev, sprites });
    state.renderedStageKey = "";
    renderStage();
    // プレビュー（join_png / join_png#<hash>）到着時は竜巻召喚を継続し、正式セット到着時に 100% 実体化フィニッシュする
    if (activePushDropSummonPid === p.participant_id && !isJoinPreviewRev(rev)) {
      completePushDropSummonFn?.(p);
    }
    if (sprites.length > 0) {
      const currentEmo = state.participantEmotions[p.participant_id] ?? "neutral";
      const currentLevel = state.lipSyncLevels[p.participant_id] ?? 0;
      const firstSprite = resolveAvatarSpriteEntry(sprites, currentEmo, currentLevel);
      if (firstSprite) {
        // 表示中の 1 枚を最優先で切り抜き、残りの感情・口パクフレームは裏で 1 枚ずつ温める
        avatarCutoutManager.ensureCutout(
          p.participant_id,
          rev,
          firstSprite.emotion,
          firstSprite.mouth,
          firstSprite.data_url,
          () => {
            applyCastPlacementsToDom();
            updateMouthSvgs();
          },
        );
      }
      avatarCutoutManager.scheduleBackgroundWarmup(
        p.participant_id,
        rev,
        sprites,
        currentEmo,
        () => {
          updateMouthSvgs();
        },
      );
    }
  } catch {
    // キャッシュ取得失敗時は SVG フォールバックを維持
  }
}

function renderStageLocationPlate(): void {
  if (!els.stageLocationPlate) return;
  const detail = state.currentThread;
  if (!detail) {
    els.stageLocationPlate.classList.add("is-lobby");
    els.stageLocationPlate.classList.remove("is-stage");
    els.stageLocationBadge.textContent = "🏛 会場ロビー";
    const venueCount = state.participants.length;
    const actionState = resolveCreateThreadActionState(state.participants);
    if (venueCount === 0) {
      els.stageLocationSub.textContent =
        "① 左の「＋ AI を招待」やマスコットの D&D で参加者を集めましょう";
    } else if (!actionState.canStartRelay) {
      els.stageLocationSub.textContent =
        `会場在席 ${venueCount}名 ・ あと ${actionState.missingCount}名が投稿・リレー許可で参加すると、② 左のお題から自動会話を始められます`;
    } else {
      els.stageLocationSub.textContent =
        `会場在席 ${venueCount}名 ・ ② 左の「新しい会話を始める」にお題を入れて舞台へ進みましょう`;
    }
    return;
  }

  els.stageLocationPlate.classList.remove("is-lobby");
  els.stageLocationPlate.classList.add("is-stage");
  const activeRelayTid = state.relayStatus.running ? state.relayStatus.thread_id ?? null : null;
  const st = resolveLobbyThreadStatus(
    {
      thread_id: detail.meta.thread_id,
      running: activeRelayTid === detail.meta.thread_id || state.demoRunning,
      stop_reason: detail.stopped?.reason ?? null,
    },
    activeRelayTid,
    state.relayStatus.running,
  );
  const stageMembers = getEffectiveStageParticipants().length;
  els.stageLocationBadge.textContent = `🎭 舞台（${st.label}）`;
  els.stageLocationSub.textContent = `「${detail.meta.title}」 ・ 登壇 ${stageMembers}名`;
}

function renderStage(): void {
  renderStageLocationPlate();
  const rawEffective = getEffectiveStageParticipants();
  // 参加者は舞台上にちょうど1回だけ表示する
  const seenIds = new Set<string>();
  const effective: Participant[] = [];
  for (const p of rawEffective) {
    if (seenIds.has(p.participant_id)) continue;
    seenIds.add(p.participant_id);
    effective.push(p);
  }
  if (effective.length === 0) {
    const isClosedThreadView = Boolean(state.currentThread && isCurrentThreadClosed());
    const isOpenThreadEmpty = Boolean(state.currentThread && !isClosedThreadView);
    const hasVenueMembers = state.participants.length > 0;
    const emptyKey = isClosedThreadView
      ? "__empty_closed_thread__"
      : isOpenThreadEmpty
        ? hasVenueMembers
          ? "__empty_thread_members__"
          : "__empty_thread_no_venue__"
        : "__empty_lobby__";
    if (state.renderedStageKey !== emptyKey) {
      state.renderedStageKey = emptyKey;
      if (isClosedThreadView) {
        els.stageGrid.innerHTML = `
          <div class="stage-empty-guide" id="stage-empty-guide" role="status">
            <div class="stage-empty-title">🏁 この会議は閉会済みです</div>
            <div class="stage-empty-step primary">
              <span class="stage-empty-badge">振り返り</span>
              <div>
                会話ログで発言履歴を確認したり、上部の<strong>「🎞 振り返り再生」</strong>や<strong>「📄 HTML」</strong>で記録を見返せます。
              </div>
            </div>
            <div class="stage-empty-step secondary">
              新しい会話を始める場合は、上部の<strong>「🏛 ロビーへ戻る」</strong>から会場ロビーへ戻ってください。
            </div>
          </div>
        `;
      } else if (isOpenThreadEmpty) {
        els.stageGrid.innerHTML = hasVenueMembers
          ? `
            <div class="stage-empty-guide" id="stage-empty-guide" role="status">
              <div class="stage-empty-title">🎭 このスレッドにはまだ登壇者がいません</div>
              <div class="stage-empty-step primary">
                <span class="stage-empty-badge">操作ガイド</span>
                <div>
                  左の参加者カード（<strong>👁 観覧のみ</strong>）から<strong>「＋ 登壇」</strong>を押すと、このスレッドの舞台表示と司会・指名候補へ迎えられます。
                </div>
              </div>
              <div class="stage-empty-step secondary">
                補足：閉会済み・過去のスレッドでは、会場に入室した AI は自動参加せず観覧のみのまま保持されます。
              </div>
            </div>
          `
          : `
            <div class="stage-empty-guide" id="stage-empty-guide" role="status">
              <div class="stage-empty-title">🎭 このスレッドにはまだ登壇者がいません</div>
              <div class="stage-empty-step primary">
                <span class="stage-empty-badge">操作ガイド</span>
                <div>
                  左の<strong>「① 参加者を集める（会場）」</strong>から AI を招待するか、Desktop Mascot を画面へドラッグ＆ドロップして参加者を呼んでください。
                </div>
              </div>
            </div>
          `;
      } else {
        els.stageGrid.innerHTML = `
          <div class="stage-empty-guide" id="stage-empty-guide" role="status">
            <div class="stage-empty-title">🏛 ここは会場ロビーです</div>
            <div class="stage-empty-step primary">
              <span class="stage-empty-badge">ステップ①</span>
              <div>
                <strong>参加者を招待して集める</strong>：左の<strong>「＋ AI を舞台へ招待する」</strong>、または起動中の Desktop Mascot を画面へドラッグ＆ドロップしてください。
              </div>
            </div>
            <div class="stage-empty-step secondary">
              <span class="stage-empty-badge">ステップ②</span>
              <div>
                <strong>スレッドを作成して舞台へ</strong>：メンバーが集まったら左の<strong>「② 新しい会話を始める」</strong>にお題を入れて会話を開始します。
              </div>
            </div>
          </div>
        `;
      }
    }
    renderSpeechDisplay();
    return;
  }

  const key = effective
    .map((p) => {
      const spriteEntry = state.avatarSprites.get(p.participant_id);
      const customEntry = state.customAvatars.get(p.participant_id);
      return `${p.participant_id}:${p.display_name}:${p.owner_label ?? ""}:${p.manifest.voice_id}:${p.manifest.accent_color}:${p.manifest.supports_render_voice ? "1" : "0"}:${p.declared_capabilities?.status ?? ""}:${spriteEntry?.revision ?? ""}:${spriteEntry?.sprites.length ?? 0}:${customEntry ? `${customEntry.key}:${customEntry.size_bytes}` : ""}`;
    })
    .join("|");
  if (key === state.renderedStageKey && els.stageGrid.childElementCount === effective.length) {
    updateStageStatusOnly();
    applyCastPlacementsToDom();
    renderSpeechDisplay();
    return;
  }
  state.renderedStageKey = key;
  els.stageGrid.innerHTML = "";

  for (const p of effective) {
    const { text: statusLabel, isSpeaking, visualState } = getStageStatusText(p);
    const customAvatar = state.customAvatars.get(p.participant_id) ?? null;
    const displayInfo = resolveParticipantSpriteDisplay(p.participant_id, "auto");
    const spriteUrl = customAvatar ? null : displayInfo.spriteUrl;
    const defaultAvatar = resolveDefaultAvatar(p, spriteUrl);
    const currentEmotion = state.participantEmotions[p.participant_id] ?? "neutral";
    const emotionKind: DefaultAvatarKind = defaultAvatar
      ? defaultAvatar.kind
      : p.client_kind === "human"
        ? "human"
        : "ai";
    const emotionEffect = resolveDefaultAvatarEmotionEffect(emotionKind, currentEmotion);
    const effectiveAccent =
      !defaultAvatar && emotionEffect.emotion === "neutral"
        ? p.manifest.accent_color || emotionEffect.accentColor
        : emotionEffect.accentColor;

    const card = document.createElement("div");
    card.className = `stage-card mode-circle${isSpeaking ? " speaking" : ""}${defaultAvatar ? " has-default-avatar" : ""}${customAvatar ? " has-custom-avatar" : ""}`;
    card.style.setProperty("--card-accent", effectiveAccent);
    card.style.setProperty("--wave-color", emotionEffect.waveColor);
    card.style.setProperty("--orbit-duration", `${emotionEffect.orbitDurationSec}s`);
    card.dataset.emotionKind = emotionKind;
    if (defaultAvatar) {
      card.dataset.defaultAvatarKind = defaultAvatar.kind;
    }
    card.dataset.baseAccent = p.manifest.accent_color || emotionEffect.accentColor;
    card.dataset.emotion = emotionEffect.emotion;
    card.dataset.lastBadgeEmotion = "neutral";
    card.dataset.participantId = p.participant_id;
    card.dataset.displayMode = "circle";
    card.dataset.visualState = visualState;

    const avatarInnerHtml = spriteUrl
      ? `<img class="avatar-sprite-img" data-sprite-for="${escapeHtml(p.participant_id)}" src="${escapeHtml(spriteUrl)}" alt="${escapeHtml(p.display_name)}">`
      : `<img class="default-avatar-img" data-default-avatar-for="${escapeHtml(p.participant_id)}" src="${escapeHtml(customAvatar ? customAvatar.data_url : defaultAvatar!.src)}" alt="${escapeHtml(p.display_name)}">`;

    const orbitRingHtml = "";

    const emotionBadgeHtml = `<div class="stage-emotion-badge" data-emotion-badge-for="${escapeHtml(p.participant_id)}" aria-hidden="true"></div>`;

    const ttsMuted =
      !state.speechConfig.enabled || state.speechConfig.participants[p.participant_id] === false;
    const voiceWaveHtml = `<div class="stage-voice-wave${ttsMuted ? " is-muted" : ""}" data-wave-for="${escapeHtml(p.participant_id)}" aria-hidden="true">
          <span class="stage-voice-bar"></span>
          <span class="stage-voice-bar"></span>
          <span class="stage-voice-bar"></span>
          <span class="stage-voice-bar"></span>
          <span class="stage-voice-bar"></span>
          <span class="stage-voice-bar"></span>
          <span class="stage-voice-bar"></span>
        </div>`;

    const voiceLabel =
      p.manifest.supports_render_voice || p.manifest.voice_engine === "pushed_audio"
        ? `🎙 専用声（${p.manifest.voice_engine === "pushed_audio" ? "Push" : `予備: ${p.manifest.voice_id || "mio"}`}）`
        : p.manifest.voice_engine === "irodori_cpu"
          ? `🎙 irodori-cpu（予備: ${p.manifest.voice_id || "mio"}）`
          : `chibi-tts: ${p.manifest.voice_id || "mio"}`;
    const stageOwnerText = formatOwnerLabelChip(p.owner_label);
    const stageOwnerHtml = stageOwnerText
      ? `<div class="stage-card-owner" title="参加者による自己申告ラベル">${escapeHtml(stageOwnerText)}</div>`
      : "";

    const avatarBlockHtml = `<div class="stage-avatar-shell">
          ${orbitRingHtml}
          <div class="stage-avatar">
            <div class="stage-avatar-mask">
              ${avatarInnerHtml}
              <div class="stage-scanlines" aria-hidden="true"></div>
            </div>
          </div>
          ${emotionBadgeHtml}
        </div>`;

    card.innerHTML = `
      <div class="char-bubble hidden" data-bubble-for="${escapeHtml(p.participant_id)}">
        <div class="char-bubble-speaker" style="color:${escapeHtml(effectiveAccent)}">
          <span class="stage-card-dot"></span>
          <span>${escapeHtml(p.display_name)}</span>
        </div>
        <div class="char-bubble-text"></div>
      </div>
      ${avatarBlockHtml}
      ${voiceWaveHtml}
      <div class="stage-ground-shadow" aria-hidden="true"></div>
      <div class="stage-card-info">
        <div class="stage-card-name">
          <span class="stage-card-dot"></span>
          <span>${escapeHtml(p.display_name)}</span>
          <span class="stage-moderator-badge hidden" title="このスレッドの司会（進行・指名・閉会役）">🎙 司会</span>
        </div>
        ${stageOwnerHtml}
        <div class="stage-card-status">${renderStageStatusInnerHtml(statusLabel, isSpeaking)}</div>
        <div class="stage-card-voice">${escapeHtml(voiceLabel)}</div>
      </div>
      <div class="card-resize-handle" data-resize-for="${escapeHtml(p.participant_id)}" title="ドラッグで拡大縮小">⤡</div>
    `;
    syncCardVisualState(card, p);
    if (
      activeDropSummonName &&
      (p.participant_id === activePushDropSummonPid || p.display_name === activeDropSummonName) &&
      activeDropSummonPct < 100
    ) {
      const imgEl = card.querySelector<HTMLElement>("img");
      if (imgEl) {
        const clipTop = Math.max(8, Math.min(88, 100 - activeDropSummonPct));
        imgEl.classList.add("stage-actor-summoning");
        imgEl.style.setProperty("--summon-clip-top", `${clipTop}%`);
        if (
          (p.manifest.has_avatar_sprites || p.participant_id === activePushDropSummonPid) &&
          !spriteUrl
        ) {
          imgEl.style.opacity = "0";
        }
      }
    }
    els.stageGrid.appendChild(card);
  }
  updateMouthSvgs();
  applyCastPlacementsToDom();
  renderSpeechDisplay();
}

function updateSpeakingHighlightOnly(): void {
  const speakingPostId = state.speechStatus.speaking_post_id;
  const items = els.resList.querySelectorAll<HTMLElement>(".res-item");
  for (const item of items) {
    const isSpeaking = Boolean(speakingPostId && item.dataset.postId === speakingPostId);
    item.classList.toggle("speaking", isSpeaking);
    const head = item.querySelector(".res-head");
    if (!head) continue;
    const existingBadge = head.querySelector(".speaking-badge");
    if (isSpeaking && !existingBadge) {
      const badge = document.createElement("span");
      badge.className = "speaking-badge";
      badge.textContent = "🔊 読み上げ中";
      head.appendChild(badge);
    } else if (!isSpeaking && existingBadge) {
      existingBadge.remove();
    }
  }
}

function updateMouthSvgs(): void {
  const mouths = els.stageGrid.querySelectorAll<SVGEllipseElement>(".avatar-mouth");
  for (const m of mouths) {
    const pid = m.dataset.mouthFor;
    const level = pid ? state.lipSyncLevels[pid] ?? 0 : 0;
    const ry = 2 + level * 7.5;
    const rx = 6.5 + level * 2.5;
    m.setAttribute("ry", ry.toFixed(1));
    m.setAttribute("rx", rx.toFixed(1));
  }
  const waves = els.stageGrid.querySelectorAll<HTMLElement>(".stage-voice-wave");
  for (const wave of waves) {
    const pid = wave.dataset.waveFor;
    const card = wave.closest<HTMLElement>(".stage-card");
    const ttsMuted =
      !state.speechConfig.enabled ||
      Boolean(pid && state.speechConfig.participants[pid] === false);
    wave.classList.toggle("is-muted", ttsMuted);
    const isSpeaking = !ttsMuted && Boolean(card?.classList.contains("speaking"));
    const level = pid ? state.lipSyncLevels[pid] ?? 0 : 0;
    const heights = computeVoiceWaveHeights(level, isSpeaking);
    const bars = wave.querySelectorAll<HTMLElement>(".stage-voice-bar");
    bars.forEach((bar, idx) => {
      const h = heights[idx] ?? 0.22;
      bar.style.setProperty("--bar-scale", String(h));
    });
  }
  const stageCards = els.stageGrid.querySelectorAll<HTMLElement>(".stage-card");
  for (const card of stageCards) {
    const pid = card.dataset.participantId;
    const kind =
      (card.dataset.emotionKind as DefaultAvatarKind) ||
      (card.dataset.defaultAvatarKind as DefaultAvatarKind) ||
      "ai";
    if (!pid) continue;
    const rawEmo = state.participantEmotions[pid] ?? "neutral";
    const eff = resolveDefaultAvatarEmotionEffect(kind, rawEmo);
    card.dataset.emotion = eff.emotion;
    const isDefaultAvatar = card.classList.contains("has-default-avatar");
    const accent =
      !isDefaultAvatar && eff.emotion === "neutral"
        ? card.dataset.baseAccent || eff.accentColor
        : eff.accentColor;
    card.style.setProperty("--card-accent", accent);
    card.style.setProperty("--wave-color", eff.waveColor);
    card.style.setProperty("--orbit-duration", `${eff.orbitDurationSec}s`);

    const badge = card.querySelector<HTMLElement>(".stage-emotion-badge");
    if (badge) {
      const isOffline = card.dataset.visualState === "offline";
      const prevEmo = card.dataset.lastBadgeEmotion || "neutral";
      if (isOffline || !eff.badgeSymbol) {
        if (prevEmo !== eff.emotion) {
          card.dataset.lastBadgeEmotion = eff.emotion;
        }
        if (isOffline) {
          badge.classList.remove("is-pop");
        }
      } else if (prevEmo !== eff.emotion) {
        card.dataset.lastBadgeEmotion = eff.emotion;
        badge.textContent = eff.badgeSymbol;
        badge.classList.remove("is-pop");
        void badge.offsetWidth;
        badge.classList.add("is-pop");
      }
    }
  }
  const imgs = els.stageGrid.querySelectorAll<HTMLImageElement>(".avatar-sprite-img");
  for (const img of imgs) {
    const pid = img.dataset.spriteFor;
    if (!pid) continue;
    const card = img.closest<HTMLElement>(".stage-card");
    const reqMode = normalizeCastDisplayMode(card?.dataset.requestedDisplayMode);
    const displayInfo = resolveParticipantSpriteDisplay(pid, reqMode);
    if (card) {
      card.dataset.displayMode = displayInfo.effectiveMode;
      card.classList.toggle("mode-bust", displayInfo.effectiveMode === "bust");
      card.classList.toggle("mode-circle", displayInfo.effectiveMode === "circle");
    }
    if (displayInfo.spriteUrl && img.src !== displayInfo.spriteUrl) {
      img.src = displayInfo.spriteUrl;
    }
    if (card) {
      syncScanlineMask(card, displayInfo.effectiveMode === "bust" ? displayInfo.spriteUrl : null);
    }
  }
}

function resolveThreadMemberCount(t: ThreadSummary): number {
  const cached = state.threadMembershipByThread[t.thread_id];
  if (cached) return cached.member_ids.length;
  return t.member_count ?? 0;
}

function renderThreadList(): void {
  els.threadList.innerHTML = "";
  const activeRelayTid = state.relayStatus.running ? state.relayStatus.thread_id ?? null : null;
  if (els.btnOpenThreadHistory) {
    els.btnOpenThreadHistory.textContent = `📚 履歴 (${state.threads.length})`;
  }

  // Issue #57: 左サイドバー「スレッド状況」は進行中・停止中・待機中のみを表示し、
  // 閉会済みの過去履歴は観察日記の「📚 スレッド履歴」タブへ集約する
  const activeThreads = sortThreadsForLobby(
    state.threads,
    activeRelayTid,
    state.relayStatus.running,
  ).filter(
    (t) => reader || resolveLobbyThreadStatus(t, activeRelayTid, state.relayStatus.running).kind !== "closed",
  );

  if (activeThreads.length === 0) {
    const empty = document.createElement("div");
    empty.className = "field-label";
    empty.textContent =
      state.threads.length > 0
        ? "進行中・待機中のスレッドはありません（過去ログは「📚 履歴」へ）"
        : "まだスレッドがありません";
    els.threadList.appendChild(empty);
    return;
  }

  for (const t of activeThreads) {
    const btn = document.createElement("button");
    btn.type = "button";
    const isActive = state.currentThread?.meta.thread_id === t.thread_id;
    const st = resolveLobbyThreadStatus(t, activeRelayTid, state.relayStatus.running);
    const memberCount = resolveThreadMemberCount(t);
    btn.className = `thread-item${isActive ? " active" : ""}`;
    btn.dataset.threadId = t.thread_id;
    btn.innerHTML = `
      <div class="thread-item-head">
        <span class="thread-item-title">${escapeHtml(t.title)}</span>
        <span class="thread-status-badge ${st.kind}">${escapeHtml(st.label)}</span>
      </div>
      <div class="thread-item-meta">
        <span>レス ${t.post_count}件 ・ 登壇 ${memberCount}名</span>
        <span>${escapeHtml(formatShortTime(t.created_at))}</span>
      </div>
    `;
    btn.addEventListener("click", () => {
      void selectThread(t.thread_id);
    });
    els.threadList.appendChild(btn);
  }
}

function formatSpeechFooter(post: PostRecord): { text: string; cls: string } | null {
  if (!post.speech_status) {
    return null;
  }
  switch (post.speech_status) {
    case "completed":
      if (post.speech_reason) {
        return { text: `🔊 読み上げ完了（${post.speech_reason}）`, cls: "warn" };
      }
      return { text: "🔊 読み上げ完了", cls: "ok" };
    case "skipped":
      return { text: `🔇 省略: ${post.speech_reason ?? "読み上げOFF"}`, cls: "" };
    case "skipped_queue_full":
      return { text: `⚠ キュー上限省略: ${post.speech_reason ?? ""}`, cls: "warn" };
    case "cancelled":
      return { text: `■ キャンセル: ${post.speech_reason ?? ""}`, cls: "warn" };
    default:
      return {
        text: `⚠ 読み上げ省略 (${post.speech_status}): ${post.speech_reason ?? "エラー"}`,
        cls: "warn",
      };
  }
}

function renderThreadDetail(): void {
  const detail = state.currentThread;
  const hasThread = detail !== null;
  const hasPosts = Boolean(detail && detail.posts.length > 0);
  const busy = state.demoRunning || state.relayStatus.running || state.replay.active;
  els.postBodyInput.disabled = !hasThread || state.replay.active;
  els.btnSubmitPost.disabled = !hasThread || state.replay.active;
  els.btnDemoDialogue.disabled = !hasThread || busy;
  els.btnStartRelay.disabled = !hasThread || busy;
  els.btnReplayToggle.disabled = !hasThread || state.demoRunning || state.relayStatus.running;
  els.btnExportHtml.disabled = !hasThread;

  if (!detail) {
    const activeRelayTid = state.relayStatus.running ? state.relayStatus.thread_id ?? null : null;
    els.threadTitle.textContent = "🏛 会場ロビー";
    els.threadMetaLine.textContent = `会場在席 ${state.participants.length}名 ・ 全スレッド ${state.threads.length}件`;
    els.threadMetaLine.title = "会場全体の在席メンバーを確認し、新しい会話を始められます";
    els.footerThreadId.textContent = "";
    els.stopBanner.classList.add("hidden");
    els.resList.innerHTML = "";

    const panel = document.createElement("div");
    panel.className = "lobby-panel";
    panel.id = "lobby-overview-panel";

    if (activeRelayTid) {
      const runningSummary = state.threads.find((t) => t.thread_id === activeRelayTid);
      const banner = document.createElement("div");
      banner.className = "lobby-running-banner";
      banner.setAttribute("role", "status");
      const titleText = runningSummary?.title ?? "進行中のスレッド";
      banner.innerHTML = `
        <div class="lobby-running-banner-text">
          <strong>🟢 リレー進行中</strong>
          <span>「${escapeHtml(titleText)}」が裏で進行中です（ロビー移動中も停止しません）</span>
        </div>
        <button type="button" class="btn-primary btn-mini lobby-return-running-btn">🎭 進行中の舞台へ戻る</button>
      `;
      banner.querySelector(".lobby-return-running-btn")?.addEventListener("click", () => {
        void selectThread(activeRelayTid);
      });
      panel.appendChild(banner);
    }

    const intro = document.createElement("div");
    intro.className = "lobby-intro-card";
    intro.innerHTML = `
      <div class="lobby-intro-title">会場ロビー</div>
      <p class="lobby-intro-desc">会場に在席中のメンバーが舞台に表示されます。左のフォームから新しい会話を始めるか、左の「スレッド状況」／観察日記の「📚 スレッド履歴」から各スレッドの舞台へ移動できます。</p>
      <div style="margin-top:8px">
        <button type="button" class="btn-mini lobby-open-history-btn">📚 スレッド履歴を開く (${state.threads.length}件)</button>
      </div>
    `;
    intro.querySelector(".lobby-open-history-btn")?.addEventListener("click", () => {
      openDiaryModal("threads");
    });
    panel.appendChild(intro);

    els.resList.appendChild(panel);
    return;
  }

  els.threadTitle.textContent = detail.meta.title;
  const metaDisplay = resolveThreadMetaDisplay(
    detail.meta.thread_id,
    detail.posts.length,
    detail.presence_events.length,
  );
  els.threadMetaLine.textContent = metaDisplay.text;
  els.threadMetaLine.title = metaDisplay.tooltip;
  els.footerThreadId.textContent = state.demoMode
    ? `JSONL: ${detail.meta.thread_id}.jsonl`
    : "";

  els.resList.innerHTML = "";
  const participantMap = new Map(state.participants.map((p) => [p.participant_id, p]));
  const speakingPostId = state.speechStatus.speaking_post_id;
  // 2回目以降の moderator_assigned（途中交代）を after_res_no ごとにマップ化してログへ区切り表示
  const modEvents = detail.moderator_events ?? [];
  const modChangesByAfterRes = new Map<number, typeof modEvents>();
  for (let i = 1; i < modEvents.length; i += 1) {
    const ev = modEvents[i];
    const key = ev.after_res_no ?? 0;
    const list = modChangesByAfterRes.get(key) ?? [];
    list.push(ev);
    modChangesByAfterRes.set(key, list);
  }
  const appendModDividers = (afterResNo: number) => {
    const list = modChangesByAfterRes.get(afterResNo);
    if (!list) return;
    for (const ev of list) {
      const div = document.createElement("div");
      div.className = "moderator-change-divider";
      const t = ev.created_at ? `（${formatShortTime(ev.created_at)}）` : "";
      div.textContent = `🎙 司会が「${ev.moderator_name}」に交代しました${t}`;
      els.resList.appendChild(div);
    }
  };
  appendModDividers(0);

  for (const post of detail.posts) {
    const item = document.createElement("article");
    const isSpeaking = speakingPostId === post.post_id;
    const isNew = state.latestAddedPostId === post.post_id;
    const isRetracted = Boolean(post.retracted);
    item.className = `res-item${isSpeaking ? " speaking" : ""}${isNew ? " is-new" : ""}${isRetracted ? " retracted" : ""}`;
    item.dataset.postId = post.post_id;

    const pInfo = participantMap.get(post.speaker);
    const color = pInfo?.manifest.accent_color || "#1e293b";
    const demoBadgeHtml = post.is_demo ? `<span class="demo-badge">DEMO</span>` : "";
    const retractedBadgeHtml = isRetracted
      ? `<span class="perm-badge observer">取消済</span>`
      : "";
    const emotionsHtml = isRetracted
      ? ""
      : post.emotion_tags
          .map((tag) => `<span class="emotion-badge">[${escapeHtml(tag)}]</span>`)
          .join("");
    const speakingHtml =
      isSpeaking && !isRetracted
        ? `<span class="speaking-badge">🔊 読み上げ中</span>`
        : "";
    const foot = isRetracted ? null : formatSpeechFooter(post);
    const footHtml = foot
      ? `<div class="res-speech-foot ${foot.cls}">${escapeHtml(foot.text)}</div>`
      : "";
    const displayBody = isRetracted ? RETRACTED_POST_PLACEHOLDER : post.body;

    item.innerHTML = `
      <div class="res-head">
        <span class="res-no">${post.res_no}</span>
        <span class="res-speaker" style="color:${escapeHtml(color)}">${escapeHtml(post.speaker_name)}</span>
        ${demoBadgeHtml}
        ${retractedBadgeHtml}
        <span class="res-time">${escapeHtml(formatShortTime(post.created_at))}</span>
        ${emotionsHtml}
        ${speakingHtml}
      </div>
      <div class="res-body">${escapeHtml(displayBody)}</div>
      ${footHtml}
    `;
    els.resList.appendChild(item);
    appendModDividers(post.res_no);
  }

  renderStopBanner();

  if (state.logDrawer.open && state.logDrawer.autoFollow) {
    els.boardScroll.scrollTop = els.boardScroll.scrollHeight;
  }
}

function renderStopBanner(): void {
  const stopped = state.currentThread?.stopped ?? null;
  const isClosingPhase =
    state.relayStatus.running &&
    (state.relayStatus.phase === "closing_speech" ||
      state.relayStatus.phase === "closing_grace") &&
    (!state.relayStatus.thread_id ||
      state.relayStatus.thread_id === state.currentThread?.meta.thread_id);
  if (isClosingPhase) {
    els.stopBanner.classList.remove("hidden");
    els.stopBanner.classList.add("moderator-closed");
    els.stopBannerResume.classList.add("hidden");
    els.btnCloseStoppedThread.classList.add("hidden");
    if (state.relayStatus.phase === "closing_grace") {
      els.stopBannerText.textContent = "⏳ 閉会中（まもなく終了します）…";
      els.stopBannerCode.textContent = "closing_grace";
      return;
    }
    const remaining =
      (state.speechStatus.speaking_speech_id ? 1 : 0) +
      Math.max(0, state.speechStatus.queue_len || 0);
    els.stopBannerText.textContent =
      remaining > 0
        ? `⏳ 閉会中（読み上げ完了待ち・残り ${remaining} 件）…`
        : "⏳ 閉会中（読み上げ完了待ち）…";
    els.stopBannerCode.textContent = "closing_speech";
    return;
  }
  if (!stopped || state.relayStatus.running) {
    els.stopBanner.classList.remove("moderator-closed");
    els.stopBanner.classList.add("hidden");
    els.stopBannerResume.classList.add("hidden");
    els.btnCloseStoppedThread.classList.add("hidden");
    return;
  }
  els.stopBanner.classList.remove("hidden");
  const isModeratorClosed = stopped.reason === "moderator_closed";
  els.stopBanner.classList.toggle("moderator-closed", isModeratorClosed);
  els.stopBannerResume.classList.toggle(
    "hidden",
    isModeratorClosed || Boolean(state.relayStatus.running),
  );
  els.btnCloseStoppedThread.classList.toggle(
    "hidden",
    isModeratorClosed || Boolean(state.relayStatus.running)
  );
  if (!isModeratorClosed) {
    syncModeratorSelects(state.currentThread?.meta.moderator_id ?? null);
  }
  if (isModeratorClosed) {
    const remaining =
      (state.speechStatus.speaking_speech_id ? 1 : 0) +
      Math.max(0, state.speechStatus.queue_len || 0);
    if (remaining > 0) {
      els.stopBannerText.textContent = `⏳ 閉会中（読み上げ完了待ち・残り ${remaining} 件）…`;
    } else {
      els.stopBannerText.textContent = `🏁 閉会: ${stopped.detail}`;
    }
    if (els.noticeBanner.textContent?.includes("今回のターンをパスしました")) {
      showNotice(null);
    }
  } else {
    const possibleNote = stopped.possible_sent ? "（送信済み可能性あり・非再送）" : "";
    const modRecoveryHint =
      stopped.sub_reason === "moderator_unavailable"
        ? " — 司会セレクトから新しい司会を選んで「▶ リレー再開」するか、「この会議を閉会する」で終了できます。"
        : "";
    els.stopBannerText.textContent = `■ 停止: ${stopped.detail}${possibleNote}${modRecoveryHint}`;
  }
  els.stopBannerCode.textContent = stopped.sub_reason
    ? `${stopped.reason} / ${stopped.sub_reason}`
    : stopped.reason;
  renderBulkLeaveControls();
}

function autoResizePostInput(): void {
  els.postBodyInput.style.height = "auto";
  const next = Math.min(168, Math.max(44, els.postBodyInput.scrollHeight));
  els.postBodyInput.style.height = `${next}px`;
}

function renderHumanTurnBar(): void {
  const rs = state.relayStatus;
  const active = Boolean(rs.running && rs.human_turn_active && rs.human_turn_id);
  els.postForm.classList.toggle("human-turn-active", active);
  els.humanTurnBar.classList.toggle("hidden", !active);

  if (!active) {
    state.humanSelectedTargetId = null;
    const cfg = resolveComposerUiConfig(state.demoMode);
    els.postBodyInput.placeholder = cfg.placeholder;
    els.btnSubmitPost.textContent = cfg.submitLabel;
    return;
  }

  const isMod = Boolean(rs.human_turn_is_moderator);
  const elapsed = rs.waiting_elapsed_secs ?? 0;
  els.humanTurnBadge.textContent = isMod
    ? `🟢 あなたの番です・司会（経過 ${elapsed}s）`
    : `🟢 あなたの番です（経過 ${elapsed}s）`;
  els.btnHumanClose.classList.toggle("hidden", !isMod);
  els.postBodyInput.disabled = false;
  els.btnSubmitPost.disabled = false;
  els.postBodyInput.placeholder = isMod
    ? "司会として発言を入力（Enterで改行 / Ctrl+Enterで送信）…"
    : "あなたの発言を入力（Enterで改行 / Ctrl+Enterで送信）…";
  els.btnSubmitPost.textContent = "発言を送信";

  const targets = rs.human_turn_targets ?? [];
  if (
    state.humanSelectedTargetId &&
    !targets.some((t) => t.participant_id === state.humanSelectedTargetId)
  ) {
    state.humanSelectedTargetId = null;
  }
  if (isMod && !state.humanSelectedTargetId && targets.length > 0) {
    state.humanSelectedTargetId = targets[0].participant_id;
  }

  els.humanTargetChips.innerHTML = "";
  if (!isMod) {
    const autoModChip = document.createElement("button");
    autoModChip.type = "button";
    autoModChip.className = `target-chip${state.humanSelectedTargetId === null ? " active" : ""}`;
    autoModChip.dataset.humanTarget = "";
    autoModChip.textContent = `司会へ（${rs.moderator_name || "自動"}）`;
    els.humanTargetChips.appendChild(autoModChip);
  }
  for (const t of targets) {
    const chip = document.createElement("button");
    chip.type = "button";
    chip.className = `target-chip${state.humanSelectedTargetId === t.participant_id ? " active" : ""}`;
    chip.dataset.humanTarget = t.participant_id;
    chip.textContent = t.display_name;
    els.humanTargetChips.appendChild(chip);
  }
}

function renderTopbarStatus(): void {
  const isSpeaking = Boolean(state.speechStatus.speaking_speech_id);
  const hasQueued = state.speechStatus.queue_len > 0;
  const relayRunning = state.relayStatus.running;
  const replayRunning = state.replay.active;
  const hasPosts = Boolean(state.currentThread && state.currentThread.posts.length > 0);
  const active =
    relayRunning ||
    state.demoRunning ||
    isSpeaking ||
    hasQueued ||
    replayRunning ||
    stageRecorder.isRecording();

  els.btnBackToLobby.classList.toggle("hidden", !state.currentThread);
  const showReturnRunning =
    !state.currentThread && relayRunning && Boolean(state.relayStatus.thread_id);
  els.btnReturnRunningThread.classList.toggle("hidden", !showReturnRunning);
  els.btnStop.disabled = !active;
  els.btnImmersiveStop.disabled = !active;
  els.btnStartRelay.disabled = !state.currentThread || relayRunning || state.demoRunning || replayRunning;
  els.btnStartRelay.textContent = hasPosts ? "▶ リレー再開" : "▶ リレー開始";
  els.btnDemoDialogue.disabled = !state.currentThread || relayRunning || state.demoRunning || replayRunning;
  els.btnReplayToggle.disabled = !state.currentThread || relayRunning || state.demoRunning;
  const recCount = state.threadRecordings.length;
  els.btnReplayToggle.textContent =
    recCount > 0 ? `🎞 振り返り再生 (${recCount})` : "🎞 振り返り再生";
  els.btnExportHtml.disabled = !state.currentThread;
  els.queuePill.textContent = `キュー ${state.speechStatus.queue_len} / ${state.speechStatus.max_queue_len}`;
  els.relayRoundPill.textContent = `各 ${state.relayStatus.current_round} / ${state.relayStatus.max_rounds} 回`;
  const activeModName =
    state.relayStatus.moderator_name ||
    (state.currentThread?.meta.moderator_id
      ? state.participants.find((p) => p.participant_id === state.currentThread?.meta.moderator_id)
          ?.display_name ??
        state.currentThread.meta.display_names[state.currentThread.meta.moderator_id] ??
        null
      : null);
  if (activeModName && (relayRunning || state.currentThread?.meta.moderator_id)) {
    els.relayModeratorPill.textContent = `🎙 司会: ${activeModName}`;
    els.relayModeratorPill.classList.remove("hidden");
  } else {
    els.relayModeratorPill.classList.add("hidden");
  }

  syncAutoImmersiveState();
  renderStageLocationPlate();
  renderHumanTurnBar();
  renderStopBanner();
  renderBulkLeaveControls();

  if (replayRunning) {
    els.stageStatePill.textContent = state.replay.playing
      ? "🎞 振り返り再生中（読取専用）"
      : "🎞 振り返り一時停止";
    els.stageStatePill.className = "pill tts-ready";
  } else if (relayRunning) {
    const who = state.relayStatus.active_speaker_name ?? "";
    const prefetchWho = state.relayStatus.prefetch_speaker_name ?? "";
    if (state.relayStatus.phase === "cooldown") {
      els.stageStatePill.textContent = `⏱ クールダウン (${who}・残り ${state.relayStatus.cooldown_remaining_secs ?? 0}s)`;
      els.stageStatePill.className = "pill tts-loading";
    } else if (state.relayStatus.phase === "waiting_moderator_reconnect") {
      els.stageStatePill.textContent = `⏳ 司会の復帰待ち (${who}・残り ${state.relayStatus.cooldown_remaining_secs ?? 0}s)`;
      els.stageStatePill.className = "pill tts-loading";
    } else if (state.relayStatus.phase === "waiting_human") {
      els.stageStatePill.textContent = `🟢 あなたの番です (${state.relayStatus.waiting_elapsed_secs ?? 0}s)`;
      els.stageStatePill.className = "pill speaking";
    } else if (state.relayStatus.phase === "closing_speech") {
      els.stageStatePill.textContent = `⏳ 閉会中（読み上げ完了待ち・${who}）`;
      els.stageStatePill.className = "pill speaking";
    } else if (state.relayStatus.phase === "closing_grace") {
      els.stageStatePill.textContent = "⏳ 閉会中（まもなく終了）";
      els.stageStatePill.className = "pill speaking";
    } else if (state.relayStatus.phase === "waiting_speech") {
      els.stageStatePill.textContent = prefetchWho
        ? `🔊 読み上げ中 (${who}・次: ${prefetchWho} 準備中)`
        : `🔊 読み上げ完了待ち (${who})`;
      els.stageStatePill.className = "pill speaking";
    } else if (state.relayStatus.phase === "waiting_reply") {
      els.stageStatePill.textContent = `⏳ 返信待ち中 (${who}・${state.relayStatus.waiting_elapsed_secs ?? 0}s)`;
      els.stageStatePill.className = "pill running";
    } else {
      els.stageStatePill.textContent = `▶ リレー進行中 (${who})`;
      els.stageStatePill.className = "pill running";
    }
  } else if (isSpeaking) {
    els.stageStatePill.textContent = `🔊 読み上げ中 (#${state.speechStatus.speaking_res_no ?? ""})`;
    els.stageStatePill.className = "pill speaking";
  } else if (state.demoRunning) {
    els.stageStatePill.textContent = "▶ デモ掛け合い中";
    els.stageStatePill.className = "pill running";
  } else if (!state.currentThread) {
    els.stageStatePill.textContent = "🏛 会場ロビー";
    els.stageStatePill.className = "pill idle";
  } else {
    els.stageStatePill.textContent = "待機中";
    els.stageStatePill.className = "pill idle";
  }
}

async function refreshThreads(): Promise<void> {
  state.threads = await invoke<ThreadSummary[]>("list_threads");
  renderThreadList();
  if (!state.currentThread) {
    renderThreadDetail();
  }
}

async function enterLobby(): Promise<void> {
  if (state.replay.active) {
    exitReplayMode();
  }
  if (state.immersiveMode) {
    setImmersiveMode(false);
  }
  showNotice(null);
  showSceneEditError(null);
  void invoke("set_selected_thread", { threadId: null }).catch(() => {});
  state.currentThread = null;
  state.threadRecordings = [];
  state.activeSpeechDisplay = null;
  const lobbyScene = loadSavedLobbyScene();
  // Issue #57: ロビー表示時は既定でログドロワーを閉じて舞台を広く見せる
  state.liveScene = {
    ...lobbyScene,
    log_layout: { ...lobbyScene.log_layout, open: false },
  };
  void applySceneVisual(state.liveScene);
  renderSpeechDisplay();
  renderThreadList();
  renderThreadDetail();
  renderParticipantsSidebar();
  renderStage();
  syncModeratorSelects();
  renderTopbarStatus();
}

async function selectThread(threadId: string): Promise<void> {
  if (reader) return reader.select(threadId);
  if (state.replay.active) {
    exitReplayMode();
  }
  showNotice(null);
  showSceneEditError(null);
  // Issue #56: 表示スレッドの切替は参加状態を変更せず、参照と選択中スレッド同期のみ行う
  void invoke("set_selected_thread", { threadId }).catch(() => {});
  const [detail, membership] = await Promise.all([
    invoke<ThreadDetail>("load_thread", { threadId }),
    invoke<ThreadMembershipUiState>("get_thread_membership", { threadId }).catch(() => null),
  ]);
  state.currentThread = detail;
  if (membership) {
    state.threadMembershipByThread[threadId] = membership;
  }
  state.logDrawer.autoFollow = true;
  els.btnJumpLatest.classList.add("hidden");
  state.activeSpeechDisplay = null;
  const threadScene = extractLatestThreadScene(state.currentThread);
  // Issue #57: スレッド選択時は会話ログドロワーを開いてログを確認できるようにする
  state.liveScene = {
    ...threadScene,
    log_layout: { ...threadScene.log_layout, open: true },
  };
  void applySceneVisual(state.liveScene);
  renderSpeechDisplay();
  renderThreadList();
  renderThreadDetail();
  renderParticipantsSidebar();
  renderStage();
  syncModeratorSelects(state.currentThread.meta.moderator_id ?? null);
  void refreshCurrentThreadRecordings();
  renderTopbarStatus();
}

async function refreshCurrentThreadRecordings(): Promise<void> {
  const tid = state.currentThread?.meta.thread_id;
  if (!tid) {
    state.threadRecordings = [];
    renderTopbarStatus();
    return;
  }
  try {
    const items = await invoke<typeof state.threadRecordings>("list_thread_recordings", {
      threadId: tid,
    });
    if (state.currentThread?.meta.thread_id === tid) {
      state.threadRecordings = items;
      renderTopbarStatus();
    }
  } catch {
    state.threadRecordings = [];
    renderTopbarStatus();
  }
}

function selectReplayRecordingItem(recordingId: string): void {
  const item = state.threadRecordings.find((r) => r.recording_id === recordingId) ?? null;
  state.activeReplayRecordingId = item?.recording_id ?? null;
  if (!item) {
    els.recordingReplayVideo.pause();
    els.recordingReplayVideo.removeAttribute("src");
    els.recordingReplayVideo.load();
    els.recordingReplayVideo.classList.add("hidden");
    els.recordingReplayEmpty.classList.remove("hidden");
    els.recordingReplayPicker.classList.add("hidden");
    els.btnOpenRecordingExternal.classList.add("hidden");
    els.btnRevealRecordingModal.classList.add("hidden");
    return;
  }
  els.recordingReplayEmpty.classList.add("hidden");
  els.recordingReplayVideo.classList.remove("hidden");
  els.btnOpenRecordingExternal.classList.remove("hidden");
  els.btnRevealRecordingModal.classList.remove("hidden");
  const mb = (item.bytes_written / (1024 * 1024)).toFixed(1);
  const durStr =
    item.duration_ms > 0 ? formatRecElapsed(Math.max(1, Math.round(item.duration_ms / 1000))) : "--:--";
  els.recordingReplayMeta.textContent = `${durStr} ・ ${mb} MB ・ ${formatShortTime(item.created_at)}`;
  els.recordingReplayPicker.classList.remove("hidden");
  els.recordingReplayVideo.src = item.stream_url;
  els.recordingReplayVideo.load();
  void els.recordingReplayVideo.play().catch(() => {
    // autoplay制限時はコントロールから再生可能
  });
}

async function openRecordingReplayModal(): Promise<void> {
  if (!state.currentThread) return;
  await refreshCurrentThreadRecordings();
  state.recordingReplayModalOpen = true;
  els.recordingReplayModal.classList.remove("hidden");
  els.recordingReplayTitle.textContent = `🎞 振り返り再生：${state.currentThread.meta.topic}`;
  els.recordingReplaySelect.innerHTML = "";
  for (const item of state.threadRecordings) {
    const opt = document.createElement("option");
    opt.value = item.recording_id;
    const dur =
      item.duration_ms > 0 ? formatRecElapsed(Math.max(1, Math.round(item.duration_ms / 1000))) : "--:--";
    opt.textContent = `${item.file_name} (${dur})`;
    els.recordingReplaySelect.appendChild(opt);
  }
  if (state.threadRecordings.length > 0) {
    els.recordingReplaySub.textContent =
      "本物の声・映像のまま録画ファイルを再生しています。大きく見たい場合は右下の全画面ボタンか「外部アプリで再生」をお使いください。";
    selectReplayRecordingItem(state.threadRecordings[0].recording_id);
  } else {
    els.recordingReplaySub.textContent = "このスレッドに紐づく録画ファイルは見つかりませんでした。";
    selectReplayRecordingItem("");
  }
}

function closeRecordingReplayModal(): void {
  state.recordingReplayModalOpen = false;
  state.activeReplayRecordingId = null;
  els.recordingReplayVideo.pause();
  els.recordingReplayVideo.removeAttribute("src");
  els.recordingReplayVideo.load();
  els.recordingReplayModal.classList.add("hidden");
}

function setStageTheme(theme: string): void {
  els.stagePane.classList.remove("theme-stage_dark", "theme-warm_talk", "theme-serious_focus");
  if (theme === "warm_talk" || theme === "serious_focus") {
    els.stagePane.classList.add(`theme-${theme}`);
  } else {
    els.stagePane.classList.add("theme-stage_dark");
  }
}

function stopReplayLoopsOnly(): void {
  state.replay.audioRunId += 1;
  if (state.replay.rafId !== null) {
    window.cancelAnimationFrame(state.replay.rafId);
    state.replay.rafId = null;
  }
  if (state.replay.audioProgressRafId !== null) {
    window.cancelAnimationFrame(state.replay.audioProgressRafId);
    state.replay.audioProgressRafId = null;
  }
  state.replay.lastTickTs = null;
  speechPlayer.stopReplayAudio();
}

function updateReplayBoardHighlight(activePostId: string | null, scrollIntoView: boolean): void {
  const items = els.resList.querySelectorAll<HTMLElement>(".res-item");
  for (const item of items) {
    item.classList.toggle("replay-clickable", state.replay.active);
    const isMatch = Boolean(state.replay.active && activePostId && item.dataset.postId === activePostId);
    item.classList.toggle("replay-active", isMatch);
    const head = item.querySelector(".res-head");
    if (head) {
      const existing = head.querySelector(".replay-badge");
      if (isMatch && !existing) {
        const b = document.createElement("span");
        b.className = "replay-badge";
        b.textContent = "🎞 再生中";
        head.appendChild(b);
      } else if (!isMatch && existing) {
        existing.remove();
      }
    }
    if (isMatch && scrollIntoView) {
      item.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }
  }
}

function updateReplayReadout(): void {
  const tl = state.replay.timeline;
  const total = tl?.total_duration_ms ?? 0;
  const clamped = Math.min(total, Math.max(0, Math.round(state.replay.currentMs)));
  els.replaySeek.max = String(total);
  els.replaySeek.value = String(clamped);
  els.replayTime.textContent = `${formatReplayTime(clamped)} / ${formatReplayTime(total)}`;
  els.btnReplayPlayPause.textContent = state.replay.playing ? "⏸ 一時停止" : "▶ 再生";
}

function applyReplayCueVisual(cue: TimelineCue | null, scrollIntoView: boolean, driveLipSyncFromTrack: boolean): void {
  updateReplayReadout();
  const tl = state.replay.timeline;
  const sceneAtMs = tl
    ? resolveSceneAtMs(
        tl.initial_scene ?? DEFAULT_SCENE_STATE,
        tl.scene_events,
        state.replay.currentMs,
      )
    : { ...DEFAULT_SCENE_STATE };
  const sceneModeChanged = sceneAtMs.speech_display_mode !== state.activeScene.speech_display_mode;
  if (!scenesEqual(sceneAtMs, state.activeScene)) {
    void applySceneVisual(sceneAtMs);
  }

  if (!cue) {
    state.replay.activeCueIndex = null;
    updateReplayBoardHighlight(null, false);
    updateStageStatusOnly();
    if (state.activeSpeechDisplay) {
      state.activeSpeechDisplay = { ...state.activeSpeechDisplay, speaking: false };
      renderSpeechDisplay();
    }
    if (driveLipSyncFromTrack) {
      for (const k of Object.keys(state.lipSyncLevels)) {
        state.lipSyncLevels[k] = 0;
      }
      updateMouthSvgs();
    }
    return;
  }

  const changed = state.replay.activeCueIndex !== cue.cue_index;
  state.replay.activeCueIndex = cue.cue_index;
  state.participantEmotions[cue.speaker] = cue.emotion_tags[0] || "neutral";
  setStageTheme(cue.background_theme);

  if (
    changed ||
    sceneModeChanged ||
    !state.activeSpeechDisplay ||
    state.activeSpeechDisplay.postId !== cue.post_id
  ) {
    const text = cue.subtitle_text || cue.body;
    const resolved = resolveEffectiveSpeechMode(sceneAtMs.speech_display_mode, text);
    state.activeSpeechDisplay = {
      postId: cue.post_id,
      speakerId: cue.speaker,
      speakerName: `#${cue.res_no} ${cue.speaker_name}${cue.is_demo ? " [DEMO]" : ""}`,
      accentColor: cue.accent_color || "#fb923c",
      text,
      mode: resolved.mode,
      overflowed: resolved.overflowedToSubtitle,
      speaking: state.replay.playing,
    };
    renderSpeechDisplay();
  }

  if (changed) {
    updateReplayBoardHighlight(cue.post_id, scrollIntoView);
    updateStageStatusOnly();
  }

  if (driveLipSyncFromTrack) {
    for (const k of Object.keys(state.lipSyncLevels)) {
      state.lipSyncLevels[k] = 0;
    }
    state.lipSyncLevels[cue.speaker] = sampleLipSyncLevel(cue, state.replay.currentMs);
    updateMouthSvgs();
  }
}

function startSilentReplayLoop(): void {
  stopReplayLoopsOnly();
  const tl = state.replay.timeline;
  if (!tl || tl.cues.length === 0) return;

  const tick = (ts: number) => {
    if (!state.replay.active || !state.replay.playing || state.replay.audioEnabled) {
      return;
    }
    if (state.replay.lastTickTs !== null) {
      state.replay.currentMs += ts - state.replay.lastTickTs;
    }
    state.replay.lastTickTs = ts;

    if (state.replay.currentMs >= tl.total_duration_ms) {
      state.replay.currentMs = tl.total_duration_ms;
      state.replay.playing = false;
      applyReplayCueVisual(null, false, true);
      state.activeSpeechDisplay = {
        postId: null,
        speakerId: null,
        speakerName: "振り返り再生完了",
        accentColor: "#38bdf8",
        text: `全 ${tl.cues.length} レスの振り返り再生が完了しました。`,
        mode: "subtitle",
        overflowed: false,
        speaking: false,
      };
      renderSpeechDisplay();
      updateReplayReadout();
      renderTopbarStatus();
      if (stageRecorder.currentMode() === "replay") {
        void stopAndSaveStageRecording(false);
      }
      return;
    }

    const idx = findActiveCueIndex(tl.cues, state.replay.currentMs);
    const cue = idx !== null ? tl.cues[idx] : null;
    applyReplayCueVisual(cue, true, true);
    state.replay.rafId = window.requestAnimationFrame(tick);
  };

  state.replay.lastTickTs = null;
  state.replay.rafId = window.requestAnimationFrame(tick);
}

async function runAudioReplayFromCue(startIndex: number): Promise<void> {
  stopReplayLoopsOnly();
  const tl = state.replay.timeline;
  if (!tl || tl.cues.length === 0) return;
  const runId = state.replay.audioRunId;

  for (let i = Math.max(0, startIndex); i < tl.cues.length; i += 1) {
    if (runId !== state.replay.audioRunId || !state.replay.active || !state.replay.playing) {
      return;
    }
    const cue = tl.cues[i];
    state.replay.currentMs = cue.start_ms;
    applyReplayCueVisual(cue, true, true);

    let audioLive = false;
    const cueWallStart = performance.now();
    const tickProgress = () => {
      if (runId !== state.replay.audioRunId || !state.replay.active || !state.replay.playing) {
        return;
      }
      const elapsed = performance.now() - cueWallStart;
      state.replay.currentMs = Math.min(cue.start_ms + cue.duration_ms, cue.start_ms + elapsed);
      updateReplayReadout();
      if (!audioLive) {
        for (const k of Object.keys(state.lipSyncLevels)) {
          state.lipSyncLevels[k] = 0;
        }
        state.lipSyncLevels[cue.speaker] = sampleLipSyncLevel(cue, state.replay.currentMs);
        updateMouthSvgs();
      }
      state.replay.audioProgressRafId = window.requestAnimationFrame(tickProgress);
    };
    state.replay.audioProgressRafId = window.requestAnimationFrame(tickProgress);

    const outcome = await speechPlayer.playReplayCue(
      cue.post_id,
      cue.speaker,
      cue.subtitle_text,
      cue.voice_id,
      {
        onAudioStart() {
          audioLive = true;
        },
        onAudioError(detail) {
          showNotice(`振り返り音声を省略して字幕再生を継続します: ${detail}`);
        },
      },
    );

    if (state.replay.audioProgressRafId !== null) {
      window.cancelAnimationFrame(state.replay.audioProgressRafId);
      state.replay.audioProgressRafId = null;
    }

    if (runId !== state.replay.audioRunId || !state.replay.active || !state.replay.playing) {
      return;
    }

    if (outcome === "error") {
      // 音声失敗時も字幕表示を止めず、残り表示時間だけ待って次へ進む
      const elapsed = performance.now() - cueWallStart;
      const remain = Math.max(400, Math.min(2500, cue.duration_ms - elapsed));
      await new Promise<void>((resolve) => window.setTimeout(resolve, remain));
      if (runId !== state.replay.audioRunId || !state.replay.active || !state.replay.playing) {
        return;
      }
    }

    state.replay.currentMs = cue.start_ms + cue.duration_ms;
    updateReplayReadout();

    if (i + 1 < tl.cues.length) {
      await new Promise<void>((resolve) => window.setTimeout(resolve, 350));
    }
  }

  if (runId === state.replay.audioRunId && state.replay.active) {
    state.replay.currentMs = tl.total_duration_ms;
    state.replay.playing = false;
    applyReplayCueVisual(null, false, true);
    state.activeSpeechDisplay = {
      postId: null,
      speakerId: null,
      speakerName: "振り返り再生完了",
      accentColor: "#38bdf8",
      text: `全 ${tl.cues.length} レスの振り返り再生が完了しました。`,
      mode: "subtitle",
      overflowed: false,
      speaking: false,
    };
    renderSpeechDisplay();
    updateReplayReadout();
    renderTopbarStatus();
    if (stageRecorder.currentMode() === "replay") {
      void stopAndSaveStageRecording(false);
    }
  }
}

function seekReplayToMs(targetMs: number, forcePlay: boolean): void {
  const tl = state.replay.timeline;
  if (!state.replay.active || !tl || tl.cues.length === 0) return;

  const targetIdx = findSeekTargetCueIndex(tl.cues, targetMs);
  if (targetIdx < 0) return;
  const targetCue = tl.cues[targetIdx];

  // 音声付き振り返り中のシークは現行音声を即キャンセルし、対象レスの先頭から再生し直す
  if (state.replay.audioEnabled) {
    stopReplayLoopsOnly();
    state.replay.currentMs = targetCue.start_ms;
    applyReplayCueVisual(targetCue, true, true);
    if (forcePlay || state.replay.playing) {
      state.replay.playing = true;
      renderTopbarStatus();
      updateReplayReadout();
      void runAudioReplayFromCue(targetIdx);
    } else {
      updateReplayReadout();
    }
    return;
  }

  state.replay.currentMs = Math.max(0, Math.min(tl.total_duration_ms, targetMs));
  const activeIdx = findActiveCueIndex(tl.cues, state.replay.currentMs);
  applyReplayCueVisual(activeIdx !== null ? tl.cues[activeIdx] : targetCue, true, true);
  if (forcePlay && !state.replay.playing) {
    state.replay.playing = true;
    renderTopbarStatus();
    updateReplayReadout();
    startSilentReplayLoop();
  }
}

async function enterReplayMode(opts?: { recordVideo?: boolean }): Promise<void> {
  if (!state.currentThread) return;
  if (state.relayStatus.running || state.demoRunning) {
    showNotice("リレーまたはデモが進行中のため、停止してから振り返り再生を開始してください。");
    return;
  }
  showNotice(null);
  try {
    const timeline = await invoke<ReplayTimeline>("get_replay_timeline", {
      threadId: state.currentThread.meta.thread_id,
    });
    if (timeline.cues.length === 0) {
      showNotice("このスレッドにはまだ再生できるレスがありません。");
      return;
    }

    stopReplayLoopsOnly();
    const preloadBgEntries: Array<{ kind: BackgroundKind; id: string }> = [];
    if (
      timeline.initial_scene?.background_kind === "user" ||
      timeline.initial_scene?.background_kind === "user_video"
    ) {
      preloadBgEntries.push({
        kind: timeline.initial_scene.background_kind,
        id: timeline.initial_scene.background_id,
      });
    }
    for (const ev of timeline.scene_events ?? []) {
      if (ev.state.background_kind === "user" || ev.state.background_kind === "user_video") {
        preloadBgEntries.push({
          kind: ev.state.background_kind,
          id: ev.state.background_id,
        });
      }
    }
    if (preloadBgEntries.length > 0 && state.stageClient) {
      await state.stageClient.preloadUserBackgrounds(preloadBgEntries);
    }

    if (opts?.recordVideo) {
      els.replayAudioToggle.checked = true;
    }

    state.replay.active = true;
    state.replay.playing = true;
    state.replay.audioEnabled = els.replayAudioToggle.checked;
    state.replay.timeline = timeline;
    state.replay.currentMs = 0;
    state.replay.activeCueIndex = null;
    state.activeSpeechDisplay = null;

    els.replayBar.classList.remove("hidden");
    const initScene = resolveSceneAtMs(
      timeline.initial_scene ?? DEFAULT_SCENE_STATE,
      timeline.scene_events,
      0,
    );
    await applySceneVisual(initScene);
    renderStage();
    renderThreadDetail();
    renderTopbarStatus();
    updateReplayReadout();

    if (opts?.recordVideo) {
      try {
        await stageRecorder.start(state.currentThread.meta.thread_id, "replay");
        updateRecPill(true, 0);
        renderTopbarStatus();
      } catch (recErr) {
        showNotice(`録画の開始に失敗しました（振り返り再生のみ続行します）: ${String(recErr)}`);
      }
    }

    if (state.replay.audioEnabled) {
      void runAudioReplayFromCue(0);
    } else {
      startSilentReplayLoop();
    }
  } catch (err) {
    showNotice(`振り返りタイムラインの読み込みに失敗しました: ${String(err)}`);
  }
}

function exitReplayMode(): void {
  if (!state.replay.active) return;
  if (stageRecorder.currentMode() === "replay") {
    void stopAndSaveStageRecording(false);
  }
  stopReplayLoopsOnly();
  state.replay.active = false;
  state.replay.playing = false;
  state.replay.timeline = null;
  state.replay.currentMs = 0;
  state.replay.activeCueIndex = null;
  state.activeSpeechDisplay = null;

  els.replayBar.classList.add("hidden");
  showSceneEditError(null);
  setStageTheme("stage_dark");
  void applySceneVisual(state.liveScene);
  renderSpeechDisplay();
  updateReplayBoardHighlight(null, false);
  for (const k of Object.keys(state.lipSyncLevels)) {
    state.lipSyncLevels[k] = 0;
  }
  resetAllEmotionsToNeutral();
  state.renderedStageKey = "";
  renderStage();
  renderThreadDetail();
  renderTopbarStatus();
}

function formatPrivacySafeExportPath(fullPath: string): string {
  const parts = fullPath.split(/[\\/]+/).filter((s) => s.length > 0);
  if (parts.length >= 2) {
    return `${parts[parts.length - 2]} / ${parts[parts.length - 1]}`;
  }
  return parts[0] ?? fullPath;
}

function dismissExportToast(): void {
  if (state.exportToastTimer !== null) {
    window.clearTimeout(state.exportToastTimer);
    state.exportToastTimer = null;
  }
  if (els.exportToastHost) {
    els.exportToastHost.innerHTML = "";
  }
}

function formatRecElapsed(secs: number): string {
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function updateRecPill(active: boolean, elapsedSecs = 0): void {
  const label = `🔴 REC ${formatRecElapsed(elapsedSecs)}`;
  els.recStatusPill.classList.toggle("hidden", !active);
  els.immersiveRecPill.classList.toggle("hidden", !active);
  if (active) {
    els.recStatusPill.textContent = label;
    els.immersiveRecPill.textContent = label;
  }
  const btnText = active ? "⏹ 録画停止" : "🎥 録画";
  els.btnLiveRecordToggle.textContent = btnText;
  els.btnLiveRecordToggle.classList.toggle("is-recording", active);
  els.btnLiveRecordToggle.setAttribute("aria-pressed", String(active));
  els.btnImmersiveRecord.textContent = btnText;
  els.btnImmersiveRecord.classList.toggle("is-recording", active);
  els.btnImmersiveRecord.setAttribute("aria-pressed", String(active));
  els.btnImmersiveRecord.title = active
    ? "没入状態のまま録画を停止・保存します（録画確定後に通常画面へ戻ります）"
    : "没入状態のままウィンドウ全体を MP4/WebM で録画開始します";
}

const stageRecorder = new StageRecorder({
  getSnapshot: () => ({
    topic: state.currentThread?.meta.topic ?? "",
    stagePaneEl: els.stagePane,
    stageBgImgEl: els.stageBgImg,
    stageBgVideoEl: els.stageBgVideo,
    stageBgOverlayEl: els.stageBgOverlay,
    stageGridEl: els.stageGrid,
    stageSubtitleEl: els.stageSubtitle,
    activeSpeech: state.activeSpeechDisplay
      ? {
          speakerName: state.activeSpeechDisplay.speakerName,
          accentColor: state.activeSpeechDisplay.accentColor,
          text: state.activeSpeechDisplay.text,
          mode: state.activeSpeechDisplay.mode,
        }
      : null,
  }),
  getQualityPreset: () => state.recordingQuality,
  acquireAudioStream: () => speechPlayer.acquireRecordingAudioStream(),
  releaseAudioStream: () => speechPlayer.releaseRecordingAudioStream(),
  onTick: (secs) => {
    updateRecPill(true, secs);
  },
  onExternalStop: () => {
    void stopAndSaveStageRecording(false);
  },
  onError: (detail) => {
    showNotice(`録画エラー: ${detail}`);
  },
});

async function toggleManualWindowRecording(): Promise<void> {
  if (stageRecorder.isRecording()) {
    await stopAndSaveStageRecording(false);
    return;
  }
  try {
    await stageRecorder.start(state.currentThread?.meta.thread_id ?? null, "window");
    updateRecPill(true, 0);
    renderTopbarStatus();
  } catch (err) {
    updateRecPill(false);
    renderTopbarStatus();
    syncAutoImmersiveState();
    if (err instanceof RecordingCancelledError) {
      showNotice("録画をキャンセルしました");
    } else {
      showNotice(`録画を開始できませんでした: ${String(err)}`);
    }
  }
}

function showRecordingSavedToast(res: StageRecordingResult): void {
  if (!els.exportToastHost || !res.saved || !res.file_path) return;
  dismissExportToast();

  const mb = (res.bytes_written / (1024 * 1024)).toFixed(2);
  const secs = Math.max(1, Math.round(res.durationMs / 1000));
  const safePath = formatPrivacySafeExportPath(res.file_path);

  const card = document.createElement("div");
  card.className = "export-toast";
  card.setAttribute("role", "status");
  card.innerHTML = `
    <div class="export-toast-head">
      <div class="export-toast-title">🎬 ステージ録画を保存しました（.${escapeHtml(res.extension)}）</div>
      <button type="button" class="btn-mini export-toast-close" data-rec-close="1" title="通知を閉じる">×</button>
    </div>
    <div class="export-toast-path">📁 ${escapeHtml(safePath)}</div>
    <div class="export-toast-meta">長さ 約 ${secs} 秒 ・ ${escapeHtml(mb)} MB</div>
    <div class="export-toast-actions">
      <button type="button" class="btn-mini btn-export-reveal" data-rec-reveal="1">📁 フォルダを開く</button>
      <button type="button" class="btn-mini btn-export-copy" data-rec-copy="1">📋 パスをコピー</button>
    </div>
  `;

  card.addEventListener("click", async (ev) => {
    const target = ev.target as HTMLElement;
    if (target.closest("[data-rec-close]")) {
      dismissExportToast();
      return;
    }
    if (target.closest("[data-rec-reveal]")) {
      try {
        await invoke("reveal_stage_recording_in_folder", { filePath: res.file_path });
      } catch (err) {
        showNotice(`フォルダを開けませんでした: ${String(err)}`);
      }
      return;
    }
    if (target.closest("[data-rec-copy]")) {
      try {
        await navigator.clipboard.writeText(res.file_path ?? "");
        showNotice("録画ファイルのパスをクリップボードへコピーしました");
      } catch {
        showNotice(`パス: ${res.file_path ?? ""}`);
      }
    }
  });

  els.exportToastHost.appendChild(card);
  state.exportToastTimer = window.setTimeout(() => {
    dismissExportToast();
  }, 15000);
}

async function stopAndSaveStageRecording(discard = false): Promise<void> {
  try {
    const res = await stageRecorder.stopAndSave(discard);
    updateRecPill(false);
    renderTopbarStatus();
    if (res && res.saved) {
      showRecordingSavedToast(res);
      void refreshCurrentThreadRecordings();
    }
  } catch (err) {
    updateRecPill(false);
    renderTopbarStatus();
    showNotice(`録画の保存に失敗しました: ${String(err)}`);
  } finally {
    // 映像トラック停止・録画確定後（または失敗時）に、保留していた自動没入解除を反映する（Issue #53）
    syncAutoImmersiveState();
  }
}

function showExportToast(res: ExportHtmlSummary): void {
  if (!els.exportToastHost) return;
  dismissExportToast();

  const kb = (res.bytes / 1024).toFixed(1);
  const safePath = formatPrivacySafeExportPath(res.file_path);
  const countNote = res.truncated
    ? `全 ${res.total_post_count} レス中 ${res.exported_post_count} レス（上限適用）`
    : `全 ${res.exported_post_count} レス`;

  const card = document.createElement("div");
  card.className = "export-toast";
  card.setAttribute("role", "status");
  card.innerHTML = `
    <div class="export-toast-head">
      <div class="export-toast-title">✅ 静的HTMLを書き出しました</div>
      <button type="button" class="btn-mini export-toast-close" data-export-close="1" title="通知を閉じる">×</button>
    </div>
    <div class="export-toast-path" title="画面共有配慮のためフォルダ名とファイル名のみ表示しています（フルパスはコピーボタンから取得）">📁 ${escapeHtml(safePath)}</div>
    <div class="export-toast-meta">${escapeHtml(countNote)} ・ ${escapeHtml(kb)} KB</div>
    <div class="export-toast-actions">
      <button type="button" class="btn-mini btn-export-open" data-export-open="1">🌐 ブラウザで開く</button>
      <button type="button" class="btn-mini btn-export-reveal" data-export-reveal="1">📁 フォルダを開く</button>
      <button type="button" class="btn-mini btn-export-copy" data-export-copy="1">📋 パスをコピー</button>
    </div>
  `;

  let hovered = false;

  const pauseAutoDismiss = (): void => {
    if (state.exportToastTimer !== null) {
      window.clearTimeout(state.exportToastTimer);
      state.exportToastTimer = null;
    }
  };

  const scheduleAutoDismiss = (): void => {
    pauseAutoDismiss();
    if (hovered || !document.hasFocus()) return;
    state.exportToastTimer = window.setTimeout(() => {
      cleanupFocusListeners();
      dismissExportToast();
    }, 14_000);
  };

  const onWindowBlur = (): void => pauseAutoDismiss();
  const onWindowFocus = (): void => {
    if (card.isConnected) scheduleAutoDismiss();
  };
  const cleanupFocusListeners = (): void => {
    window.removeEventListener("blur", onWindowBlur);
    window.removeEventListener("focus", onWindowFocus);
  };
  window.addEventListener("blur", onWindowBlur);
  window.addEventListener("focus", onWindowFocus);

  card.addEventListener("mouseenter", () => {
    hovered = true;
    pauseAutoDismiss();
  });
  card.addEventListener("mouseleave", () => {
    hovered = false;
    scheduleAutoDismiss();
  });

  card.addEventListener("click", async (ev) => {
    const target = ev.target as HTMLElement;
    if (target.dataset.exportClose) {
      cleanupFocusListeners();
      dismissExportToast();
      return;
    }
    if (target.dataset.exportOpen) {
      try {
        await invoke("open_exported_html", { filePath: res.file_path });
      } catch (err) {
        showNotice(`ブラウザ表示エラー: ${String(err)}`);
      }
      return;
    }
    if (target.dataset.exportReveal) {
      try {
        await invoke("reveal_exported_html_in_folder", { filePath: res.file_path });
      } catch (err) {
        showNotice(`フォルダ表示エラー: ${String(err)}`);
      }
      return;
    }
    if (target.dataset.exportCopy) {
      try {
        await navigator.clipboard.writeText(res.file_path);
        target.textContent = "✓ コピー済み";
        window.setTimeout(() => {
          if (target.isConnected) target.textContent = "📋 パスをコピー";
        }, 1800);
      } catch (err) {
        showNotice(`パスコピーエラー: ${String(err)}`);
      }
    }
  });

  els.exportToastHost.appendChild(card);
  scheduleAutoDismiss();
}

async function exportCurrentThreadHtml(): Promise<void> {
  if (!state.currentThread) return;
  showNotice(null);
  if (state.exportBtnResetTimer !== null) {
    window.clearTimeout(state.exportBtnResetTimer);
    state.exportBtnResetTimer = null;
  }
  els.btnExportHtml.disabled = true;
  els.btnExportHtml.textContent = "⏳ 書き出し中…";
  try {
    const res = await invoke<ExportHtmlSummary>("export_thread_html", {
      threadId: state.currentThread.meta.thread_id,
    });
    const kb = (res.bytes / 1024).toFixed(1);
    const safePath = formatPrivacySafeExportPath(res.file_path);
    const truncNote = res.truncated
      ? `（※上限のため全 ${res.total_post_count} レス中 ${res.exported_post_count} レスを表示）`
      : `（全 ${res.exported_post_count} レス）`;

    showExportToast(res);
    showNotice(
      `📄 静的HTML（無音・自己完結版）を書き出しました ${truncNote} [${kb} KB]: ${safePath}`,
    );
    els.btnExportHtml.textContent = "✓ 完了";
    state.exportBtnResetTimer = window.setTimeout(() => {
      els.btnExportHtml.textContent = "📄 HTML";
      state.exportBtnResetTimer = null;
    }, 2600);
  } catch (err) {
    els.btnExportHtml.textContent = "📄 HTML";
    showNotice(`静的HTML書き出しエラー: ${String(err)}`);
  } finally {
    els.btnExportHtml.disabled = !state.currentThread;
  }
}

function showDiaryNotice(msg: string | null): void {
  if (!msg) {
    els.diaryNotice.textContent = "";
    els.diaryNotice.classList.add("hidden");
  } else {
    els.diaryNotice.textContent = msg;
    els.diaryNotice.classList.remove("hidden");
  }
}

function setDiaryPendingRetract(item: DiaryPostItem | null): void {
  state.diary.pendingRetract = item;
  els.diaryRetractError.textContent = "";
  els.diaryRetractError.classList.add("hidden");
  if (!item) {
    els.diaryRetractConfirm.classList.add("hidden");
    els.diaryRetractReason.value = "";
    return;
  }
  els.diaryRetractTargetMeta.textContent = `スレッド「${item.thread_title}」 / #${item.res_no} (${item.speaker_name})`;
  els.diaryRetractExcerpt.textContent = item.body;
  els.diaryRetractReason.value = "";
  els.diaryRetractConfirm.classList.remove("hidden");
  els.diaryRetractReason.focus();
}

function syncDiaryModeUi(): void {
  const isMine = state.diary.mode === "mine";
  const isThreads = state.diary.mode === "threads";
  const tabBtns = els.diaryModeGroup.querySelectorAll<HTMLButtonElement>("[data-diary-mode]");
  for (const btn of tabBtns) {
    const active = btn.dataset.diaryMode === state.diary.mode;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-selected", String(active));
  }
  els.diaryActorWrap.classList.toggle("hidden", !isMine);
  els.diaryParticipantSelect.classList.toggle("hidden", isMine || isThreads);
  els.diaryEmotionSelect.classList.toggle("hidden", isThreads);
  els.diaryRetractedWrap?.classList.toggle("hidden", isThreads);
  els.diarySearchInput.placeholder = isThreads
    ? "スレッド名・お題で絞り込み…"
    : "キーワードで検索（本文・スレッド名・発言者）…";

  const presetBtns = els.diaryDatePresetGroup.querySelectorAll<HTMLButtonElement>("[data-diary-date]");
  for (const btn of presetBtns) {
    btn.classList.toggle("active", btn.dataset.diaryDate === state.diary.datePreset);
  }
  els.diaryDateFrom.value = state.diary.dateFrom;
  els.diaryDateTo.value = state.diary.dateTo;
  els.diaryIncludeRetracted.checked = state.diary.includeRetracted;
}

function populateDiaryParticipantSelectors(summaries: DiaryParticipantSummary[]): void {
  const localMap = new Map<string, string>();
  // 通常モードでも自分の司会コメント（p_human: あなた）を常時閲覧・撤回できるよう先頭に含める
  localMap.set(HUMAN_HOST_PARTICIPANT_ID, HUMAN_HOST_DISPLAY_NAME);
  for (const p of state.participants) {
    if (p.client_kind === "local_demo" || p.client_kind === "human") {
      localMap.set(p.participant_id, p.display_name);
    }
  }
  for (const s of summaries) {
    if (s.can_retract_from_ui) {
      localMap.set(s.participant_id, s.display_name);
    }
  }
  const localIds = [...localMap.keys()];
  if (localIds.length > 0 && !localMap.has(state.diary.actorId)) {
    state.diary.actorId = localIds[0];
  }
  els.diaryActorSelect.innerHTML = "";
  for (const [pid, name] of localMap.entries()) {
    const summary = summaries.find((s) => s.participant_id === pid);
    const cnt = summary ? ` (${summary.active_post_count}件)` : "";
    const opt = document.createElement("option");
    opt.value = pid;
    opt.textContent = `${name}${cnt}`;
    if (pid === state.diary.actorId) opt.selected = true;
    els.diaryActorSelect.appendChild(opt);
  }

  const prevFilter = state.diary.participantFilter;
  const grouped = groupDiaryParticipantsByName(summaries);
  els.diaryParticipantSelect.innerHTML = "";
  const allOpt = document.createElement("option");
  allOpt.value = "all";
  allOpt.textContent = "参加者: すべて";
  els.diaryParticipantSelect.appendChild(allOpt);
  for (const g of grouped) {
    const opt = document.createElement("option");
    opt.value = g.display_name;
    opt.textContent = `${g.display_name} (${g.total_count}件)`;
    if (g.display_name === prevFilter) opt.selected = true;
    els.diaryParticipantSelect.appendChild(opt);
  }
  if (
    prevFilter !== "all" &&
    !grouped.some((g) => g.display_name === prevFilter)
  ) {
    state.diary.participantFilter = "all";
    els.diaryParticipantSelect.value = "all";
  }
}

function renderDiaryList(res: DiarySearchResponse): void {
  els.diarySummaryText.textContent = formatDiarySummaryText(
    res,
    state.diary.includeRetracted,
  );
  els.diaryList.innerHTML = "";
  if (res.items.length === 0) {
    const empty = document.createElement("div");
    empty.className = "diary-empty";
    empty.textContent =
      state.diary.mode === "mine"
        ? "条件に一致する自分の投稿がありません（期間・キーワード・操作主体を確認してください）"
        : "条件に一致する投稿がありません";
    els.diaryList.appendChild(empty);
    return;
  }

  for (const item of res.items) {
    const card = document.createElement("article");
    card.className = `diary-item${item.retracted ? " is-retracted" : ""}`;
    card.dataset.threadId = item.thread_id;
    card.dataset.postId = item.post_id;
    card.dataset.resNo = String(item.res_no);

    const canRetract = canRetractDiaryItem(
      item,
      state.diary.mode,
      state.diary.actorId,
    );
    const sourceLabel = formatDiarySourceLabel(item.source_kind, item.is_demo);
    const tagsHtml = item.emotion_tags
      .map((t) => `<span class="emotion-badge">[${escapeHtml(t)}]</span>`)
      .join("");
    const retractMetaHtml = item.retracted
      ? `<div class="diary-item-retract-meta">撤回時刻: ${escapeHtml(
          formatDiaryDateTime(item.retracted_at || ""),
        )}${
          item.retracted_reason
            ? ` / 理由: ${escapeHtml(item.retracted_reason)}`
            : ""
        }</div>`
      : "";
    const retractBtnHtml = canRetract
      ? `<button type="button" class="btn-mini" data-diary-retract-thread="${escapeHtml(item.thread_id)}" data-diary-retract-post="${escapeHtml(item.post_id)}" title="追記専用イベント(post_retracted)で自分の投稿を論理撤回します">🗑 撤回…</button>`
      : !item.retracted && !item.can_retract_from_ui
        ? `<span class="diary-owner-hint" title="外部AI・マスコット本人の投稿は本人のMCP(board_retract_post)からのみ撤回できます">🔒 本人MCP限定</span>`
        : "";

    card.innerHTML = `
      <div class="diary-item-head">
        <span class="diary-item-speaker">${escapeHtml(item.speaker_name)}</span>
        <span class="diary-item-thread">${escapeHtml(item.thread_title)} #${item.res_no}</span>
        <span class="diary-item-source">${escapeHtml(sourceLabel)}</span>
        <span class="diary-item-time">${escapeHtml(formatDiaryDateTime(item.created_at))}</span>
      </div>
      <div class="diary-item-body">${escapeHtml(item.body)}</div>
      ${retractMetaHtml}
      <div class="diary-item-foot">
        <div class="diary-item-tags">${tagsHtml}</div>
        <div class="diary-item-actions">
          ${retractBtnHtml}
          <button type="button" class="btn-mini" data-diary-jump-thread="${escapeHtml(item.thread_id)}" data-diary-jump-res="${item.res_no}">スレッドを開く</button>
        </div>
      </div>
    `;
    els.diaryList.appendChild(card);
  }
}

function renderDiaryThreadHistory(): void {
  const activeRelayTid = state.relayStatus.running ? state.relayStatus.thread_id ?? null : null;
  const q = state.diary.keyword.trim().toLowerCase();
  const dateFrom = state.diary.dateFrom.trim();
  const dateTo = state.diary.dateTo.trim();

  const filtered = state.threads.filter((t) => {
    if (q) {
      const hay = `${t.title} ${t.topic} ${t.moderator_name ?? ""}`.toLowerCase();
      if (!hay.includes(q)) return false;
    }
    if (dateFrom || dateTo) {
      const d = new Date(t.created_at);
      if (!Number.isNaN(d.getTime())) {
        const ymd = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(
          d.getDate(),
        ).padStart(2, "0")}`;
        if (dateFrom && ymd < dateFrom) return false;
        if (dateTo && ymd > dateTo) return false;
      }
    }
    return true;
  });

  const closedCount = filtered.filter((t) => t.stop_reason === "moderator_closed").length;
  els.diarySummaryText.textContent = `全 ${state.threads.length}スレッド中 ${filtered.length}件表示（うち閉会済 ${closedCount}件）`;
  els.diaryList.innerHTML = "";

  if (filtered.length === 0) {
    const empty = document.createElement("div");
    empty.className = "diary-empty";
    empty.textContent = "条件に一致するスレッドがありません";
    els.diaryList.appendChild(empty);
    return;
  }

  for (const t of filtered) {
    const st = resolveLobbyThreadStatus(t, activeRelayTid, state.relayStatus.running);
    const memberCount = resolveThreadMemberCount(t);
    const memberText =
      st.kind !== "closed" || memberCount > 0 ? `登壇 ${memberCount}名 ・ ` : "";
    const modText = t.moderator_name ? `司会: ${t.moderator_name} ・ ` : "";
    const card = document.createElement("article");
    card.className = "diary-item diary-thread-history-item";
    card.dataset.threadId = t.thread_id;
    card.innerHTML = `
      <div class="diary-item-head">
        <span class="diary-thread-history-title">${escapeHtml(t.title)}</span>
        <span class="thread-status-badge ${st.kind}">${escapeHtml(st.label)}</span>
        <span class="diary-item-time">${escapeHtml(formatDiaryDateTime(t.created_at))}</span>
      </div>
      <div class="diary-item-foot">
        <div class="diary-item-tags">
          <span class="diary-item-source">${escapeHtml(modText)}${escapeHtml(memberText)}レス ${t.post_count}件</span>
        </div>
        <div class="diary-item-actions">
          <button type="button" class="btn-mini" data-diary-jump-thread="${escapeHtml(t.thread_id)}" data-diary-jump-res="0">舞台を開く</button>
        </div>
      </div>
    `;
    els.diaryList.appendChild(card);
  }
}

async function refreshDiaryPosts(): Promise<void> {
  if (state.diary.mode === "threads") {
    state.diary.loading = true;
    els.diarySummaryText.textContent = "スレッド履歴を読み込み中…";
    try {
      await refreshThreads();
      renderDiaryThreadHistory();
    } catch (err) {
      els.diarySummaryText.textContent = `スレッド履歴の読み込みエラー: ${String(err)}`;
    } finally {
      state.diary.loading = false;
    }
    return;
  }
  if (!state.stageClient) {
    els.diarySummaryText.textContent = "HTTP UI ブリッジ未接続のため読み込めません";
    return;
  }
  state.diary.loading = true;
  els.diarySummaryText.textContent = "検索中…";
  try {
    const isMineMode = state.diary.mode === "mine";
    const participantId = isMineMode ? state.diary.actorId : undefined;
    const speakerName =
      !isMineMode && state.diary.participantFilter !== "all"
        ? state.diary.participantFilter
        : undefined;
    const res = await state.stageClient.queryDiaryPosts({
      participant_id: participantId,
      speaker_name: speakerName,
      q: state.diary.keyword,
      emotion: state.diary.emotion,
      date_from: state.diary.dateFrom,
      date_to: state.diary.dateTo,
      include_retracted: state.diary.includeRetracted,
      limit: 100,
    });
    state.diary.lastResponse = res;
    populateDiaryParticipantSelectors(res.participants);
    if (
      isMineMode &&
      state.diary.actorId !== participantId &&
      state.diary.actorId
    ) {
      const res2 = await state.stageClient.queryDiaryPosts({
        participant_id: state.diary.actorId,
        q: state.diary.keyword,
        emotion: state.diary.emotion,
        date_from: state.diary.dateFrom,
        date_to: state.diary.dateTo,
        include_retracted: state.diary.includeRetracted,
        limit: 100,
      });
      state.diary.lastResponse = res2;
      renderDiaryList(res2);
      return;
    }
    renderDiaryList(res);
  } catch (err) {
    els.diarySummaryText.textContent = `観察日記の読み込みエラー: ${String(err)}`;
  } finally {
    state.diary.loading = false;
  }
}

function openDiaryModal(initialMode?: DiaryViewMode): void {
  state.diary.open = true;
  if (initialMode) {
    state.diary.mode = initialMode;
  }
  showDiaryNotice(null);
  setDiaryPendingRetract(null);
  if (!state.demoMode) {
    state.diary.actorId = HUMAN_HOST_PARTICIPANT_ID;
  } else {
    const curSpeaker = els.speakerSelect.value;
    if (curSpeaker === HUMAN_HOST_PARTICIPANT_ID) {
      state.diary.actorId = HUMAN_HOST_PARTICIPANT_ID;
    } else {
      const curParticipant = state.participants.find((p) => p.participant_id === curSpeaker);
      if (
        curParticipant &&
        (curParticipant.client_kind === "local_demo" || curParticipant.client_kind === "human")
      ) {
        state.diary.actorId = curParticipant.participant_id;
      }
    }
  }
  syncDiaryModeUi();
  els.diaryModal.classList.remove("hidden");
  void refreshDiaryPosts();
}

function closeDiaryModal(): void {
  state.diary.open = false;
  setDiaryPendingRetract(null);
  showDiaryNotice(null);
  els.diaryModal.classList.add("hidden");
}

async function startRelayForCurrentThread(): Promise<void> {
  if (!state.currentThread) return;
  if (state.replay.active) exitReplayMode();
  showNotice(null);
  const moderatorId = els.relayFirstSelect.value;
  if (!moderatorId) {
    showNotice("リレー可能な司会参加者がいません（can_relay=true の参加者が 2 名以上必要です）");
    return;
  }
  const maxRounds = clampRelayMaxRounds(els.relayMaxRounds.value);
  try {
    if (els.relayAutoRecordCheckbox.checked && !stageRecorder.isRecording()) {
      try {
        await stageRecorder.start(state.currentThread.meta.thread_id, "live");
        updateRecPill(true, 0);
      } catch (recErr) {
        showNotice(`自動録画を開始できませんでした（会話のみ開始します）: ${String(recErr)}`);
      }
    }
    await invoke("start_relay_conversation", {
      payload: {
        thread_id: state.currentThread.meta.thread_id,
        topic: state.currentThread.meta.topic,
        moderator_id: moderatorId,
        max_rounds: maxRounds,
        wait_for_speech: els.relayWaitSpeechCheckbox.checked,
        prefetch_next_speaker:
          els.relayWaitSpeechCheckbox.checked && els.relayPrefetchCheckbox.checked,
      },
    });
    if (state.currentThread) {
      state.currentThread.stopped = null;
      renderStopBanner();
    }
    renderTopbarStatus();
  } catch (err) {
    if (stageRecorder.currentMode() === "live") {
      await stopAndSaveStageRecording(true);
    }
    showNotice(`リレー開始エラー: ${String(err)}`);
  }
}

async function createThreadFlow(andRelay: boolean): Promise<void> {
  showFormError(null);
  showNotice(null);
  const topic = els.topicInput.value.trim();
  if (!topic) {
    showFormError("お題を入力してください。");
    return;
  }
  const maxRounds = clampRelayMaxRounds(els.relayMaxRounds.value);
  const initialPostBody = els.topicPremiseInput.value.trim();
  try {
    const detail = await invoke<ThreadDetail>("create_thread", {
      topic,
      mode: "stage_relay",
      maxRounds,
      initialScene: {
        background_kind: state.liveScene.background_kind,
        background_id: state.liveScene.background_id,
        dim_override: state.liveScene.dim_override,
        blur_override: state.liveScene.blur_override,
        speech_display_mode: state.liveScene.speech_display_mode,
        layout_preset: state.liveScene.layout_preset,
        cast_placements: state.liveScene.cast_placements,
        log_layout: state.liveScene.log_layout,
      },
      initialPostBody: initialPostBody || null,
    });
    els.topicInput.value = "";
    els.topicPremiseInput.value = "";
    els.topicPremiseDetails.open = false;
    state.currentThread = detail;
    try {
      const ms = await invoke<ThreadMembershipUiState>("get_thread_membership", {
        threadId: detail.meta.thread_id,
      });
      state.threadMembershipByThread[detail.meta.thread_id] = ms;
    } catch {
      // イベント通知でも同期される
    }
    state.logDrawer.autoFollow = true;
    els.btnJumpLatest.classList.add("hidden");
    state.activeSpeechDisplay = null;
    renderSpeechDisplay();
    await refreshThreads();
    renderThreadDetail();
    renderParticipantsSidebar();
    renderStage();
    renderTopbarStatus();
    if (andRelay) {
      await startRelayForCurrentThread();
    } else {
      const action = resolveCreateThreadActionState(state.participants);
      if (!action.canStartRelay && action.hint) {
        showNotice(`スレッドを作成しました。${action.hint}`);
      }
    }
  } catch (err) {
    showFormError(String(err));
  }
}

async function applyPermissionUpdate(
  participantId: string,
  patch: Partial<ParticipantPermissions>,
): Promise<void> {
  const existing = state.participants.find((p) => p.participant_id === participantId);
  if (!existing) return;
  const nextPerms: ParticipantPermissions = {
    ...existing.permissions,
    ...patch,
  };
  await invoke<Participant>("update_participant_permissions", {
    payload: {
      participant_id: participantId,
      permissions: nextPerms,
      thread_id: state.currentThread?.meta.thread_id ?? null,
    },
  });
}

function bindLogFollow(): void {
  els.boardScroll.addEventListener("scroll", () => {
    const dist =
      els.boardScroll.scrollHeight -
      els.boardScroll.scrollTop -
      els.boardScroll.clientHeight;
    if (dist > 40) {
      if (state.logDrawer.autoFollow) {
        state.logDrawer.autoFollow = false;
        els.btnJumpLatest.classList.remove("hidden");
      }
    } else if (dist <= 20) {
      if (!state.logDrawer.autoFollow) {
        state.logDrawer.autoFollow = true;
        els.btnJumpLatest.classList.add("hidden");
      }
    }
  });

  els.btnJumpLatest.addEventListener("click", () => {
    state.logDrawer.autoFollow = true;
    els.btnJumpLatest.classList.add("hidden");
    els.boardScroll.scrollTop = els.boardScroll.scrollHeight;
  });
}

function bindEvents(): void {
  els.btnToggleSidebar.addEventListener("click", () => {
    els.sidebar.classList.toggle("collapsed");
  });

  els.btnCopyMcpUrl.addEventListener("click", async () => {
    if (!state.mcpStatus) return;
    try {
      await navigator.clipboard.writeText(state.mcpStatus.endpoint_url);
      els.mcpHint.textContent = "エンドポイント URL をコピーしました";
    } catch {
      els.mcpHint.textContent = "クリップボードへのコピーに失敗しました";
    }
  });

  els.topicInput.addEventListener("input", () => {
    syncModeratorSelects();
  });

  els.btnCopyMcpToken.addEventListener("click", async () => {
    try {
      const token = await invoke<string>("get_mcp_token_for_copy");
      await navigator.clipboard.writeText(token);
      els.mcpHint.textContent = "Step 1 完了: Bearer トークンをコピーしました";
    } catch (err) {
      els.mcpHint.textContent = `トークン取得エラー: ${String(err)}`;
    }
  });

  els.inviteTabGroup.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-invite-tab]");
    if (!btn) return;
    const next = btn.dataset.inviteTab as InviteToolTab | undefined;
    if (next === "codex" || next === "claude" || next === "http") {
      state.inviteTab = next;
      syncInviteTabUi();
    }
  });

  const resolveBridgePathForCopy = async (): Promise<string> => {
    if (!state.bridgeSetup) {
      try {
        state.bridgeSetup = await invoke<BridgeSetupInfo>("get_bridge_setup_info");
      } catch {
        return "ai-on-stage-bridge";
      }
    }
    return state.bridgeSetup?.bridge_command_path || "ai-on-stage-bridge";
  };

  els.btnCopyCodexRegister.addEventListener("click", async () => {
    try {
      const bridgePath = await resolveBridgePathForCopy();
      const cmd = buildCodexRegisterCommand(bridgePath);
      await navigator.clipboard.writeText(cmd);
      els.mcpHint.textContent = state.bridgeSetup?.bridge_available === false
        ? "初回登録コマンドをコピーしました（トークン非含有・事前に ai-on-stage-bridge をビルドしてください）"
        : "初回登録コマンドをコピーしました（トークン非含有・初回1回だけ実行してください）";
    } catch (err) {
      els.mcpHint.textContent = `コピーエラー: ${String(err)}`;
    }
  });

  els.btnCopyCodexLaunch.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(buildCodexLaunchCommand());
      els.mcpHint.textContent =
        "舞台用 Codex 起動コマンドをコピーしました（トークン非含有・普段OFF設定時用）";
    } catch (err) {
      els.mcpHint.textContent = `コピーエラー: ${String(err)}`;
    }
  });

  els.btnCopyBridgeJoin.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(buildBridgeJoinPrompt("Codex"));
      els.mcpHint.textContent =
        "Codex 向け参加指示文をコピーしました（トークン非含有・そのまま貼り付けてください）";
    } catch (err) {
      els.mcpHint.textContent = `コピーエラー: ${String(err)}`;
    }
  });

  els.btnCopyClaudeRegister.addEventListener("click", async () => {
    try {
      const bridgePath = await resolveBridgePathForCopy();
      await navigator.clipboard.writeText(buildClaudeRegisterCommand(bridgePath));
      els.mcpHint.textContent =
        "Claude Code 初回登録コマンドをコピーしました（トークン非含有・初回1回だけ実行）";
    } catch (err) {
      els.mcpHint.textContent = `コピーエラー: ${String(err)}`;
    }
  });

  els.btnCopyClaudeJoin.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(buildBridgeJoinPrompt("Claude"));
      els.mcpHint.textContent =
        "Claude Code 向け参加指示文をコピーしました（トークン非含有・そのまま貼り付けてください）";
    } catch (err) {
      els.mcpHint.textContent = `コピーエラー: ${String(err)}`;
    }
  });

  els.btnCopyJoinGuide.addEventListener("click", async () => {
    try {
      const snippet = await invoke<string>("get_join_guide_snippet", { includeToken: true });
      await navigator.clipboard.writeText(snippet);
      els.mcpHint.textContent =
        "Step 2 完了: 参加指示文をコピーしました。お好きな AI / マスコットへ貼り付けてください";
    } catch (err) {
      els.mcpHint.textContent = `参加指示文の生成エラー: ${String(err)}`;
    }
  });

  els.btnApproveCapability.addEventListener("click", async () => {
    const req = state.pendingCapApproval;
    if (!req) return;
    showCapApprovalError(null);
    const token = els.capApprovalToken.value.trim();
    if (!token) {
      showCapApprovalError("マスコット側の Bearer トークンを入力してください");
      els.capApprovalToken.focus();
      return;
    }
    els.btnApproveCapability.disabled = true;
    try {
      const updated = await invoke<Participant>("approve_participant_capabilities", {
        payload: {
          participant_id: req.participant_id,
          auth_token: token,
        },
      });
      els.capApprovalToken.value = "";
      state.pendingCapApproval = null;
      renderCapabilityApprovalBanner();
      await syncAvatarCacheForParticipant(updated);
      showNotice(
        `「${updated.display_name}」の拡張能力（実声・立ち絵・リース）を検証・承認しました`,
      );
    } catch (err) {
      els.capApprovalToken.value = "";
      showCapApprovalError(String(err));
    } finally {
      els.btnApproveCapability.disabled = false;
    }
  });

  els.btnRejectCapability.addEventListener("click", async () => {
    const req = state.pendingCapApproval;
    if (!req) return;
    showCapApprovalError(null);
    els.btnRejectCapability.disabled = true;
    try {
      const updated = await invoke<Participant>("reject_participant_capabilities", {
        participantId: req.participant_id,
      });
      els.capApprovalToken.value = "";
      state.pendingCapApproval = null;
      renderCapabilityApprovalBanner();
      showNotice(
        `「${updated.display_name}」のマスコット拡張接続を却下しました（登録済み立ち絵＋chibi-tts で継続します）`,
      );
    } catch (err) {
      showCapApprovalError(String(err));
    } finally {
      els.btnRejectCapability.disabled = false;
    }
  });

  els.btnImportManifest.addEventListener("click", () => {
    els.mascotManifestFile.value = "";
    els.mascotManifestFile.click();
  });

  els.mascotManifestFile.addEventListener("change", async () => {
    const file = els.mascotManifestFile.files?.[0];
    if (!file) return;
    showMascotError(null);
    try {
      const rawJson = await file.text();
      const imported = await invoke<ImportedStageManifest>("parse_stage_manifest_text", {
        rawJson,
      });
      els.mascotNameInput.value = imported.display_name;
      els.mascotUrlInput.value = imported.endpoint_url;
      els.mascotAccentInput.value = imported.accent_color || "#7c3aed";
      if (
        Array.from(els.mascotPrefixSelect.options).some(
          (o) => o.value === imported.tool_prefix,
        )
      ) {
        els.mascotPrefixSelect.value = imported.tool_prefix;
      } else {
        els.mascotPrefixSelect.value = "auto";
      }
      if (
        Array.from(els.mascotVoiceSelect.options).some(
          (o) => o.value === imported.voice_hint,
        )
      ) {
        els.mascotVoiceSelect.value = imported.voice_hint;
      }
      els.mascotTokenInput.value = "";
      const capsText =
        imported.capabilities.length > 0 ? imported.capabilities.join(", ") : "基本接続";
      const warnLine =
        imported.ignored_sensitive_fields.length > 0
          ? `\n⚠ 機密項目（${imported.ignored_sensitive_fields.join(", ")}）は安全のため無視しました。`
          : "";
      els.manifestConfirmBox.textContent =
        `📋 マニフェスト読込済み（出所確認）：\n` +
        `表示名: ${imported.display_name} / 接続先: ${imported.endpoint_url}\n` +
        `対応機能: ${capsText} / 声ヒント: ${imported.voice_hint}` +
        `${warnLine}\n` +
        `内容を確認のうえ、認証トークンを手動入力して登録してください。`;
      els.manifestConfirmBox.classList.remove("hidden");
      els.mascotTokenInput.focus();
    } catch (err) {
      els.manifestConfirmBox.classList.add("hidden");
      showMascotError(`stage_manifest.json 読込エラー: ${String(err)}`);
    }
  });

  els.mascotConnectForm.addEventListener("submit", async (ev) => {
    ev.preventDefault();
    showMascotError(null);
    els.btnConnectMascot.disabled = true;
    try {
      const info = await invoke<MascotAdapterPublicInfo>("register_mascot_adapter", {
        payload: {
          display_name: els.mascotNameInput.value.trim(),
          endpoint_url: els.mascotUrlInput.value.trim(),
          tool_prefix: els.mascotPrefixSelect.value,
          auth_token: els.mascotTokenInput.value.trim(),
          voice_id: els.mascotVoiceSelect.value,
          accent_color: els.mascotAccentInput.value || "#7c3aed",
          persist_token: els.mascotPersistToken.checked,
        },
      });
      els.mascotNameInput.value = "";
      els.mascotUrlInput.value = "";
      els.mascotAccentInput.value = "#7c3aed";
      els.mascotPrefixSelect.value = "auto";
      els.mascotTokenInput.value = ""; // セキュリティのため即座にクリア
      els.mascotPersistToken.checked = false;
      els.manifestConfirmBox.classList.add("hidden");
      const extraCaps = [
        info.supports_stage_profile ? "立ち絵対応" : "",
        info.supports_render_voice ? "専用音声対応" : "",
        info.supports_stage_participation ? "単体非表示・二重発話抑止" : "",
      ]
        .filter(Boolean)
        .join("・");
      showNotice(
        `マスコット「${info.display_name}」（ツール: ${info.tool_prefix}${extraCaps ? ` / ${extraCaps}` : ""}）を接続し舞台へ追加しました`,
      );
    } catch (err) {
      showMascotError(String(err));
    } finally {
      els.btnConnectMascot.disabled = false;
    }
  });

  els.btnSaveIrodoriConfig?.addEventListener("click", async () => {
    try {
      const saved = await invoke<VoicePrefsState>("update_irodori_cpu_config", {
        endpointUrl: els.irodoriEndpointInput.value.trim() || "http://127.0.0.1:8080",
        model: els.irodoriModelInput.value.trim(),
      });
      state.voicePrefs = saved;
      els.irodoriEndpointInput.value = saved.irodori_cpu.endpoint_url;
      els.irodoriModelInput.value = saved.irodori_cpu.model;
      showNotice(`irodori-cpu 設定を保存しました (${saved.irodori_cpu.endpoint_url})`);
    } catch (err) {
      showNotice(`irodori-cpu 設定保存エラー: ${String(err)}`);
    }
  });

  els.btnProbeIrodori?.addEventListener("click", async () => {
    els.btnProbeIrodori.disabled = true;
    const prevText = els.btnProbeIrodori.textContent;
    els.btnProbeIrodori.textContent = "⏳ 接続確認中…";
    try {
      await runProbeIrodoriServer();
    } catch (err) {
      renderIrodoriStatusBox({
        reachable: false,
        endpoint_url: els.irodoriEndpointInput.value.trim() || "http://127.0.0.1:8080",
        models: [],
        voices: [],
        supports_voice_caption: false,
        error: String(err),
      });
    } finally {
      els.btnProbeIrodori.disabled = false;
      els.btnProbeIrodori.textContent = prevText || "🔌 接続テスト・声一覧取得";
    }
  });

  els.irodoriManagedVoicesList?.addEventListener("click", async (ev) => {
    const target = ev.target as HTMLElement;
    const delVoiceId = target.dataset.deleteManagedVoice;
    if (delVoiceId) {
      await deleteManagedVoiceWithNotice(delVoiceId);
    }
  });

  els.btnCleanupEphemeralVoices?.addEventListener("click", async () => {
    try {
      const summary = await invoke<EphemeralCleanupSummary>(
        "cleanup_all_ephemeral_irodori_voices",
      );
      const prefs = await invoke<VoicePrefsState>("get_voice_prefs");
      state.voicePrefs = prefs;
      renderManagedVoicesList();
      renderParticipantsSidebar();
      if (summary.notice) {
        showNotice(summary.notice);
      } else {
        showNotice("削除対象の一時的な参照音声はありませんでした");
      }
    } catch (err) {
      showNotice(`一時音声クリーンアップエラー: ${String(err)}`);
    }
  });

  els.refVoiceWavInput?.addEventListener("change", () => {
    const pid = state.pendingRefVoiceParticipantId;
    const file = els.refVoiceWavInput.files?.[0];
    state.pendingRefVoiceParticipantId = null;
    if (!pid || !file) return;
    void handleRefVoiceWavFile(pid, file);
  });

  els.btnCopyIrodoriInstall?.addEventListener("click", async () => {
    const cmd = `curl -fsSL https://raw.githubusercontent.com/nyosegawa/irodori-cpu/main/install.sh | sh && ~/.local/bin/irodori-cpu pull irodori-tts-v5-mf`;
    try {
      await navigator.clipboard.writeText(cmd);
      showNotice("WSL2 用 irodori-cpu 導入＆モデル取得コマンドをコピーしました");
    } catch {
      showNotice(`クリップボードへコピーできませんでした: ${cmd}`);
    }
  });

  els.btnCopyIrodoriVoice?.addEventListener("click", async () => {
    const cmd = `mkdir -p ~/.local/share/irodori-cpu/voices && ~/.local/bin/irodori-cpu voice ref.wav ~/.local/share/irodori-cpu/voices/myvoice.voice.gguf`;
    try {
      await navigator.clipboard.writeText(cmd);
      showNotice("参照音声（.voice.gguf）作成コマンドをコピーしました");
    } catch {
      showNotice(`クリップボードへコピーできませんでした: ${cmd}`);
    }
  });

  els.btnCopyIrodoriServe?.addEventListener("click", async () => {
    const cmd = `~/.local/bin/irodori-cpu serve irodori-tts-v5-mf --host 127.0.0.1 --port 8080`;
    try {
      await navigator.clipboard.writeText(cmd);
      showNotice("irodori-cpu serve 起動コマンドをコピーしました");
    } catch {
      showNotice(`クリップボードへコピーできませんでした: ${cmd}`);
    }
  });

  els.customAvatarFileInput?.addEventListener("change", () => {
    const file = els.customAvatarFileInput.files?.[0];
    const pid = state.pendingCustomAvatarParticipantId;
    state.pendingCustomAvatarParticipantId = null;
    els.customAvatarFileInput.value = "";
    if (!file || !pid) return;

    const maxBytes = 4 * 1024 * 1024;
    if (file.size > maxBytes) {
      showNotice("カスタムアバター画像は 4MB 以内の PNG / WebP / JPG を選んでください");
      return;
    }
    const reader = new FileReader();
    reader.onload = async () => {
      const dataUrl = typeof reader.result === "string" ? reader.result : "";
      if (!dataUrl) return;
      try {
        const info = await invoke<CustomAvatarInfo>("set_custom_participant_avatar", {
          participantId: pid,
          dataBase64: dataUrl,
        });
        state.customAvatars.set(pid, info);
        state.renderedStageKey = "";
        renderParticipantsSidebar();
        renderStage();
        const p = state.participants.find((item) => item.participant_id === pid);
        showNotice(`「${p?.display_name ?? pid}」のカスタムアバターを設定しました（↺ 既定 でいつでも戻せます）`);
      } catch (err) {
        showNotice(`カスタムアバター設定エラー: ${String(err)}`);
      }
    };
    reader.onerror = () => {
      showNotice("画像ファイルの読み込みに失敗しました");
    };
    reader.readAsDataURL(file);
  });

  els.participantList.addEventListener("change", (ev) => {
    const target = ev.target as HTMLElement;
    const panel = target.closest<HTMLElement>(".voice-pref-panel");
    if (!panel) return;
    if (target.classList.contains("voice-pref-engine")) {
      const sel = target as HTMLSelectElement;
      const pid = sel.dataset.voiceEngineSelect;
      if (pid) {
        const prev = state.voicePanelDrafts.get(pid);
        state.voicePanelDrafts.set(pid, {
          engine: sel.value,
          mode: prev?.mode ?? state.participantVoicePrefs.get(pid)?.mode ?? "reference_voice",
          chibiVoiceId: prev?.chibiVoiceId,
        });
      }
      const box = panel.querySelector<HTMLElement>(".voice-pref-irodori-fields");
      box?.classList.toggle("hidden", sel.value !== "irodori_cpu");
      const chibiBox = panel.querySelector<HTMLElement>(".voice-pref-chibi-fields");
      chibiBox?.classList.toggle("hidden", sel.value !== "chibi-tts");
      return;
    }
    if (target.classList.contains("voice-pref-chibi-select")) {
      const sel = target as HTMLSelectElement;
      const pid = sel.dataset.chibiVoiceSelect;
      if (pid) {
        const prev = state.voicePanelDrafts.get(pid);
        state.voicePanelDrafts.set(pid, {
          engine: prev?.engine ?? "chibi-tts",
          mode: prev?.mode ?? "reference_voice",
          chibiVoiceId: sel.value,
        });
      }
      return;
    }
    if (target instanceof HTMLInputElement && target.type === "radio" && target.name.startsWith("vmode_")) {
      const pid = target.name.slice("vmode_".length);
      if (pid) {
        const prev = state.voicePanelDrafts.get(pid);
        state.voicePanelDrafts.set(pid, {
          engine: prev?.engine ?? "irodori_cpu",
          mode: target.value,
        });
      }
      const refBox = panel.querySelector<HTMLElement>(".voice-pref-ref-box");
      const capBox = panel.querySelector<HTMLElement>(".voice-pref-caption-box");
      refBox?.classList.toggle("hidden", target.value !== "reference_voice");
      capBox?.classList.toggle("hidden", target.value !== "voice_caption");
      return;
    }
    if (target.classList.contains("voice-pref-voice-select")) {
      const sel = target as HTMLSelectElement;
      const inp = panel.querySelector<HTMLInputElement>(".voice-pref-voice-input");
      if (inp) inp.value = sel.value;
      return;
    }
    if (target instanceof HTMLInputElement && target.dataset.refRightsCheck) {
      const pid = target.dataset.refRightsCheck;
      const prev = state.refVoiceDrafts.get(pid);
      state.refVoiceDrafts.set(pid, {
        fileName: prev?.fileName ?? "",
        wavBase64: prev?.wavBase64 ?? "",
        inspection: prev?.inspection ?? null,
        error: prev?.error ?? null,
        rightsConfirmed: target.checked,
        retainOnPc: prev?.retainOnPc ?? false,
        busy: prev?.busy ?? false,
        registerResult: prev?.registerResult ?? null,
        registerError: prev?.registerError ?? null,
        fallbackCommand: prev?.fallbackCommand ?? null,
      });
      renderParticipantsSidebar();
      return;
    }
    if (target instanceof HTMLInputElement && target.dataset.refRetainCheck) {
      const pid = target.dataset.refRetainCheck;
      const prev = state.refVoiceDrafts.get(pid);
      state.refVoiceDrafts.set(pid, {
        fileName: prev?.fileName ?? "",
        wavBase64: prev?.wavBase64 ?? "",
        inspection: prev?.inspection ?? null,
        error: prev?.error ?? null,
        rightsConfirmed: prev?.rightsConfirmed ?? false,
        retainOnPc: target.checked,
        busy: prev?.busy ?? false,
        registerResult: prev?.registerResult ?? null,
        registerError: prev?.registerError ?? null,
        fallbackCommand: prev?.fallbackCommand ?? null,
      });
    }
  });

  els.participantList.addEventListener("dragover", (ev) => {
    const zone = (ev.target as HTMLElement).closest<HTMLElement>("[data-ref-voice-dropzone]");
    if (!zone) return;
    ev.preventDefault();
    zone.classList.add("dragover");
  });

  els.participantList.addEventListener("dragleave", (ev) => {
    const zone = (ev.target as HTMLElement).closest<HTMLElement>("[data-ref-voice-dropzone]");
    if (!zone) return;
    zone.classList.remove("dragover");
  });

  els.participantList.addEventListener("drop", (ev) => {
    const zone = (ev.target as HTMLElement).closest<HTMLElement>("[data-ref-voice-dropzone]");
    if (!zone) return;
    ev.preventDefault();
    zone.classList.remove("dragover");
    const pid = zone.dataset.refVoiceDropzone;
    const file = ev.dataTransfer?.files?.[0];
    if (pid && file) {
      void handleRefVoiceWavFile(pid, file);
    }
  });

  els.participantList.addEventListener("click", async (ev) => {
    const target = ev.target as HTMLElement;
    const joinThreadBtn = target.closest<HTMLButtonElement>("[data-join-thread]");
    if (joinThreadBtn) {
      const pid = joinThreadBtn.dataset.joinThread;
      const tid = state.currentThread?.meta.thread_id;
      if (!pid || !tid) return;
      joinThreadBtn.disabled = true;
      try {
        const ms = await invoke<ThreadMembershipUiState>("join_thread_participant", {
          threadId: tid,
          participantId: pid,
        });
        state.threadMembershipByThread[tid] = ms;
        const tSummary = state.threads.find((t) => t.thread_id === tid);
        if (tSummary) tSummary.member_count = ms.member_ids.length;
        renderParticipantsSidebar();
        renderStage();
        renderThreadList();
        syncModeratorSelects();
        renderTopbarStatus();
        // Issue #57: スレッドへ「＋ 登壇」した瞬間に登場シーケンスを再生する
        const joinedP = state.participants.find((item) => item.participant_id === pid);
        if (joinedP && joinedP.client_kind !== "local_demo") {
          playedArrivalFxParticipantIds.add(pid);
          window.requestAnimationFrame(() => {
            triggerParticipantArrivalFx(joinedP.display_name, pid);
          });
        }
      } catch (err) {
        showNotice(`スレッド登壇エラー: ${String(err)}`);
      } finally {
        joinThreadBtn.disabled = false;
      }
      return;
    }
    const leaveThreadBtn = target.closest<HTMLButtonElement>("[data-leave-thread]");
    if (leaveThreadBtn) {
      const pid = leaveThreadBtn.dataset.leaveThread;
      const tid = state.currentThread?.meta.thread_id;
      if (!pid || !tid) return;
      leaveThreadBtn.disabled = true;
      try {
        const ms = await invoke<ThreadMembershipUiState>("leave_thread_participant", {
          threadId: tid,
          participantId: pid,
        });
        state.threadMembershipByThread[tid] = ms;
        const tSummary = state.threads.find((t) => t.thread_id === tid);
        if (tSummary) tSummary.member_count = ms.member_ids.length;
        playedArrivalFxParticipantIds.delete(pid);
        renderParticipantsSidebar();
        renderStage();
        renderThreadList();
        syncModeratorSelects();
        renderTopbarStatus();
      } catch (err) {
        showNotice(`客席移動エラー: ${String(err)}`);
      } finally {
        leaveThreadBtn.disabled = false;
      }
      return;
    }
    const wakeButton = target.closest<HTMLButtonElement>("[data-open-stalled-session]");
    if (wakeButton) {
      const { participantId, jobId } = wakeButton.dataset;
      if (!participantId || !jobId || openingMascotSessions.has(participantId)) return;
      openingMascotSessions.add(participantId);
      wakeButton.disabled = true;
      try {
        const message = await invoke<string>("open_stalled_mascot_session", { participantId, jobId });
        showNotice(message);
      } catch (error) {
        showNotice(String(error));
      } finally {
        openingMascotSessions.delete(participantId);
        wakeButton.disabled = false;
        await refreshStalledMascotSessions();
        renderParticipantsSidebar();
      }
      return;
    }
    const toggleVoicePid = target.dataset.toggleVoicePanel;
    if (toggleVoicePid) {
      state.openVoicePanelParticipantId =
        state.openVoicePanelParticipantId === toggleVoicePid ? null : toggleVoicePid;
      if (state.openVoicePanelParticipantId) {
        void ensureWslIrodoriEnvLoaded();
      }
      renderParticipantsSidebar();
      return;
    }
    const pickWavPid = target.dataset.pickRefWav;
    if (pickWavPid) {
      state.pendingRefVoiceParticipantId = pickWavPid;
      if (els.refVoiceWavInput) {
        els.refVoiceWavInput.value = "";
        els.refVoiceWavInput.click();
      }
      return;
    }
    const registerWavPid = target.dataset.registerRefWav;
    if (registerWavPid) {
      const draft = state.refVoiceDrafts.get(registerWavPid);
      if (!draft || !draft.wavBase64 || !draft.rightsConfirmed || draft.busy) return;
      draft.busy = true;
      draft.registerError = null;
      draft.fallbackCommand = null;
      renderParticipantsSidebar();
      try {
        const res = await invoke<RegisterReferenceVoiceResult>(
          "register_irodori_reference_voice",
          {
            participantId: registerWavPid,
            wavBase64: draft.wavBase64,
            retainOnPc: draft.retainOnPc,
            rightsConfirmed: draft.rightsConfirmed,
          },
        );
        draft.busy = false;
        draft.wavBase64 = "";
        draft.registerResult = res;
        state.participantVoicePrefs.set(registerWavPid, {
          engine: "irodori_cpu",
          mode: "reference_voice",
          voice_name: res.voice.voice_id,
          voice_caption: "",
          model: "",
          speed: null,
        });
        const prefs = await invoke<VoicePrefsState>("get_voice_prefs");
        state.voicePrefs = prefs;
        renderManagedVoicesList();
        renderParticipantsSidebar();
        state.renderedStageKey = "";
        renderStage();
        showNotice(res.restart_notice);
      } catch (err) {
        const errStr = String(err);
        draft.busy = false;
        draft.registerError = errStr;
        const marker = "手動実行コマンド例: ";
        const idx = errStr.indexOf(marker);
        draft.fallbackCommand = idx >= 0 ? errStr.slice(idx + marker.length).trim() : null;
        renderParticipantsSidebar();
      }
      return;
    }
    const copyFallbackPid = target.dataset.copyFallbackVoiceCmd;
    if (copyFallbackPid) {
      const cmd = state.refVoiceDrafts.get(copyFallbackPid)?.fallbackCommand;
      if (cmd) {
        try {
          await navigator.clipboard.writeText(cmd);
          showNotice("手動実行用 irodori-cpu voice コマンドをコピーしました");
        } catch {
          showNotice("クリップボードへのコピーに失敗しました");
        }
      }
      return;
    }
    const probeInlinePid = target.dataset.probeIrodoriInline;
    if (probeInlinePid) {
      try {
        const res = await runProbeIrodoriServer();
        showNotice(
          res.reachable
            ? `接続OK（登録済み声: ${res.voices.length}件）`
            : `接続できませんでした: ${res.error ?? "サーバー未起動"}`,
        );
      } catch (err) {
        showNotice(`接続テストエラー: ${String(err)}`);
      }
      return;
    }
    const previewPid = target.dataset.previewRefVoice;
    if (previewPid) {
      const voiceName = target.dataset.previewVoiceName || undefined;
      const btn = target as HTMLButtonElement;
      btn.disabled = true;
      const prevTxt = btn.textContent;
      btn.textContent = "⏳ 試聴生成中…";
      try {
        const speech = await invoke<RenderedMascotSpeech>("preview_irodori_reference_voice", {
          participantId: previewPid,
          voiceName,
        });
        await playPreviewSpeechAudio(speech);
      } catch (err) {
        showNotice(`試聴エラー（serve 再起動後に再度お試しください）: ${String(err)}`);
      } finally {
        btn.disabled = false;
        btn.textContent = prevTxt || "🔊 試聴";
      }
      return;
    }
    const delVoiceId = target.dataset.deleteManagedVoice;
    if (delVoiceId) {
      await deleteManagedVoiceWithNotice(delVoiceId);
      return;
    }
    if (target.dataset.closeVoicePanel) {
      state.voicePanelDrafts.delete(target.dataset.closeVoicePanel);
      state.openVoicePanelParticipantId = null;
      renderParticipantsSidebar();
      return;
    }
    const saveVoicePid = target.dataset.saveVoicePref;
    if (saveVoicePid) {
      const panel = target.closest<HTMLElement>(".voice-pref-panel");
      if (!panel) return;
      const engine =
        panel.querySelector<HTMLSelectElement>(".voice-pref-engine")?.value || "chibi-tts";
      const chibiVoiceId =
        panel.querySelector<HTMLSelectElement>(".voice-pref-chibi-select")?.value || "";
      const checkedMode =
        panel.querySelector<HTMLInputElement>(`input[name="vmode_${saveVoicePid}"]:checked`)
          ?.value || "reference_voice";
      const voiceName =
        panel.querySelector<HTMLInputElement>(".voice-pref-voice-input")?.value.trim() || "";
      const voiceCaption =
        panel.querySelector<HTMLInputElement>(".voice-pref-caption-input")?.value.trim() || "";
      if (engine === "irodori_cpu" && checkedMode === "voice_caption" && !voiceCaption) {
        showNotice("Voice Caption モードでは声質の説明文を入力してください");
        return;
      }
      const pref: ParticipantVoicePref = {
        engine,
        chibi_voice_id: chibiVoiceId,
        mode: checkedMode,
        voice_name: voiceName,
        voice_caption: voiceCaption,
        model: "",
        speed: null,
      };
      try {
        const snap = await invoke<VoicePrefsState>("set_participant_voice_pref", {
          participantId: saveVoicePid,
          pref,
        });
        state.voicePrefs = snap;
        state.participantVoicePrefs.set(saveVoicePid, pref);
        state.voicePanelDrafts.delete(saveVoicePid);
        state.openVoicePanelParticipantId = null;
        state.renderedStageKey = "";
        renderParticipantsSidebar();
        renderStage();
        const p = state.participants.find((item) => item.participant_id === saveVoicePid);
        showNotice(
          engine === "irodori_cpu"
            ? `「${p?.display_name ?? saveVoicePid}」の音声エンジンを irodori-cpu（ローカルCPU）へ保存しました`
            : `「${p?.display_name ?? saveVoicePid}」の音声を chibi-tts（${chibiVoiceId || "既定"}）へ保存しました`,
        );
      } catch (err) {
        showNotice(`音声設定保存エラー: ${String(err)}`);
      }
      return;
    }
    const setCustomPid = target.dataset.setCustomAvatar;
    if (setCustomPid) {
      const p = state.participants.find((item) => item.participant_id === setCustomPid);
      if (p?.manifest.has_avatar_sprites && !state.customAvatars.has(setCustomPid)) {
        const ok = window.confirm(
          `「${p.display_name}」はマスコット立ち絵・口パクを持っています。\nカスタム画像を設定すると、一時的に口パク・表情パーツは無効になります（左サイドバーの「↺ 既定」でいつでも戻せます）。\n\n画像を選択しますか？`,
        );
        if (!ok) return;
      }
      state.pendingCustomAvatarParticipantId = setCustomPid;
      els.customAvatarFileInput.value = "";
      els.customAvatarFileInput.click();
      return;
    }
    const clearCustomPid = target.dataset.clearCustomAvatar;
    if (clearCustomPid) {
      try {
        await invoke<boolean>("clear_custom_participant_avatar", {
          participantId: clearCustomPid,
        });
        state.customAvatars.delete(clearCustomPid);
        state.renderedStageKey = "";
        renderParticipantsSidebar();
        renderStage();
        const p = state.participants.find((item) => item.participant_id === clearCustomPid);
        showNotice(`「${p?.display_name ?? clearCustomPid}」のアバターを既定へ戻しました`);
      } catch (err) {
        showNotice(`アバター解除エラー: ${String(err)}`);
      }
      return;
    }
    const kickReqPid = target.dataset.kickRequest;
    if (kickReqPid) {
      state.pendingKickParticipantId =
        state.pendingKickParticipantId === kickReqPid ? null : kickReqPid;
      renderParticipantsSidebar();
      return;
    }
    const kickCancelPid = target.dataset.kickCancel;
    if (kickCancelPid) {
      state.pendingKickParticipantId = null;
      renderParticipantsSidebar();
      return;
    }
    const kickConfirmPid = target.dataset.kickConfirm;
    if (kickConfirmPid) {
      state.pendingKickParticipantId = null;
      try {
        await invoke("kick_participant", {
          participantId: kickConfirmPid,
          threadId: state.currentThread?.meta.thread_id ?? null,
        });
        avatarCutoutManager.clearParticipant(kickConfirmPid);
        state.avatarSprites.delete(kickConfirmPid);
        state.customAvatars.delete(kickConfirmPid);
      } catch (err) {
        showNotice(`強制退出エラー: ${String(err)}`);
      }
      renderParticipantsSidebar();
      return;
    }
    const reviewCapPid = target.dataset.reviewCap;
    if (reviewCapPid) {
      const p = state.participants.find((item) => item.participant_id === reviewCapPid);
      const decl = p?.declared_capabilities;
      if (p && decl?.mascot_mcp) {
        state.pendingCapApproval = {
          participant_id: p.participant_id,
          display_name: p.display_name,
          owner_label: p.owner_label ?? null,
          endpoint_url: decl.mascot_mcp.endpoint_url,
          tool_prefix: decl.mascot_mcp.tool_prefix,
          tools: decl.mascot_mcp.tools,
          voice_mode: decl.voice_mode,
          avatar_mode: decl.avatar_mode,
          lease_supported: decl.lease_supported,
          declared_at: decl.declared_at,
        };
        renderCapabilityApprovalBanner();
        els.capApprovalToken.focus();
      }
      return;
    }
    const releasePid = target.dataset.releaseMascot;
    if (releasePid) {
      showMascotError(null);
      try {
        const displayName = await invoke<string>("release_mascot_stage_lease", {
          participantId: releasePid,
        });
        showNotice(
          `「${displayName}」を単体マスコットへ戻しました。①単体側でチャット画面を開き応答回復（応答不能なら単体アプリを再起動）→ ②回復後に「🔄 舞台へ戻す」を押してください`,
        );
      } catch (err) {
        showNotice(`単体復帰の要求に失敗しました: ${String(err)}`);
      }
      return;
    }
    const rejoinPid = target.dataset.rejoinMascot;
    if (!rejoinPid) return;
    showMascotError(null);
    try {
      const updated = await invoke<Participant>("refresh_mascot_profile", {
        participantId: rejoinPid,
      });
      await syncAvatarCacheForParticipant(updated);
      showNotice(`マスコット「${updated.display_name}」を再び舞台へ戻しました（単体非表示・二重発話抑止）`);
    } catch (err) {
      showNotice(`舞台への再参加に失敗しました: ${String(err)}`);
    }
  });

  els.btnRefreshNearbyMascots.addEventListener("click", () => {
    void refreshNearbyMascots();
  });

  els.nearbyMascotsList.addEventListener("click", async (ev) => {
    const target = ev.target as HTMLElement | null;
    if (!target) return;

    const summonBtn = target.closest<HTMLButtonElement>("[data-nearby-summon]");
    if (summonBtn) {
      const pid = summonBtn.dataset.nearbySummon || "";
      if (!pid) return;
      summonBtn.disabled = true;
      summonBtn.textContent = "接続中…";
      try {
        const info = await invoke<MascotAdapterPublicInfo>("summon_discovered_mascot", {
          participantId: pid,
        });
        state.mascotLeaseActive[info.participant_id] = true;
        showNotice(`🎭 ${info.display_name} を舞台へ呼びました！`);
      } catch (err) {
        const msg = String(err);
        if (msg.includes("AUTH_REQUIRED")) {
          const item = state.nearbyMascots.find((m) => m.saved_participant_id === pid);
          if (item) {
            openMascotFirstApprovalForm(
              item,
              "認証トークンが失効しているため、トークンを再入力して承認してください。",
            );
          } else {
            showNotice(`再承認が必要です: ${msg}`);
          }
        } else {
          showNotice(`マスコット呼び出し失敗: ${msg}`);
        }
      } finally {
        await refreshNearbyMascots();
      }
      return;
    }

    const releaseBtn = target.closest<HTMLButtonElement>("[data-nearby-release]");
    if (releaseBtn) {
      const pid = releaseBtn.dataset.nearbyRelease || "";
      if (!pid) return;
      releaseBtn.disabled = true;
      try {
        const name = await invoke<string>("release_mascot_stage_lease", { participantId: pid });
        state.mascotLeaseActive[pid] = false;
        showNotice(`🔓 ${name} を単体マスコットへ戻しました`);
      } catch (err) {
        showNotice(`単体復帰失敗: ${String(err)}`);
      } finally {
        await refreshNearbyMascots();
      }
      return;
    }

    const approveBtn = target.closest<HTMLButtonElement>("[data-nearby-approve]");
    if (approveBtn) {
      const ep = approveBtn.dataset.nearbyApprove || "";
      const item = state.nearbyMascots.find((m) => m.endpoint_url === ep);
      if (item) {
        openMascotFirstApprovalForm(
          item,
          "※ 発見ファイルの表示名・URLは自己申告です。正しいローカルURLか確認のうえ、初回のみ認証トークンを入力して承認してください（2回目以降はワンクリックで呼べます）。",
        );
      }
    }
  });

  els.mascotAdapterList.addEventListener("click", async (ev) => {
    const target = ev.target as HTMLElement;
    const releasePid = target.dataset.releaseMascot;
    if (releasePid) {
      showMascotError(null);
      try {
        const displayName = await invoke<string>("release_mascot_stage_lease", {
          participantId: releasePid,
        });
        showNotice(
          `「${displayName}」を単体マスコットへ戻しました。①単体側でチャット画面を開き応答回復（応答不能なら単体アプリを再起動）→ ②回復後に「🔄 舞台へ戻す」を押してください`,
        );
      } catch (err) {
        showMascotError(String(err));
      }
      return;
    }
    const refreshPid = target.dataset.refreshMascot;
    if (refreshPid) {
      showMascotError(null);
      try {
        const updated = await invoke<Participant>("refresh_mascot_profile", {
          participantId: refreshPid,
        });
        await syncAvatarCacheForParticipant(updated);
        showNotice(`「${updated.display_name}」の公開プロフィールと立ち絵キャッシュを再取得しました`);
      } catch (err) {
        showMascotError(String(err));
      }
      return;
    }
    const pid = target.dataset.removeMascot;
    if (!pid) return;
    try {
      await invoke("remove_mascot_adapter", { participantId: pid });
      avatarCutoutManager.clearParticipant(pid);
      state.avatarSprites.delete(pid);
      showNotice("マスコット接続と表示用キャッシュを解除しました");
    } catch (err) {
      showMascotError(String(err));
    }
  });

  els.btnApprovePost.addEventListener("click", async () => {
    const req = state.pendingApproval;
    if (!req) return;
    try {
      await applyPermissionUpdate(req.participant_id, { can_post: true });
      state.pendingApproval = null;
      renderApprovalBanner();
      showNotice(`「${req.display_name}」の投稿権限を許可しました（JSONL へ権限変更を記録）`);
    } catch (err) {
      showNotice(`承認エラー: ${String(err)}`);
    }
  });

  els.btnDismissApproval.addEventListener("click", () => {
    if (state.pendingApproval) {
      recordApprovalDismissal(
        state.dismissedApprovals,
        state.pendingApproval.participant_id,
        state.pendingApproval.display_name,
        Date.now(),
        APPROVAL_DISMISS_COOLDOWN_MS,
      );
    }
    state.pendingApproval = null;
    renderApprovalBanner();
  });

  els.createThreadForm.addEventListener("submit", (ev) => {
    ev.preventDefault();
    const action = resolveCreateThreadActionState(state.participants);
    void createThreadFlow(action.canStartRelay);
  });

  els.btnCreateThreadOnly.addEventListener("click", () => {
    void createThreadFlow(false);
  });

  els.relayFirstSelect.addEventListener("change", () => {
    void applyModeratorChangeForCurrentThread(els.relayFirstSelect.value);
  });

  els.stopBannerModeratorSelect.addEventListener("change", () => {
    void applyModeratorChangeForCurrentThread(els.stopBannerModeratorSelect.value);
  });

  els.btnResumeWithModerator.addEventListener("click", async () => {
    const nextModId = els.stopBannerModeratorSelect.value || els.relayFirstSelect.value;
    if (!nextModId || els.btnResumeWithModerator.disabled) return;
    const ok = await applyModeratorChangeForCurrentThread(nextModId);
    if (!ok) return;
    await startRelayForCurrentThread();
  });

  els.relayMaxRounds.addEventListener("input", () => {
    syncCreateThreadActionUi();
  });

  els.relayMaxRounds.addEventListener("change", () => {
    els.relayMaxRounds.value = String(clampRelayMaxRounds(els.relayMaxRounds.value));
    syncCreateThreadActionUi();
  });

  const syncPrefetchCheckboxState = () => {
    const waitEnabled = els.relayWaitSpeechCheckbox.checked;
    els.relayPrefetchCheckbox.disabled = !waitEnabled;
    els.relayPrefetchLabel.style.opacity = waitEnabled ? "1" : "0.5";
  };
  els.relayWaitSpeechCheckbox.addEventListener("change", syncPrefetchCheckboxState);
  syncPrefetchCheckboxState();

  els.joinToastStack.addEventListener("click", async (ev) => {
    const target = ev.target as HTMLElement;
    const expandPid = target.dataset.toastExpand;
    if (expandPid) {
      const item = state.joinToasts.find((t) => t.participant_id === expandPid);
      if (item) {
        item.collapsed = false;
        item.interacted = true;
        if (item.collapseTimer !== null) {
          window.clearTimeout(item.collapseTimer);
          item.collapseTimer = null;
        }
        renderJoinToasts();
      }
      return;
    }

    const dismissPid = target.dataset.toastDismiss;
    if (dismissPid) {
      const item = state.joinToasts.find((t) => t.participant_id === dismissPid);
      if (item) {
        recordApprovalDismissal(
          state.dismissedApprovals,
          item.participant_id,
          item.display_name,
          Date.now(),
          APPROVAL_DISMISS_COOLDOWN_MS,
        );
      }
      if (state.pendingApproval?.participant_id === dismissPid) {
        state.pendingApproval = null;
      }
      removeJoinToast(dismissPid);
      return;
    }

    const preset = target.dataset.toastPreset as "full" | "observer" | undefined;
    const presetPid = target.dataset.toastPid;
    if (preset && presetPid) {
      const item = state.joinToasts.find((t) => t.participant_id === presetPid);
      const perms = buildJoinPresetPermissions(preset);
      try {
        await applyPermissionUpdate(presetPid, perms);
        if (state.pendingApproval?.participant_id === presetPid) {
          state.pendingApproval = null;
        }
        removeJoinToast(presetPid);
        const label = preset === "full" ? "フル参加（参照・投稿・リレー・声）" : "見学のみ（参照）";
        showNotice(`「${item?.display_name ?? presetPid}」を ${label} で確定しました`);
      } catch (err) {
        showNotice(`権限設定エラー: ${String(err)}`);
      }
      return;
    }

    const customPid = target.dataset.toastApplyCustom;
    if (customPid) {
      const item = state.joinToasts.find((t) => t.participant_id === customPid);
      if (!item) return;
      try {
        await applyPermissionUpdate(customPid, item.customPerms);
        if (state.pendingApproval?.participant_id === customPid) {
          state.pendingApproval = null;
        }
        removeJoinToast(customPid);
        showNotice(`「${item.display_name}」の詳細権限を確定しました`);
      } catch (err) {
        showNotice(`権限設定エラー: ${String(err)}`);
      }
      return;
    }

    const detailsEl = target.closest<HTMLDetailsElement>("[data-toast-details]");
    if (detailsEl?.dataset.toastDetails) {
      const item = state.joinToasts.find((t) => t.participant_id === detailsEl.dataset.toastDetails);
      if (item) {
        item.interacted = true;
        if (item.collapseTimer !== null) {
          window.clearTimeout(item.collapseTimer);
          item.collapseTimer = null;
        }
      }
    }
  });

  els.joinToastStack.addEventListener("change", (ev) => {
    const target = ev.target as HTMLInputElement;
    const perm = target.dataset.toastPerm as keyof ParticipantPermissions | undefined;
    const pid = target.dataset.toastPid;
    if (!perm || !pid) return;
    const item = state.joinToasts.find((t) => t.participant_id === pid);
    if (!item) return;
    item.interacted = true;
    if (item.collapseTimer !== null) {
      window.clearTimeout(item.collapseTimer);
      item.collapseTimer = null;
    }
    item.customPerms[perm] = target.checked;
  });

  els.btnBackToLobby.addEventListener("click", () => {
    void enterLobby();
  });

  els.btnBackToLobbyBanner.addEventListener("click", () => {
    void enterLobby();
  });

  els.btnReturnRunningThread.addEventListener("click", () => {
    const runningTid = state.relayStatus.thread_id;
    if (runningTid) {
      void selectThread(runningTid);
    }
  });

  els.btnStartRelay.addEventListener("click", () => {
    void startRelayForCurrentThread();
  });

  els.btnOpenThreadHistory.addEventListener("click", () => {
    openDiaryModal("threads");
  });

  els.btnRefreshThreads.addEventListener("click", () => {
    void refreshThreads();
  });

  els.speechGlobalToggle.addEventListener("change", () => {
    state.speechConfig.enabled = els.speechGlobalToggle.checked;
    void invoke("update_speech_config", { config: state.speechConfig });
  });

  els.btnToggleHumanJoin.addEventListener("click", async () => {
    const currentlyJoined = state.participants.some(
      (p) => p.participant_id === HUMAN_HOST_PARTICIPANT_ID,
    );
    try {
      await invoke("set_human_participation", {
        joined: !currentlyJoined,
        displayName: HUMAN_HOST_DISPLAY_NAME,
      });
      showNotice(
        !currentlyJoined
          ? "🙋 あなた（司会・参加者）が舞台に参加しました"
          : "👋 あなたは舞台から離席しました",
      );
    } catch (err) {
      showNotice(`参加切替エラー: ${String(err)}`);
    }
  });

  els.humanTargetChips.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-human-target]");
    if (!btn) return;
    const raw = btn.dataset.humanTarget ?? "";
    state.humanSelectedTargetId = raw || null;
    renderHumanTurnBar();
  });

  els.btnHumanPass.addEventListener("click", async () => {
    const turnId = state.relayStatus.human_turn_id;
    if (!turnId || !state.relayStatus.human_turn_active) return;
    try {
      // 下書き（els.postBodyInput.value）をそのまま残して順番だけ返す（Codex 助言反映）
      await invoke("submit_human_turn_reply", {
        payload: {
          turn_id: turnId,
          body: "",
          action: "pass",
          next_speaker: state.humanSelectedTargetId,
        },
      });
      showNotice("⏭ 今回のターンをパスしました（下書きは保持されています）");
    } catch (err) {
      showNotice(`パス送信エラー: ${String(err)}`);
    }
  });

  els.btnHumanClose.addEventListener("click", async () => {
    const turnId = state.relayStatus.human_turn_id;
    if (!turnId || !state.relayStatus.human_turn_active || !state.relayStatus.human_turn_is_moderator) {
      return;
    }
    const body =
      els.postBodyInput.value.trim() || "議論が出揃ったので、このあたりで閉会します。";
    els.postBodyInput.value = "";
    autoResizePostInput();
    try {
      await invoke("submit_human_turn_reply", {
        payload: {
          turn_id: turnId,
          body,
          action: "close",
          next_speaker: null,
        },
      });
    } catch (err) {
      showNotice(`閉会エラー: ${String(err)}`);
    }
  });

  els.postBodyInput.addEventListener("input", () => {
    autoResizePostInput();
  });

  els.postBodyInput.addEventListener("keydown", (ev) => {
    // 通常の Enter は改行、Ctrl+Enter / Cmd+Enter で送信
    if ((ev.ctrlKey || ev.metaKey) && ev.key === "Enter") {
      ev.preventDefault();
      els.postForm.requestSubmit();
    }
  });

  els.participantList.addEventListener("change", (ev) => {
    const target = ev.target as HTMLInputElement;
    const pid = target.dataset.participantId;
    const field = target.dataset.permField as keyof ParticipantPermissions | undefined;
    if (!pid || !field) return;

    if (field === "tts_enabled") {
      state.speechConfig.participants[pid] = target.checked;
      void invoke("update_speech_config", { config: state.speechConfig });
    }
    void applyPermissionUpdate(pid, { [field]: target.checked });
  });

  els.simulateTtsFail.addEventListener("change", () => {
    speechPlayer.setSimulateNextFailure(els.simulateTtsFail.checked);
  });

  els.postForm.addEventListener("submit", async (ev) => {
    ev.preventDefault();
    if (!state.currentThread) return;
    const body = els.postBodyInput.value.trim();
    if (!body) return;

    // 人間のリレーターン待機中は PullTurnHub へ構造化返答（next_speaker チップ指定付き）として送信
    if (state.relayStatus.running && state.relayStatus.human_turn_active && state.relayStatus.human_turn_id) {
      const turnId = state.relayStatus.human_turn_id;
      const isMod = Boolean(state.relayStatus.human_turn_is_moderator);
      const nextSpeaker = state.humanSelectedTargetId;
      els.postBodyInput.value = "";
      autoResizePostInput();
      try {
        await invoke("submit_human_turn_reply", {
          payload: {
            turn_id: turnId,
            body,
            action: isMod || nextSpeaker ? "continue" : null,
            next_speaker: nextSpeaker,
          },
        });
      } catch (err) {
        els.postBodyInput.value = body;
        autoResizePostInput();
        showNotice(`発言送信エラー: ${String(err)}`);
      }
      return;
    }

    const speakerId = state.demoMode
      ? els.speakerSelect.value || HUMAN_HOST_PARTICIPANT_ID
      : HUMAN_HOST_PARTICIPANT_ID;

    els.postBodyInput.value = "";
    autoResizePostInput();
    try {
      await invoke<PostRecord>("submit_post", {
        payload: {
          thread_id: state.currentThread.meta.thread_id,
          speaker_id: speakerId,
          body,
          mentions: [],
        },
      });
      if (els.simulateTtsFail.checked) {
        els.simulateTtsFail.checked = false;
      }
    } catch (err) {
      showNotice(`投稿エラー: ${String(err)}`);
    }
  });

  els.btnDemoDialogue.addEventListener("click", async () => {
    if (!state.currentThread) return;
    if (state.replay.active) exitReplayMode();
    showNotice(null);
    try {
      await invoke("start_demo_dialogue", {
        threadId: state.currentThread.meta.thread_id,
        topic: state.currentThread.meta.topic,
      });
    } catch (err) {
      showNotice(String(err));
    }
  });

  els.btnReplayToggle.addEventListener("click", () => {
    void openRecordingReplayModal();
  });

  els.btnCloseRecordingReplay.addEventListener("click", () => {
    closeRecordingReplayModal();
  });

  els.recordingReplayModal.addEventListener("click", (ev) => {
    if (ev.target === els.recordingReplayModal) {
      closeRecordingReplayModal();
    }
  });

  els.recordingReplaySelect.addEventListener("change", () => {
    selectReplayRecordingItem(els.recordingReplaySelect.value);
  });

  els.btnOpenRecordingExternal.addEventListener("click", async () => {
    if (!state.activeReplayRecordingId) return;
    els.recordingReplayVideo.pause();
    try {
      await invoke("open_stage_recording_in_player", {
        recordingId: state.activeReplayRecordingId,
      });
    } catch (err) {
      showNotice(`外部アプリで再生できませんでした: ${String(err)}`);
    }
  });

  els.btnRevealRecordingModal.addEventListener("click", async () => {
    const item = state.threadRecordings.find((r) => r.recording_id === state.activeReplayRecordingId);
    if (!item) return;
    try {
      await invoke("reveal_stage_recording_in_folder", { filePath: item.file_path });
    } catch (err) {
      showNotice(`フォルダを開けませんでした: ${String(err)}`);
    }
  });

  els.btnExportHtml.addEventListener("click", () => {
    void exportCurrentThreadHtml();
  });

  els.btnOpenDiary.addEventListener("click", () => {
    openDiaryModal();
  });

  els.btnCloseDiary.addEventListener("click", () => {
    closeDiaryModal();
  });

  els.btnOpenSettings.addEventListener("click", () => {
    openSettingsModal();
  });
  els.btnOpenInviteMini.addEventListener("click", () => {
    openSettingsModal("invite");
  });
  els.btnEmptyInviteAi.addEventListener("click", () => {
    openSettingsModal("invite");
  });
  els.btnCloseSettings.addEventListener("click", () => {
    closeSettingsModal();
  });
  els.settingsModal.addEventListener("click", (ev) => {
    if (ev.target === els.settingsModal) {
      closeSettingsModal();
    }
  });
  els.settingsTabInvite.addEventListener("click", () => setSettingsTab("invite"));
  els.settingsTabVoice.addEventListener("click", () => setSettingsTab("voice"));
  els.settingsTabAdvanced.addEventListener("click", () => setSettingsTab("advanced"));
  els.settingsTabPrompt.addEventListener("click", () => {
    setSettingsTab("prompt");
    showRelayPromptStatus(null);
  });
  els.settingsTabRecording.addEventListener("click", () => {
    setSettingsTab("recording");
    showRecordingPrefsStatus(null);
    void loadRecordingPrefs();
  });
  els.recordingQualityGroup.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-recording-quality]");
    if (!btn) return;
    const q = btn.dataset.recordingQuality as RecordingQualityPreset;
    if (q === "standard" || q === "high" || q === "ultra") {
      renderRecordingQualitySelection(q);
    }
  });
  els.btnPickRecordingDir.addEventListener("click", async () => {
    els.btnPickRecordingDir.disabled = true;
    try {
      const picked = await invoke<string | null>("pick_recording_save_dir");
      if (picked) {
        els.recordingSaveDirInput.value = picked;
        showRecordingPrefsStatus("フォルダを選択しました。「💾 保存」を押すと確定します。");
      }
    } catch (err) {
      showRecordingPrefsStatus(`フォルダ選択に失敗しました: ${String(err)}`, true);
    } finally {
      els.btnPickRecordingDir.disabled = false;
    }
  });
  els.btnOpenRecordingDir.addEventListener("click", async () => {
    try {
      await invoke("open_recording_save_dir");
    } catch (err) {
      showRecordingPrefsStatus(`フォルダを開けませんでした: ${String(err)}`, true);
    }
  });
  els.btnSaveRecordingPrefs.addEventListener("click", () => {
    void saveRecordingPrefs(false);
  });
  els.btnResetRecordingDir.addEventListener("click", () => {
    void saveRecordingPrefs(true);
  });
  els.btnEditRelayPrompt.addEventListener("click", () => {
    showRelayPromptStatus(null);
    openSettingsModal("prompt");
    els.relayPromptTextarea.focus();
  });
  els.relayPromptTextarea.addEventListener("input", () => {
    syncRelayPromptCharCount();
  });
  els.btnSaveRelayPrompt.addEventListener("click", () => {
    void saveRelayPromptPrefs(false);
  });
  els.btnResetRelayPrompt.addEventListener("click", () => {
    void saveRelayPromptPrefs(true);
  });
  els.btnPendingApprovalsBadge.addEventListener("click", () => {
    if (state.pendingApproval) {
      els.approvalBanner.scrollIntoView({ behavior: "smooth", block: "nearest" });
      els.btnApprovePost.focus();
      return;
    }
    if (state.pendingCapApproval) {
      els.capApprovalBanner.scrollIntoView({ behavior: "smooth", block: "nearest" });
      els.capApprovalToken.focus();
      return;
    }
    const firstPending = els.participantList.querySelector<HTMLElement>(".perm-badge.pending");
    if (firstPending) {
      firstPending.scrollIntoView({ behavior: "smooth", block: "center" });
    }
  });

  els.btnCloseStoppedThread.addEventListener("click", async () => {
    const threadId = state.currentThread?.meta.thread_id ?? null;
    if (!threadId || els.btnCloseStoppedThread.disabled) return;
    els.btnCloseStoppedThread.disabled = true;
    try {
      const stopped = await invoke<NonNullable<typeof state.currentThread>["stopped"]>(
        "close_stopped_thread",
        { threadId }
      );
      if (state.currentThread && state.currentThread.meta.thread_id === threadId) {
        state.currentThread.stopped = stopped ?? null;
      }
      renderStopBanner();
      renderStageLocationPlate();
      showNotice("会議を閉会しました。");
      await refreshThreads();
    } catch (err) {
      showNotice(`閉会できませんでした: ${String(err)}`);
    } finally {
      els.btnCloseStoppedThread.disabled = false;
    }
  });

  els.btnBulkLeaveSidebar.addEventListener("click", () => {
    state.bulkLeaveConfirmSource =
      state.bulkLeaveConfirmSource === "sidebar" ? null : "sidebar";
    renderBulkLeaveControls();
  });
  els.btnBulkLeaveCancelSidebar.addEventListener("click", () => {
    state.bulkLeaveConfirmSource = null;
    renderBulkLeaveControls();
  });
  els.btnBulkLeaveConfirmSidebar.addEventListener("click", () => {
    void executeBulkLeaveParticipants();
  });

  els.btnBulkLeaveBanner.addEventListener("click", () => {
    state.bulkLeaveConfirmSource =
      state.bulkLeaveConfirmSource === "banner" ? null : "banner";
    renderBulkLeaveControls();
  });
  els.btnBulkLeaveCancelBanner.addEventListener("click", () => {
    state.bulkLeaveConfirmSource = null;
    renderBulkLeaveControls();
  });
  els.btnBulkLeaveConfirmBanner.addEventListener("click", () => {
    void executeBulkLeaveParticipants();
  });

  type PendingDropJoin =
    | {
        mode: "pull";
        display_name: string;
        provider: string;
        endpoint_url: string;
        exchange_code: string;
        expires_in_secs: number;
      }
    | {
        mode: "push";
        participant_id: string;
        display_name: string;
        provider: string;
      };
  let pendingDropJoin: PendingDropJoin | null = null;
  let pendingDropJoinTimer: number | null = null;
  let pushDropSummonSafetyTimer: number | null = null;

  const clearPendingDropJoin = (): void => {
    pendingDropJoin = null;
    if (pendingDropJoinTimer !== null) {
      window.clearTimeout(pendingDropJoinTimer);
      pendingDropJoinTimer = null;
    }
    els.dropJoinBanner.classList.add("hidden");
  };

  els.btnRejectDropJoin.addEventListener("click", () => {
    const req = pendingDropJoin;
    clearPendingDropJoin();
    if (req?.mode === "push") {
      void invoke("kick_participant", {
        participantId: req.participant_id,
        threadId: state.currentThread?.meta.thread_id ?? null,
      }).catch(() => {});
    }
    showNotice("マスコットの D&D 参加をキャンセルしました。");
  });

  let cycloneFollowTimer: number | null = null;
  const stopCycloneFollow = (): void => {
    if (cycloneFollowTimer !== null) {
      window.clearInterval(cycloneFollowTimer);
      cycloneFollowTimer = null;
    }
  };
  const positionCycloneOverActor = (displayName: string, participantId?: string): boolean => {
    if (!els.stageCycloneWrap) return false;
    let actorEl: HTMLElement | null = null;
    if (participantId) {
      actorEl = els.stageGrid.querySelector<HTMLElement>(
        `[data-participant-id="${CSS.escape(participantId)}"]`
      );
    }
    if (!actorEl) {
      const targetP = state.participants.find(
        (p) => p.client_kind === "mascot" && p.display_name === displayName
      ) ?? state.participants.find((p) => p.display_name === displayName);
      if (targetP) {
        actorEl = els.stageGrid.querySelector<HTMLElement>(
          `[data-participant-id="${CSS.escape(targetP.participant_id)}"]`
        );
      }
    }
    if (actorEl) {
      const avatarEl =
        actorEl.querySelector<HTMLElement>(".stage-avatar-shell, .stage-avatar, img") ?? actorEl;
      const r = avatarEl.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) {
        els.stageCycloneWrap.style.left = `${Math.round(r.left + r.width / 2)}px`;
        els.stageCycloneWrap.style.top = `${Math.round(r.top + r.height / 2)}px`;
        els.stageCycloneWrap.classList.add("is-positioned");
        return true;
      }
    }
    return false;
  };



  const applySummonClipToActor = (displayName: string, pct: number, participantId?: string): void => {
    let actorEl: HTMLElement | null = null;
    if (participantId) {
      actorEl = els.stageGrid.querySelector<HTMLElement>(
        `[data-participant-id="${CSS.escape(participantId)}"]`
      );
    }
    if (!actorEl) {
      const targetP = state.participants.find(
        (p) => p.client_kind === "mascot" && p.display_name === displayName
      ) ?? state.participants.find((p) => p.display_name === displayName);
      if (targetP) {
        actorEl = els.stageGrid.querySelector<HTMLElement>(
          `[data-participant-id="${CSS.escape(targetP.participant_id)}"]`
        );
      }
    }
    if (!actorEl) return;
    const avatarEl = actorEl.querySelector<HTMLElement>("img") ?? actorEl;
    if (pct >= 100) {
      avatarEl.classList.remove("stage-actor-summoning");
      avatarEl.style.removeProperty("--summon-clip-top");
      avatarEl.style.removeProperty("opacity");
    } else {
      const clipTop = Math.max(8, Math.min(82, 100 - pct));
      avatarEl.classList.add("stage-actor-summoning");
      avatarEl.style.setProperty("--summon-clip-top", `${clipTop}%`);
    }
  };

  void listen<{ participant_id?: string; display_name?: string; pct?: number; label?: string }>(
    "stage:drop_join_progress",
    (ev) => {
      if (!activeDropSummonName) return;
      const p = ev.payload;
      const pct = Math.max(activeDropSummonPct, Math.min(95, Number(p?.pct || 25)));
      activeDropSummonPct = pct;
      const name = p?.display_name || activeDropSummonName;
      const label = p?.label || "を舞台へお迎えしています…";
      els.stageDropArrivalText.textContent = `✨ ${name}${label} (${pct}%)`;
      positionCycloneOverActor(name, p?.participant_id);
      applySummonClipToActor(name, pct, p?.participant_id);
    }
  );

  const syncDropJoinAcceptButtonState = (): void => {
    const locked = Boolean(activeDropSummonName || activePushDropSummonPid);
    els.btnAcceptDropJoin.disabled = locked;
    els.btnAcceptDropJoin.textContent = locked ? "登場完了待ち…" : "参加させる";
  };

  const finishPushDropSummon = (displayName: string, participantId: string): void => {
    if (pushDropSummonSafetyTimer !== null) {
      window.clearTimeout(pushDropSummonSafetyTimer);
      pushDropSummonSafetyTimer = null;
    }
    if (activePushDropSummonPid !== participantId) {
      syncDropJoinAcceptButtonState();
      return;
    }
    stopCycloneFollow();
    activePushDropSummonPid = null;
    activeDropSummonName = null;
    activeDropSummonPct = 100;
    playedArrivalFxParticipantIds.add(participantId);
    syncDropJoinAcceptButtonState();
    showNotice(`✨ ${displayName} が舞台に参加しました！`);
    positionCycloneOverActor(displayName, participantId);
    applySummonClipToActor(displayName, 100, participantId);
    els.stagePane.classList.remove("is-drop-summoning");
    els.stageDropArrivalFx.classList.remove("is-summoning");
    els.stageDropArrivalFx.classList.add("hidden");
    void els.stageDropArrivalFx.offsetWidth;
    els.stageDropArrivalText.textContent = `✨ ${displayName} が舞台に登場しました！`;
    els.stageDropArrivalFx.classList.remove("hidden");
    window.setTimeout(() => {
      if (!els.stageDropArrivalFx.classList.contains("is-summoning")) {
        els.stageDropArrivalFx.classList.add("hidden");
      }
    }, 2250);
    window.setTimeout(() => {
      positionCycloneOverActor(displayName, participantId);
      applySummonClipToActor(displayName, 100, participantId);
      const actorEl = els.stageGrid.querySelector<HTMLElement>(
        `[data-participant-id="${CSS.escape(participantId)}"]`,
      );
      if (actorEl) {
        actorEl.classList.remove("stage-actor-drop-enter");
        void actorEl.offsetWidth;
        actorEl.classList.add("stage-actor-drop-enter");
        window.setTimeout(() => actorEl.classList.remove("stage-actor-drop-enter"), 1200);
      }
    }, 120);
  };

  completePushDropSummonFn = (p: Participant) => {
    if (activePushDropSummonPid !== p.participant_id) return;
    const elapsed = Date.now() - activePushDropSummonStartedAt;
    const minFxMs = 900;
    if (elapsed < minFxMs) {
      if (pushDropSummonSafetyTimer !== null) {
        window.clearTimeout(pushDropSummonSafetyTimer);
      }
      pushDropSummonSafetyTimer = window.setTimeout(() => {
        finishPushDropSummon(p.display_name, p.participant_id);
      }, minFxMs - elapsed);
      return;
    }
    finishPushDropSummon(p.display_name, p.participant_id);
  };

  showPushDropJoinBannerFn = (p: Participant) => {
    els.stageDropHoverOverlay.classList.add("hidden");
    clearPendingDropJoin();
    pendingDropJoin = {
      mode: "push",
      participant_id: p.participant_id,
      display_name: p.display_name,
      provider: p.owner_label || "mascot",
    };
    els.dropJoinBannerText.textContent = `🎭 マスコット「${p.display_name}」が D&D 参加しました。舞台に迎えますか？`;
    syncDropJoinAcceptButtonState();
    els.dropJoinBanner.classList.remove("hidden");
    pendingDropJoinTimer = window.setTimeout(() => {
      if (
        pendingDropJoin?.mode === "push" &&
        pendingDropJoin.participant_id === p.participant_id
      ) {
        clearPendingDropJoin();
      }
    }, 60_000);
  };

  cancelPushDropJoinBannerIfPidFn = (participantId: string) => {
    if (
      pendingDropJoin?.mode === "push" &&
      pendingDropJoin.participant_id === participantId
    ) {
      clearPendingDropJoin();
    }
    if (activePushDropSummonPid === participantId) {
      if (pushDropSummonSafetyTimer !== null) {
        window.clearTimeout(pushDropSummonSafetyTimer);
        pushDropSummonSafetyTimer = null;
      }
      stopCycloneFollow();
      const prevName = activeDropSummonName;
      activePushDropSummonPid = null;
      activeDropSummonName = null;
      activeDropSummonPct = 0;
      if (prevName) {
        applySummonClipToActor(prevName, 100, participantId);
      }
      els.stagePane.classList.remove("is-drop-summoning");
      els.stageDropArrivalFx.classList.remove("is-summoning");
      els.stageDropArrivalFx.classList.add("hidden");
    }
    syncDropJoinAcceptButtonState();
  };

  els.btnAcceptDropJoin.addEventListener("click", async () => {
    const req = pendingDropJoin;
    if (!req || els.btnAcceptDropJoin.disabled || activeDropSummonName || activePushDropSummonPid) {
      return;
    }
    // 1. 押下と同時に確認バナーを即座に閉じる
    clearPendingDropJoin();
    // Issue #57: 閉会済みスレッド閲覧中など、現在の舞台に表示されない Push D&D では
    // 空振りサイクロンや演出済みフラグの消費を避け、会場入室承認のみ実行する
    if (req.mode === "push" && !isParticipantInCurrentThread(req.participant_id)) {
      try {
        await applyPermissionUpdate(req.participant_id, {
          can_post: true,
          can_relay: true,
          tts_enabled: true,
        });
        showNotice(
          `✨ ${req.display_name} が会場に入室しました（🏛 会場ロビー または「＋ 登壇」で舞台へ登場します）`,
        );
      } catch (err) {
        showNotice(`D&D 参加の承認に失敗しました: ${String(err)}`);
      }
      return;
    }
    // 裏の空ステージ案内を隠す（竜巻は正位置確定後に表示）
    stopCycloneFollow();
    if (pushDropSummonSafetyTimer !== null) {
      window.clearTimeout(pushDropSummonSafetyTimer);
      pushDropSummonSafetyTimer = null;
    }
    activeDropSummonName = req.display_name;
    activeDropSummonPct = 18;
    if (req.mode === "push") {
      activePushDropSummonPid = req.participant_id;
      activePushDropSummonStartedAt = Date.now();
    }
    syncDropJoinAcceptButtonState();
    els.stagePane.classList.add("is-drop-summoning");
    els.stageCycloneWrap?.classList.remove("is-positioned");
    els.stageDropArrivalFx.classList.remove("hidden");
    els.stageDropArrivalFx.classList.add("is-summoning");
    els.stageDropArrivalText.textContent =
      req.mode === "push"
        ? `✨ ${req.display_name} を舞台へ転送しています… (18%)`
        : `✨ ${req.display_name} と接続しています… (18%)`;
    positionCycloneOverActor(
      req.display_name,
      req.mode === "push" ? req.participant_id : undefined,
    );
    cycloneFollowTimer = window.setInterval(() => {
      const pid = req.mode === "push" ? req.participant_id : undefined;
      positionCycloneOverActor(req.display_name, pid);
      // 読み込み待機中もじわっと進捗を伸ばして下から少しずつ実体化する体感を演出
      if (activeDropSummonPct < 86) {
        activeDropSummonPct = Math.min(86, activeDropSummonPct + 2);
      }
      if (req.mode === "push") {
        els.stageDropArrivalText.textContent = `✨ ${req.display_name} を舞台へ転送しています… (${activeDropSummonPct}%)`;
      }
      applySummonClipToActor(req.display_name, activeDropSummonPct, pid);
    }, 120);

    if (req.mode === "push") {
      try {
        await applyPermissionUpdate(req.participant_id, {
          can_post: true,
          can_relay: true,
          tts_enabled: true,
        });
        if (activePushDropSummonPid !== req.participant_id) {
          syncDropJoinAcceptButtonState();
          return;
        }
        const existing = state.participants.find(
          (p) => p.participant_id === req.participant_id,
        );
        const existingRev = existing?.manifest.avatar_revision ?? null;
        const cachedEntry = state.avatarSprites.get(req.participant_id);
        const hasFullSprites =
          (Boolean(existing?.manifest.has_avatar_sprites) && !isJoinPreviewRev(existingRev)) ||
          (Boolean(cachedEntry) && !isJoinPreviewRev(cachedEntry!.revision));
        if (hasFullSprites) {
          // 既に正式立ち絵セットがキャッシュ済みなら短い演出後に 100% 実体化で完了
          const remain = Math.max(200, 900 - (Date.now() - activePushDropSummonStartedAt));
          pushDropSummonSafetyTimer = window.setTimeout(() => {
            finishPushDropSummon(req.display_name, req.participant_id);
          }, remain);
        } else {
          // プレビュー表示＋竜巻演出を続けながら正式 18 枚アップロード完了を待機（最大 20 秒）
          pushDropSummonSafetyTimer = window.setTimeout(() => {
            finishPushDropSummon(req.display_name, req.participant_id);
          }, 20_000);
        }
      } catch (err) {
        stopCycloneFollow();
        activePushDropSummonPid = null;
        activeDropSummonName = null;
        activeDropSummonPct = 0;
        applySummonClipToActor(req.display_name, 100, req.participant_id);
        els.stagePane.classList.remove("is-drop-summoning");
        els.stageDropArrivalFx.classList.remove("is-summoning");
        els.stageDropArrivalFx.classList.add("hidden");
        syncDropJoinAcceptButtonState();
        showNotice(`D&D 参加の承認に失敗しました: ${String(err)}`);
      }
      return;
    }

    try {
      const joined = await invoke<{ participant_id?: string; display_name?: string }>(
        "accept_drop_join",
        {
          payload: {
            display_name: req.display_name,
            endpoint_url: req.endpoint_url,
            exchange_code: req.exchange_code,
          },
        }
      );
      stopCycloneFollow();
      activeDropSummonName = null;
      activeDropSummonPct = 100;
      const name = joined?.display_name || req.display_name;
      showNotice(`✨ ${name} が舞台に参加しました！`);
      await refreshThreads();

      // 2. 登場確定：ラッキーの真上で竜巻が弾け、100% 実体化して登場
      positionCycloneOverActor(name, joined?.participant_id);
      applySummonClipToActor(name, 100, joined?.participant_id);
      els.stagePane.classList.remove("is-drop-summoning");
      els.stageDropArrivalFx.classList.remove("is-summoning");
      els.stageDropArrivalFx.classList.add("hidden");
      void els.stageDropArrivalFx.offsetWidth;
      els.stageDropArrivalText.textContent = `✨ ${name} が舞台に登場しました！`;
      els.stageDropArrivalFx.classList.remove("hidden");
      window.setTimeout(() => {
        if (!els.stageDropArrivalFx.classList.contains("is-summoning")) {
          els.stageDropArrivalFx.classList.add("hidden");
        }
      }, 2250);
      if (joined?.participant_id) {
        window.setTimeout(() => {
          positionCycloneOverActor(name, joined.participant_id);
          applySummonClipToActor(name, 100, joined.participant_id);
          const actorEl = els.stageGrid.querySelector<HTMLElement>(
            `[data-participant-id="${CSS.escape(joined.participant_id!)}"]`
          );
          if (actorEl) {
            actorEl.classList.remove("stage-actor-drop-enter");
            void actorEl.offsetWidth;
            actorEl.classList.add("stage-actor-drop-enter");
            window.setTimeout(() => actorEl.classList.remove("stage-actor-drop-enter"), 1200);
          }
        }, 120);
      }
    } catch (err) {
      stopCycloneFollow();
      activeDropSummonName = null;
      activeDropSummonPct = 0;
      applySummonClipToActor(req.display_name, 100);
      els.stagePane.classList.remove("is-drop-summoning");
      els.stageDropArrivalFx.classList.remove("is-summoning");
      els.stageDropArrivalFx.classList.add("hidden");
      showNotice(`ドラッグ参加に失敗しました: ${String(err)}`);
    } finally {
      syncDropJoinAcceptButtonState();
    }
  });

  let dropHoverClearTimer: number | null = null;
  void listen<{ hovering: boolean; display_name: string }>("stage:drop_hover", (ev) => {
    const payload = ev.payload;
    if (dropHoverClearTimer !== null) {
      window.clearTimeout(dropHoverClearTimer);
      dropHoverClearTimer = null;
    }
    if (payload?.hovering) {
      els.stageDropHoverLabel.textContent = `🎭 ここにドロップして「${payload.display_name || "マスコット"}」を参加させる`;
      els.stageDropHoverOverlay.classList.remove("hidden");
      dropHoverClearTimer = window.setTimeout(() => {
        els.stageDropHoverOverlay.classList.add("hidden");
      }, 3000);
    } else {
      els.stageDropHoverOverlay.classList.add("hidden");
    }
  });

  void listen<{
    display_name: string;
    provider: string;
    endpoint_url: string;
    exchange_code: string;
    expires_in_secs: number;
  }>("stage:drop_join_requested", (ev) => {
    els.stageDropHoverOverlay.classList.add("hidden");
    const req = ev.payload;
    if (!req || !req.exchange_code) return;
    clearPendingDropJoin();
    pendingDropJoin = { mode: "pull", ...req };
    els.dropJoinBannerText.textContent = `🎭 マスコット「${req.display_name}」(${req.provider}) が D&D 参加しました。参加させますか？`;
    syncDropJoinAcceptButtonState();
    els.dropJoinBanner.classList.remove("hidden");
    const ttlMs = Math.max(10, Math.min(120, req.expires_in_secs || 60)) * 1000;
    pendingDropJoinTimer = window.setTimeout(() => {
      if (
        pendingDropJoin?.mode === "pull" &&
        pendingDropJoin.exchange_code === req.exchange_code
      ) {
        clearPendingDropJoin();
      }
    }, ttlMs);
  });

  els.diaryModal.addEventListener("click", (ev) => {
    if (ev.target === els.diaryModal) {
      closeDiaryModal();
    }
  });

  els.diaryModeGroup.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-diary-mode]");
    const mode = btn?.dataset.diaryMode as DiaryViewMode | undefined;
    if (!mode || mode === state.diary.mode) return;
    state.diary.mode = mode;
    setDiaryPendingRetract(null);
    syncDiaryModeUi();
    void refreshDiaryPosts();
  });

  els.diaryActorSelect.addEventListener("change", () => {
    state.diary.actorId = els.diaryActorSelect.value;
    setDiaryPendingRetract(null);
    void refreshDiaryPosts();
  });

  els.diaryParticipantSelect.addEventListener("change", () => {
    state.diary.participantFilter = els.diaryParticipantSelect.value;
    void refreshDiaryPosts();
  });

  els.diaryEmotionSelect.addEventListener("change", () => {
    state.diary.emotion = els.diaryEmotionSelect.value;
    void refreshDiaryPosts();
  });

  els.diaryIncludeRetracted.addEventListener("change", () => {
    state.diary.includeRetracted = els.diaryIncludeRetracted.checked;
    void refreshDiaryPosts();
  });

  els.diaryDatePresetGroup.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-diary-date]");
    const preset = btn?.dataset.diaryDate as DiaryDatePreset | undefined;
    if (!preset) return;
    state.diary.datePreset = preset;
    const range = computeDiaryDateRange(preset);
    state.diary.dateFrom = range.dateFrom;
    state.diary.dateTo = range.dateTo;
    syncDiaryModeUi();
    void refreshDiaryPosts();
  });

  const onManualDateChange = () => {
    state.diary.dateFrom = els.diaryDateFrom.value;
    state.diary.dateTo = els.diaryDateTo.value;
    state.diary.datePreset =
      !state.diary.dateFrom && !state.diary.dateTo ? "all" : "custom";
    syncDiaryModeUi();
    void refreshDiaryPosts();
  };
  els.diaryDateFrom.addEventListener("change", onManualDateChange);
  els.diaryDateTo.addEventListener("change", onManualDateChange);

  els.diarySearchInput.addEventListener("input", () => {
    state.diary.keyword = els.diarySearchInput.value;
    if (state.diary.searchTimer !== null) {
      window.clearTimeout(state.diary.searchTimer);
    }
    state.diary.searchTimer = window.setTimeout(() => {
      state.diary.searchTimer = null;
      void refreshDiaryPosts();
    }, 180);
  });

  els.btnDiaryRefresh.addEventListener("click", () => {
    showDiaryNotice(null);
    void refreshDiaryPosts();
  });

  els.btnDiaryRetractCancel.addEventListener("click", () => {
    setDiaryPendingRetract(null);
  });

  els.btnDiaryRetractExecute.addEventListener("click", async () => {
    const target = state.diary.pendingRetract;
    if (!target || !state.stageClient) return;
    els.btnDiaryRetractExecute.disabled = true;
    els.diaryRetractError.classList.add("hidden");
    try {
      await state.stageClient.retractDiaryPost(
        target.thread_id,
        target.post_id,
        state.diary.actorId,
        els.diaryRetractReason.value,
      );
      setDiaryPendingRetract(null);
      showDiaryNotice(
        `#${target.res_no} を論理撤回しました（JSONL 過去行は非破壊・振り返り再生と HTML 書き出しから除外済み）`,
      );
      await refreshDiaryPosts();
    } catch (err) {
      els.diaryRetractError.textContent = String(err);
      els.diaryRetractError.classList.remove("hidden");
    } finally {
      els.btnDiaryRetractExecute.disabled = false;
    }
  });

  els.diaryList.addEventListener("click", async (ev) => {
    const targetEl = ev.target as HTMLElement;
    const retractBtn = targetEl.closest<HTMLButtonElement>("[data-diary-retract-post]");
    if (retractBtn) {
      const tid = retractBtn.dataset.diaryRetractThread;
      const pid = retractBtn.dataset.diaryRetractPost;
      const item = state.diary.lastResponse?.items.find(
        (i) => i.thread_id === tid && i.post_id === pid,
      );
      if (item) {
        setDiaryPendingRetract(item);
      }
      return;
    }
    const jumpBtn = targetEl.closest<HTMLButtonElement>("[data-diary-jump-thread]");
    if (jumpBtn) {
      const tid = jumpBtn.dataset.diaryJumpThread;
      const resNo = Number(jumpBtn.dataset.diaryJumpRes || "0");
      if (!tid) return;
      closeDiaryModal();
      await selectThread(tid);
      if (resNo > 0) {
        const resEl = els.resList.querySelector<HTMLElement>(
          `.res-item[data-res-no="${resNo}"]`,
        );
        resEl?.scrollIntoView({ behavior: "smooth", block: "center" });
      }
    }
  });

  els.btnReplayPlayPause.addEventListener("click", () => {
    const tl = state.replay.timeline;
    if (!state.replay.active || !tl || tl.cues.length === 0) return;
    if (state.replay.playing) {
      state.replay.playing = false;
      stopReplayLoopsOnly();
      updateReplayReadout();
      renderTopbarStatus();
    } else {
      if (state.replay.currentMs >= tl.total_duration_ms) {
        state.replay.currentMs = 0;
      }
      state.replay.playing = true;
      updateReplayReadout();
      renderTopbarStatus();
      if (state.replay.audioEnabled) {
        const idx = Math.max(0, findSeekTargetCueIndex(tl.cues, state.replay.currentMs));
        void runAudioReplayFromCue(idx);
      } else {
        startSilentReplayLoop();
      }
    }
  });

  els.btnReplayStop.addEventListener("click", () => {
    exitReplayMode();
  });

  els.replaySeek.addEventListener("input", () => {
    seekReplayToMs(Number(els.replaySeek.value || 0), false);
  });

  els.replayAudioToggle.addEventListener("change", () => {
    state.replay.audioEnabled = els.replayAudioToggle.checked;
    const tl = state.replay.timeline;
    if (!state.replay.active || !tl) return;
    stopReplayLoopsOnly();
    if (state.replay.playing) {
      if (state.replay.audioEnabled) {
        const idx = Math.max(0, findSeekTargetCueIndex(tl.cues, state.replay.currentMs));
        void runAudioReplayFromCue(idx);
      } else {
        startSilentReplayLoop();
      }
    }
  });

  els.resList.addEventListener("click", (ev) => {
    if (!state.replay.active || !state.replay.timeline) return;
    const target = (ev.target as HTMLElement).closest<HTMLElement>(".res-item");
    const postId = target?.dataset.postId;
    if (!postId) return;
    const cue = state.replay.timeline.cues.find((c) => c.post_id === postId);
    if (!cue) return;
    seekReplayToMs(cue.start_ms, true);
  });

  els.btnLiveRecordToggle.addEventListener("click", () => {
    void toggleManualWindowRecording();
  });

  els.btnImmersiveRecord.addEventListener("click", () => {
    void toggleManualWindowRecording();
  });

  els.btnStop.addEventListener("click", () => {
    void stopStageAction();
  });

  els.btnImmersiveStop.addEventListener("click", () => {
    void stopStageAction();
  });

  els.btnToggleEdit.addEventListener("click", () => {
    setEditMode(!state.editMode);
  });

  els.btnImmersiveEdit.addEventListener("click", () => {
    setEditMode(!state.editMode);
  });

  els.btnToggleLog.addEventListener("click", () => {
    setLogDrawerOpen(!state.logDrawer.open);
  });

  els.btnCloseLog.addEventListener("click", () => {
    setLogDrawerOpen(false);
  });

  els.btnImmersiveLog.addEventListener("click", () => {
    setLogDrawerOpen(!state.logDrawer.open);
  });

  els.btnToggleImmersive.addEventListener("click", () => {
    setImmersiveMode(!state.immersiveMode, false);
  });

  els.btnImmersiveExit.addEventListener("click", () => {
    setImmersiveMode(false, false);
  });

  bindSceneEditEvents();
  bindLogFollow();

  window.addEventListener("resize", () => {
    if (state.resizeTimer !== null) {
      window.clearTimeout(state.resizeTimer);
    }
    state.resizeTimer = window.setTimeout(() => {
      state.resizeTimer = null;
      syncLogDrawerLayout();
    }, 120);
  });

  window.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape") {
      if (state.recordingReplayModalOpen) {
        ev.preventDefault();
        closeRecordingReplayModal();
        return;
      }
      if (state.settingsModalOpen) {
        ev.preventDefault();
        closeSettingsModal();
        return;
      }
      if (state.diary.open) {
        ev.preventDefault();
        closeDiaryModal();
        return;
      }
      if (state.immersiveMode) {
        ev.preventDefault();
        setImmersiveMode(false, false);
      }
    }
  });

  window.addEventListener("beforeunload", () => {
    if (stageRecorder.isRecording()) {
      void stageRecorder.stopAndSave(true);
    }
    releaseStageBgVideo();
    state.stageClient?.dispose();
  });
}

function bindSceneEditEvents(): void {
  els.sceneBgList.addEventListener("click", async (ev) => {
    const delBtn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-delete-bg-id]");
    if (delBtn) {
      ev.stopPropagation();
      if (state.replay.active) {
        showSceneEditError("振り返り再生中は背景の削除はできません");
        return;
      }
      const delId = delBtn.dataset.deleteBgId || "";
      const delLabel = delBtn.dataset.deleteBgLabel || delId;
      if (!delId || (!state.stageClient && !reader?.scene)) return;
      if (!window.confirm(`ユーザー背景「${delLabel}」を削除しますか？`)) {
        return;
      }
      showSceneEditError(null);
      delBtn.disabled = true;
      try {
        if (reader?.scene) {
          await reader.scene.deleteBackground(delId);
        } else if (state.stageClient) {
          await state.stageClient.deleteUserBackground(delId);
        }
        state.backgrounds = state.backgrounds.filter((b) => b.background_id !== delId);
        renderSceneBgList();
        if (state.liveScene.background_id === delId) {
          const fallbackBg = state.currentThread ? DEFAULT_SCENE_STATE : DEFAULT_LOBBY_SCENE_STATE;
          updateLiveScene(
            {
              background_kind: fallbackBg.background_kind,
              background_id: fallbackBg.background_id,
            },
            { restoreSavedForBgSwitch: true, persistSceneLayout: false },
          );
        }
        showNotice(`🗑 ユーザー背景「${delLabel}」を削除しました`);
      } catch (err) {
        showSceneEditError(`背景の削除に失敗しました: ${String(err)}`);
      }
      return;
    }

    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>(".bg-chip");
    if (!btn) return;
    const bgKind = btn.dataset.bgKind as SceneState["background_kind"] | undefined;
    const bgId = btn.dataset.bgId;
    if (!bgKind || !bgId) return;
    updateLiveScene(
      { background_kind: bgKind, background_id: bgId },
      { restoreSavedForBgSwitch: true, persistSceneLayout: false },
    );
  });

  els.btnSceneBgUpload.addEventListener("click", () => {
    if (state.replay.active) {
      showSceneEditError("振り返り再生中は背景の追加はできません");
      return;
    }
    els.sceneBgUploadInput.value = "";
    els.sceneBgUploadInput.click();
  });

  els.sceneBgUploadInput.addEventListener("change", async () => {
    const file = els.sceneBgUploadInput.files?.[0];
    if (!file) return;
    showSceneEditError(null);
    if (!state.stageClient && !reader?.scene) {
      showSceneEditError("ローカル HTTP API へ未接続のため背景をアップロードできません");
      return;
    }
    els.btnSceneBgUpload.disabled = true;
    try {
      const uploaded = reader?.scene
        ? await reader.scene.uploadImage(file)
        : await state.stageClient!.uploadBackground(file);
      state.backgrounds = reader?.scene
        ? await reader.scene.listBackgrounds()
        : await state.stageClient!.listBackgrounds();
      renderSceneBgList();
      updateLiveScene(
        {
          background_kind: "user",
          background_id: uploaded.background_id,
        },
        { restoreSavedForBgSwitch: true },
      );
    } catch (err) {
      showSceneEditError(err instanceof Error ? err.message : String(err));
    } finally {
      els.btnSceneBgUpload.disabled = false;
    }
  });

  els.btnSceneBgVideo.addEventListener("click", () => {
    if (state.replay.active) {
      showSceneEditError("振り返り再生中は背景動画の追加はできません");
      return;
    }
    els.sceneBgVideoInput.value = "";
    els.sceneBgVideoInput.click();
  });

  els.sceneBgVideoInput.addEventListener("change", async () => {
    const file = els.sceneBgVideoInput.files?.[0];
    if (!file) return;
    showSceneEditError(null);
    if (!state.stageClient && !reader?.scene) {
      showSceneEditError("ローカル HTTP API へ未接続のため背景動画をアップロードできません");
      return;
    }
    els.btnSceneBgVideo.disabled = true;
    try {
      const meta = await probeVideoPlayability(file);
      const uploaded = reader?.scene
        ? await reader.scene.uploadVideo(file, meta)
        : await state.stageClient!.uploadVideoBackground(file, meta);
      state.backgrounds = reader?.scene
        ? await reader.scene.listBackgrounds()
        : await state.stageClient!.listBackgrounds();
      renderSceneBgList();
      updateLiveScene(
        {
          background_kind: "user_video",
          background_id: uploaded.background_id,
        },
        { restoreSavedForBgSwitch: true },
      );
    } catch (err) {
      showSceneEditError(err instanceof Error ? err.message : String(err));
    } finally {
      els.btnSceneBgVideo.disabled = false;
    }
  });

  els.sceneDimGroup.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-dim-override]");
    const override = btn?.dataset.dimOverride as DimOverride | undefined;
    if (!override) return;
    updateLiveScene({ dim_override: override });
  });

  els.sceneBlurGroup.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-blur-override]");
    const override = btn?.dataset.blurOverride as BlurOverride | undefined;
    if (!override) return;
    updateLiveScene({ blur_override: override });
  });

  els.sceneSpeechGroup.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-speech-mode]");
    const mode = btn?.dataset.speechMode as SpeechDisplayMode | undefined;
    if (!mode) return;
    updateLiveScene({ speech_display_mode: mode });
  });

  els.sceneLayoutGroup.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-layout-preset]");
    const preset = btn?.dataset.layoutPreset as CastLayoutPreset | undefined;
    if (!preset) return;
    if (preset === "custom") {
      updateLiveScene({
        layout_preset: "custom",
        cast_placements: getCurrentResolvedCastPlacements(),
      });
    } else {
      updateLiveScene({
        layout_preset: preset,
        cast_placements: [],
      });
    }
  });

  els.sceneGridToggle.addEventListener("change", () => {
    state.gridVisible = els.sceneGridToggle.checked;
    els.stageGridOverlay.classList.toggle("hidden", !(state.editMode && state.gridVisible));
  });

  els.sceneSnapToggle.addEventListener("change", () => {
    state.snapEnabled = els.sceneSnapToggle.checked;
  });

  els.btnAlignHorizontal.addEventListener("click", () => applyCastAlignment("horizontal"));
  els.btnAlignDistribute.addEventListener("click", () => applyCastAlignment("distribute"));
  els.btnAlignScale.addEventListener("click", () => applyCastAlignment("uniform_scale"));

  els.btnCastScaleDown.addEventListener("click", () =>
    mutateSelectedCast((p) => ({ ...p, scale: p.scale - 0.1 })),
  );
  els.btnCastScaleReset.addEventListener("click", () =>
    mutateSelectedCast((p) => ({ ...p, scale: 1.0 })),
  );
  els.btnCastScaleUp.addEventListener("click", () =>
    mutateSelectedCast((p) => ({ ...p, scale: p.scale + 0.1 })),
  );
  els.btnCastZDown.addEventListener("click", () =>
    mutateSelectedCast((p) => ({ ...p, z_index: p.z_index - 1 })),
  );
  els.btnCastZUp.addEventListener("click", () =>
    mutateSelectedCast((p) => ({ ...p, z_index: p.z_index + 1 })),
  );

  els.castDisplayModeGroup.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-cast-display-mode]");
    if (!btn || btn.disabled) return;
    const mode = btn.dataset.castDisplayMode as CastDisplayMode | undefined;
    if (!mode) return;
    mutateSelectedCastDisplayMode(mode);
  });

  els.sceneLogModeGroup.addEventListener("click", (ev) => {
    const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-log-mode]");
    const mode = btn?.dataset.logMode as LogPanelMode | undefined;
    if (!mode) return;
    const nextDock =
      mode === "dock_bottom"
        ? clamp(state.liveScene.log_layout.dock_size, 170, 480)
        : clamp(state.liveScene.log_layout.dock_size, 260, 640);
    updateLiveScene({
      log_layout: clampLogPanelLayout({
        ...state.liveScene.log_layout,
        mode,
        open: true,
        dock_size: nextDock,
      }),
    });
  });

  els.btnSceneReset.addEventListener("click", async () => {
    if (state.replay.active) return;
    if (reader?.scene) {
      if (state.scenePersistTimer !== null) {
        window.clearTimeout(state.scenePersistTimer);
        state.scenePersistTimer = null;
      }
      const next = await reader.scene.resetScene(state.currentThread?.meta.thread_id ?? null);
      state.liveScene = normalizeSceneState(next);
      void applySceneVisual(state.liveScene);
      return;
    }
    const key = sceneKeyFromState(state.liveScene);
    delete state.savedSceneLayouts[key];
    if (state.stageClient) {
      await state.stageClient.deleteSceneLayout(key).catch(() => {});
    }
    updateLiveScene(
      {
        dim_override: "auto",
        blur_override: "off",
        layout_preset: "auto_even",
        cast_placements: [],
        log_layout: { ...DEFAULT_LOG_PANEL_LAYOUT },
      },
      { persistSceneLayout: false },
    );
  });

  // 住人カードの編集モード限定ドラッグ移動 & 右下リサイズハンドル拡大縮小
  els.stageGrid.addEventListener("pointerdown", (ev) => {
    if (!state.editMode || state.replay.active) return;
    if (document.body.classList.contains("web-compact") || document.body.classList.contains("web-coarse-edit")) return;
    if (ev.button !== 0) return;
    const target = ev.target as HTMLElement;
    const card = target.closest<HTMLElement>(".stage-card");
    if (!card) return;
    const pid = card.dataset.participantId;
    if (!pid) return;

    ev.preventDefault();
    state.selectedCastId = pid;
    const basePlacements = getCurrentResolvedCastPlacements();
    const startItem = basePlacements.find((p) => p.participant_id === pid);
    if (!startItem) return;
    applyCastPlacementsToDom();

    const isResize = Boolean(target.closest(".card-resize-handle"));
    const gridRect = els.stageGrid.getBoundingClientRect();
    if (gridRect.width <= 0 || gridRect.height <= 0) return;

    const startClientX = ev.clientX;
    const startClientY = ev.clientY;
    let latest = { ...startItem };
    let moved = false;
    card.classList.add("is-dragging");
    card.setPointerCapture(ev.pointerId);

    const onMove = (moveEv: PointerEvent) => {
      const dx = moveEv.clientX - startClientX;
      const dy = moveEv.clientY - startClientY;
      if (!moved && Math.hypot(dx, dy) < 3) return;
      moved = true;

      if (isResize) {
        const delta = (dx + dy) / 220;
        const rawScale = clamp(startItem.scale + delta, 0.65, 1.8);
        latest = clampCastPlacement({
          ...startItem,
          scale: state.snapEnabled ? snapPctToGrid(rawScale, 0.05) : rawScale,
        });
      } else {
        let nextX = startItem.x_pct + dx / gridRect.width;
        let nextY = startItem.y_pct + dy / gridRect.height;
        if (state.snapEnabled) {
          nextX = snapPctToGrid(nextX, 0.05);
          nextY = snapPctToGrid(nextY, 0.05);
        }
        latest = clampCastPlacement({
          ...startItem,
          x_pct: nextX,
          y_pct: nextY,
        });
      }
      card.style.setProperty("--cast-x", String(latest.x_pct));
      card.style.setProperty("--cast-y", String(latest.y_pct));
      card.style.setProperty("--cast-scale", String(latest.scale));
      els.selectedCastName.textContent = `選択: ${latest.display_name_hint ?? pid} (${Math.round(latest.scale * 100)}% / Z:${latest.z_index})`;
    };

    const onEnd = () => {
      card.classList.remove("is-dragging");
      card.removeEventListener("pointermove", onMove);
      card.removeEventListener("pointerup", onEnd);
      card.removeEventListener("pointercancel", onEnd);
      if (moved) {
        const nextList = basePlacements.map((p) =>
          p.participant_id === pid ? latest : p,
        );
        updateLiveScene({
          layout_preset: "custom",
          cast_placements: nextList,
        });
      }
    };

    card.addEventListener("pointermove", onMove);
    card.addEventListener("pointerup", onEnd);
    card.addEventListener("pointercancel", onEnd);
  });

  // ログドッキング幅／高さリサイズ（通常時・編集時ともに操作可・Muse合意）
  els.logDockResizer.addEventListener("pointerdown", (ev) => {
    if (state.replay.active) return;
    if (document.body.classList.contains("web-compact") || document.body.classList.contains("web-coarse-edit")) return;
    if (ev.button !== 0) return;
    const mode = state.liveScene.log_layout.mode;
    if (mode === "floating") return;
    ev.preventDefault();

    const effectiveBottom =
      mode === "dock_bottom" || state.logDrawer.placement === "bottom";
    const startX = ev.clientX;
    const startY = ev.clientY;
    const startSize = state.liveScene.log_layout.dock_size;
    let currentSize = startSize;
    let moved = false;
    els.logDockResizer.classList.add("is-dragging");
    els.logDockResizer.setPointerCapture(ev.pointerId);

    const onMove = (moveEv: PointerEvent) => {
      moved = true;
      if (effectiveBottom) {
        currentSize = Math.round(clamp(startSize + (startY - moveEv.clientY), 170, 480));
        els.workspace.style.setProperty("--log-dock-h", `${currentSize}px`);
      } else if (mode === "dock_left") {
        currentSize = Math.round(clamp(startSize + (moveEv.clientX - startX), 260, 640));
        els.workspace.style.setProperty("--log-dock-w", `${currentSize}px`);
      } else {
        currentSize = Math.round(clamp(startSize + (startX - moveEv.clientX), 260, 640));
        els.workspace.style.setProperty("--log-dock-w", `${currentSize}px`);
      }
    };

    const onEnd = () => {
      els.logDockResizer.classList.remove("is-dragging");
      els.logDockResizer.removeEventListener("pointermove", onMove);
      els.logDockResizer.removeEventListener("pointerup", onEnd);
      els.logDockResizer.removeEventListener("pointercancel", onEnd);
      if (moved && currentSize !== startSize) {
        updateLiveScene({
          log_layout: clampLogPanelLayout({
            ...state.liveScene.log_layout,
            dock_size: currentSize,
          }),
        });
      }
    };

    els.logDockResizer.addEventListener("pointermove", onMove);
    els.logDockResizer.addEventListener("pointerup", onEnd);
    els.logDockResizer.addEventListener("pointercancel", onEnd);
  });

  // ログヘッダドラッグによるフローティング移動 & ワークスペース端 64px スナップドッキング（編集モード限定）
  els.logDrawerHead.addEventListener("pointerdown", (ev) => {
    if (!state.editMode || state.replay.active) return;
    if (document.body.classList.contains("web-compact") || document.body.classList.contains("web-coarse-edit")) return;
    if (ev.button !== 0) return;
    if ((ev.target as HTMLElement).closest("button")) return;
    ev.preventDefault();

    const wsRect = els.workspace.getBoundingClientRect();
    const drawerRect = els.logDrawer.getBoundingClientRect();
    if (wsRect.width <= 0 || wsRect.height <= 0) return;

    const offsetX = ev.clientX - drawerRect.left;
    const offsetY = ev.clientY - drawerRect.top;
    const startX = ev.clientX;
    const startY = ev.clientY;
    let dragging = false;
    let dockZone: "dock_left" | "dock_right" | "dock_bottom" | null = null;
    let nextFloat = clampLogPanelLayout({
      ...state.liveScene.log_layout,
      mode: "floating",
      float_w_pct:
        state.liveScene.log_layout.mode === "floating"
          ? state.liveScene.log_layout.float_w_pct
          : round3(clamp(drawerRect.width / wsRect.width, 0.24, 0.55)),
      float_h_pct:
        state.liveScene.log_layout.mode === "floating"
          ? state.liveScene.log_layout.float_h_pct
          : round3(clamp(drawerRect.height / wsRect.height, 0.3, 0.8)),
    });

    els.logDrawerHead.setPointerCapture(ev.pointerId);

    const onMove = (moveEv: PointerEvent) => {
      if (!dragging && Math.hypot(moveEv.clientX - startX, moveEv.clientY - startY) < 6) {
        return;
      }
      dragging = true;
      els.workspace.dataset.logMode = "floating";
      const fx = (moveEv.clientX - offsetX - wsRect.left) / wsRect.width;
      const fy = (moveEv.clientY - offsetY - wsRect.top) / wsRect.height;
      nextFloat = clampLogPanelLayout({
        ...nextFloat,
        mode: "floating",
        float_x_pct: fx,
        float_y_pct: fy,
      });
      els.workspace.style.setProperty("--log-fx", String(nextFloat.float_x_pct));
      els.workspace.style.setProperty("--log-fy", String(nextFloat.float_y_pct));
      els.workspace.style.setProperty("--log-fw", String(nextFloat.float_w_pct));
      els.workspace.style.setProperty("--log-fh", String(nextFloat.float_h_pct));

      dockZone = detectLogDockZone(moveEv.clientX, moveEv.clientY, wsRect, 64);
      if (dockZone) {
        els.dockDropIndicator.dataset.zone = dockZone;
        els.dockDropIndicator.classList.remove("hidden");
      } else {
        els.dockDropIndicator.classList.add("hidden");
      }
    };

    const onEnd = () => {
      els.dockDropIndicator.classList.add("hidden");
      els.logDrawerHead.removeEventListener("pointermove", onMove);
      els.logDrawerHead.removeEventListener("pointerup", onEnd);
      els.logDrawerHead.removeEventListener("pointercancel", onEnd);
      if (!dragging) return;
      if (dockZone) {
        const nextDockSize =
          dockZone === "dock_bottom"
            ? clamp(state.liveScene.log_layout.dock_size, 170, 480)
            : clamp(state.liveScene.log_layout.dock_size, 260, 640);
        updateLiveScene({
          log_layout: clampLogPanelLayout({
            ...nextFloat,
            mode: dockZone,
            open: true,
            dock_size: nextDockSize,
          }),
        });
      } else {
        updateLiveScene({ log_layout: nextFloat });
      }
    };

    els.logDrawerHead.addEventListener("pointermove", onMove);
    els.logDrawerHead.addEventListener("pointerup", onEnd);
    els.logDrawerHead.addEventListener("pointercancel", onEnd);
  });

  // フローティングログ右下リサイズ（編集モード限定）
  els.logFloatResizer.addEventListener("pointerdown", (ev) => {
    if (!state.editMode || state.replay.active) return;
    if (document.body.classList.contains("web-compact") || document.body.classList.contains("web-coarse-edit")) return;
    if (state.liveScene.log_layout.mode !== "floating") return;
    if (ev.button !== 0) return;
    ev.preventDefault();

    const wsRect = els.workspace.getBoundingClientRect();
    if (wsRect.width <= 0 || wsRect.height <= 0) return;
    const startX = ev.clientX;
    const startY = ev.clientY;
    const base = { ...state.liveScene.log_layout };
    let latest = { ...base };
    let moved = false;
    els.logFloatResizer.setPointerCapture(ev.pointerId);

    const onMove = (moveEv: PointerEvent) => {
      moved = true;
      const nextW = base.float_w_pct + (moveEv.clientX - startX) / wsRect.width;
      const nextH = base.float_h_pct + (moveEv.clientY - startY) / wsRect.height;
      latest = clampLogPanelLayout({
        ...base,
        mode: "floating",
        float_w_pct: nextW,
        float_h_pct: nextH,
      });
      els.workspace.style.setProperty("--log-fw", String(latest.float_w_pct));
      els.workspace.style.setProperty("--log-fh", String(latest.float_h_pct));
      els.workspace.style.setProperty("--log-fx", String(latest.float_x_pct));
      els.workspace.style.setProperty("--log-fy", String(latest.float_y_pct));
    };

    const onEnd = () => {
      els.logFloatResizer.removeEventListener("pointermove", onMove);
      els.logFloatResizer.removeEventListener("pointerup", onEnd);
      els.logFloatResizer.removeEventListener("pointercancel", onEnd);
      if (moved) {
        updateLiveScene({ log_layout: latest });
      }
    };

    els.logFloatResizer.addEventListener("pointermove", onMove);
    els.logFloatResizer.addEventListener("pointerup", onEnd);
    els.logFloatResizer.addEventListener("pointercancel", onEnd);
  });
}

async function subscribeTauriEvents(): Promise<void> {
  await listen<PostRecord>("stage:post_added", (ev) => {
    const post = ev.payload;
    const willSpeak = Boolean(post.speech_enabled && state.speechConfig.enabled);
    if (!willSpeak && post.emotion_tags && post.emotion_tags.length > 0) {
      clearEmotionResetTimer(post.speaker);
      state.participantEmotions[post.speaker] = post.emotion_tags[0];
      updateMouthSvgs();
      scheduleEmotionNeutralReset(post.speaker, false);
    }
    if (state.currentThread && state.currentThread.meta.thread_id === post.thread_id) {
      if (!state.currentThread.posts.some((p) => p.post_id === post.post_id)) {
        state.currentThread.posts.push(post);
        state.latestAddedPostId = post.post_id;
      }
      const ttsBusy =
        Boolean(state.speechStatus.speaking_speech_id) || state.speechStatus.queue_len > 0;
      if (!state.replay.active && !ttsBusy) {
        const p = state.participants.find((item) => item.participant_id === post.speaker);
        setLiveSpeechDisplay(
          post.post_id,
          post.speaker,
          post.speaker_name || p?.display_name || post.speaker,
          p?.manifest.accent_color || "#fb923c",
          post.body,
          false,
        );
      }
      renderThreadDetail();
      state.latestAddedPostId = null;
    }
    void refreshThreads();
  });

  await listen<Participant>("stage:participant_updated", (ev) => {
    const updated = ev.payload;
    const idx = state.participants.findIndex((p) => p.participant_id === updated.participant_id);
    const isNewlyJoined = idx < 0;
    if (idx >= 0) {
      state.participants[idx] = updated;
    } else {
      state.participants.push(updated);
    }
    state.speechConfig.participants[updated.participant_id] = updated.permissions.tts_enabled;

    if (isNewlyJoined && updated.client_kind !== "local_demo") {
      const until = Date.now() + 650;
      state.enteringUntil[updated.participant_id] = until;
      window.setTimeout(() => {
        if ((state.enteringUntil[updated.participant_id] ?? 0) <= Date.now()) {
          delete state.enteringUntil[updated.participant_id];
          updateStageStatusOnly();
        }
      }, 700);

      const isDndPendingForToast = isPendingPushDndMascot(updated);
      if (
        !isDndPendingForToast &&
        !updated.permissions.can_post &&
        !isApprovalDismissed(
          state.dismissedApprovals,
          updated.participant_id,
          updated.display_name,
          Date.now(),
        )
      ) {
        upsertJoinToast({
          participant_id: updated.participant_id,
          display_name: updated.display_name,
          owner_label: updated.owner_label,
          accent_color: updated.manifest.accent_color,
          permissions: updated.permissions,
        });
      }
    }

    if (updated.permissions.can_post) {
      removeJoinToast(updated.participant_id);
    }

    if (
      state.pendingApproval &&
      state.pendingApproval.participant_id === updated.participant_id &&
      updated.permissions.can_post
    ) {
      state.pendingApproval = null;
      renderApprovalBanner();
    }
    if (
      state.pendingCapApproval &&
      state.pendingCapApproval.participant_id === updated.participant_id &&
      updated.declared_capabilities?.status !== "pending_approval"
    ) {
      state.pendingCapApproval = null;
      renderCapabilityApprovalBanner();
    }
    renderParticipantsSidebar();
    renderCapabilityApprovalBanner();
    renderStage();
    if (!state.currentThread) {
      renderThreadList();
      renderThreadDetail();
    }
    const isPushDndPending = isPendingPushDndMascot(updated);
    if (isNewlyJoined && isPushDndPending) {
      showPushDropJoinBannerFn?.(updated);
    }
    if (
      shouldTriggerArrivalFxOnCurrentStage({
        isPendingPushDnd: isPushDndPending,
        clientKind: updated.client_kind,
        isOnCurrentStage: isParticipantInCurrentThread(updated.participant_id),
        alreadyPlayed: playedArrivalFxParticipantIds.has(updated.participant_id),
        isNewlyJoined,
        canPost: updated.permissions.can_post,
        hasActiveDropSummon: Boolean(activeDropSummonName),
      })
    ) {
      playedArrivalFxParticipantIds.add(updated.participant_id);
      window.requestAnimationFrame(() => {
        triggerParticipantArrivalFx(updated.display_name, updated.participant_id);
      });
    }
    void syncAvatarCacheForParticipant(updated);
  });

  await listen<Participant[]>("stage:participants_replaced", (ev) => {
    state.participants = ev.payload;
    renderParticipantsSidebar();
    renderStage();
    if (!state.currentThread) {
      renderThreadList();
      renderThreadDetail();
    }
    for (const p of state.participants) {
      void syncAvatarCacheForParticipant(p);
    }
  });

  await listen<MascotAdapterPublicInfo[]>("stage:mascot_adapters_updated", (ev) => {
    state.mascotAdapters = ev.payload;
    renderMascotAdapterList();
    void refreshNearbyMascots();
    renderParticipantsSidebar();
    renderStage();
  });

  await listen<{ participant_id: string; active: boolean; reason?: string | null }>(
    "stage:mascot_lease_changed",
    (ev) => {
      const { participant_id, active, reason } = ev.payload;
      state.mascotLeaseActive[participant_id] = active;
      renderMascotAdapterList();
      void refreshNearbyMascots();
      renderParticipantsSidebar();
      renderStage();
      if (!active && reason !== "user_released_from_stage") {
        const adapter = state.mascotAdapters.find((a) => a.participant_id === participant_id);
        const name = adapter?.display_name ?? participant_id;
        showNotice(
          `マスコット「${name}」は単体表示へ戻りました。回復・操作が終わったら「🔄 舞台へ戻す」を押してください`,
        );
      }
    },
  );

  await listen<VoicePrefsState>("stage:voice_prefs_updated", (ev) => {
    state.voicePrefs = ev.payload;
    renderManagedVoicesList();
    renderParticipantsSidebar();
  });

  await listen<{
    participant_id: string;
    display_name: string;
    kicked?: boolean;
    bulk_leave?: boolean;
  }>(
    "stage:participant_left",
    (ev) => {
      const { participant_id, display_name, kicked, bulk_leave } = ev.payload;
      state.participants = state.participants.filter((p) => p.participant_id !== participant_id);
      delete state.mascotLeaseActive[participant_id];
      delete state.participantEmotions[participant_id];
      delete state.lipSyncLevels[participant_id];
      delete state.participantVisualPrev[participant_id];
      delete state.enteringUntil[participant_id];
      delete state.reconnectingUntil[participant_id];
      playedArrivalFxParticipantIds.delete(participant_id);
      cancelPushDropJoinBannerIfPidFn?.(participant_id);
      state.avatarSprites.delete(participant_id);
      state.customAvatars.delete(participant_id);
      if (state.pendingKickParticipantId === participant_id) {
        state.pendingKickParticipantId = null;
      }
      removeJoinToast(participant_id);
      void refreshNearbyMascots();
      if (state.pendingApproval?.participant_id === participant_id) {
        state.pendingApproval = null;
        renderApprovalBanner();
      }
      if (state.pendingCapApproval?.participant_id === participant_id) {
        state.pendingCapApproval = null;
        renderCapabilityApprovalBanner();
      }
      renderParticipantsSidebar();
      renderStage();
      if (!state.currentThread) {
        renderThreadList();
        renderThreadDetail();
      }
      if (!bulk_leave) {
        showNotice(
          kicked
            ? `🚪 ${display_name} を会場から退出させました`
            : `👋 ${display_name} が会場から退出しました`,
        );
      }
    },
  );

  await listen<ThreadMembershipUiState>("stage:thread_membership_changed", (ev) => {
    const ms = ev.payload;
    if (!ms || !ms.thread_id) return;
    state.threadMembershipByThread[ms.thread_id] = ms;
    const tSummary = state.threads.find((t) => t.thread_id === ms.thread_id);
    if (tSummary) {
      tSummary.member_count = ms.member_ids.length;
    }
    renderThreadList();
    if (!state.currentThread) {
      renderThreadDetail();
    } else if (state.currentThread.meta.thread_id === ms.thread_id) {
      renderParticipantsSidebar();
      renderStage();
      syncModeratorSelects();
      renderTopbarStatus();
    }
  });

  await listen<PostApprovalRequestEvent>("stage:post_approval_requested", (ev) => {
    const req = ev.payload;
    if (
      isApprovalDismissed(
        state.dismissedApprovals,
        req.participant_id,
        req.display_name,
        Date.now(),
      )
    ) {
      return;
    }
    const existingP = state.participants.find((p) => p.participant_id === req.participant_id);
    upsertJoinToast({
      participant_id: req.participant_id,
      display_name: req.display_name,
      owner_label: existingP?.owner_label ?? null,
      accent_color: existingP?.manifest.accent_color ?? "#38bdf8",
      permissions: existingP?.permissions,
    });
    if (state.pendingApproval?.participant_id === req.participant_id) {
      return;
    }
    state.pendingApproval = req;
    renderApprovalBanner();
  });

  await listen<CapabilityApprovalRequestEvent>("stage:capability_approval_requested", (ev) => {
    state.pendingCapApproval = ev.payload;
    showCapApprovalError(null);
    renderCapabilityApprovalBanner();
    renderMcpCard();
  });

  await listen<PostRetractedRecord>("stage:post_retracted", (ev) => {
    const rec = ev.payload;
    if (state.currentThread && state.currentThread.meta.thread_id === rec.thread_id) {
      const target = state.currentThread.posts.find(
        (p) => p.post_id === rec.post_id || p.res_no === rec.res_no,
      );
      if (target) {
        target.retracted = true;
        target.retracted_at = rec.created_at;
        target.retracted_reason = rec.reason ?? null;
        target.body = RETRACTED_POST_PLACEHOLDER;
        target.raw_text = "";
        target.emotion_tags = [];
        if (state.activeSpeechDisplay?.postId === target.post_id) {
          state.activeSpeechDisplay = null;
          renderSpeechDisplay();
        }
        renderThreadDetail();
      }
    }
    void refreshThreads();
    if (state.diary.open) {
      void refreshDiaryPosts();
    }
  });

  await listen<RelayRuntimeStatus>("stage:relay_status", (ev) => {
    const prevRunning = state.relayStatus.running;
    const prevTid = state.relayStatus.thread_id ?? null;
    state.relayStatus = ev.payload;
    const nextTid = state.relayStatus.thread_id ?? null;
    if (prevRunning !== state.relayStatus.running || prevTid !== nextTid) {
      for (const t of state.threads) {
        t.running = state.relayStatus.running && t.thread_id === nextTid;
      }
    }
    renderTopbarStatus();
    updateStageStatusOnly();
    if (prevRunning !== state.relayStatus.running || prevTid !== nextTid) {
      renderThreadList();
      if (!state.currentThread) {
        renderThreadDetail();
      }
      if (prevRunning && !state.relayStatus.running) {
        void refreshThreads();
      }
    }
  });

  await listen<SpeechDispatchPayload>("stage:speech_dispatch", (ev) => {
    if (!state.replay.active) {
      const p = state.participants.find(
        (item) => item.participant_id === ev.payload.speaker,
      );
      setLiveSpeechDisplay(
        ev.payload.post_id,
        ev.payload.speaker,
        p?.display_name ?? ev.payload.speaker,
        p?.manifest.accent_color || "#fb923c",
        ev.payload.text,
        true,
      );
    }
    void speechPlayer.handleDispatch(ev.payload);
  });

  await listen<SpeechCancelPayload>("stage:speech_cancel", (ev) => {
    speechPlayer.handleCancel(ev.payload);
  });

  await listen<SpeechRuntimeStatus>("stage:speech_status", (ev) => {
    state.speechStatus = ev.payload;
    if (!state.replay.active && state.activeSpeechDisplay) {
      const stillSpeaking = Boolean(
        state.speechStatus.speaking_speech_id &&
          state.speechStatus.speaking_post_id === state.activeSpeechDisplay.postId,
      );
      if (state.activeSpeechDisplay.speaking !== stillSpeaking) {
        state.activeSpeechDisplay = {
          ...state.activeSpeechDisplay,
          speaking: stillSpeaking,
        };
        renderSpeechDisplay();
      }
    }
    renderStopBanner();
    renderTopbarStatus();
    updateSpeakingHighlightOnly();
    updateStageStatusOnly();
  });

  await listen<SceneChangedRecord>("stage:scene_changed", (ev) => {
    const rec = ev.payload;
    if (state.currentThread && state.currentThread.meta.thread_id === rec.thread_id) {
      if (!state.currentThread.scene_events) {
        state.currentThread.scene_events = [];
      }
      if (!state.currentThread.scene_events.some((s) => s.seq === rec.seq)) {
        state.currentThread.scene_events.push(rec);
      }
      if (!state.replay.active) {
        const nextScene = normalizeSceneState(rec);
        if (!scenesEqual(nextScene, state.liveScene)) {
          state.liveScene = nextScene;
          void applySceneVisual(nextScene);
        }
      }
    }
  });

  await listen<SpeechResultRecord>("stage:speech_result", (ev) => {
    const rec = ev.payload;
    if (state.currentThread && state.currentThread.meta.thread_id === rec.thread_id) {
      const target = state.currentThread.posts.find(
        (p) => p.post_id === rec.post_id || p.res_no === rec.res_no,
      );
      if (target) {
        target.speech_status = rec.status;
        target.speech_reason = rec.reason ?? null;
        target.speech_started_at = rec.speech_started_at ?? null;
        target.speech_ended_at = rec.speech_ended_at ?? null;
        const itemEl = els.resList.querySelector<HTMLElement>(
          `.res-item[data-post-id="${CSS.escape(target.post_id)}"]`,
        );
        if (itemEl) {
          const foot = formatSpeechFooter(target);
          let footEl = itemEl.querySelector<HTMLElement>(".res-speech-foot");
          if (foot) {
            if (!footEl) {
              footEl = document.createElement("div");
              itemEl.appendChild(footEl);
            }
            footEl.className = `res-speech-foot ${foot.cls}`;
            footEl.textContent = foot.text;
          } else if (footEl) {
            footEl.remove();
          }
        }
      }
    }
  });

  await listen<{ running: boolean; thread_id: string }>("stage:demo_state", (ev) => {
    state.demoRunning = ev.payload.running;
    renderTopbarStatus();
  });

  await listen<StoppedRecord>("stage:stopped", (ev) => {
    const stoppedTid =
      ev.payload.thread_id ??
      state.relayStatus.thread_id ??
      state.currentThread?.meta.thread_id ??
      null;
    if (stoppedTid) {
      const tSummary = state.threads.find((t) => t.thread_id === stoppedTid);
      if (tSummary) {
        tSummary.running = false;
        tSummary.stop_reason = ev.payload.reason;
      }
    }
    if (
      state.currentThread &&
      (!stoppedTid || state.currentThread.meta.thread_id === stoppedTid)
    ) {
      state.currentThread.stopped = ev.payload;
      renderThreadDetail();
    }
    renderStageLocationPlate();
    renderThreadList();
    void refreshThreads();
    if (stageRecorder.currentMode() === "live" || stageRecorder.currentMode() === "window") {
      void stopAndSaveStageRecording(false);
    }
  });

  await listen<{ thread_id: string; message: string }>("stage:notice", (ev) => {
    showNotice(ev.payload.message);
  });

  await listen<{ bridge_version: string; server_version: string }>(
    "stage:stale_bridge_detected",
    (ev) => {
      const { bridge_version, server_version } = ev.payload;
      const msg = `⚠️ 旧バージョンのローカルブリッジ（v${bridge_version} / 本体 v${server_version}）で接続中です。Codex や Claude Code 等を再起動すると最新へ更新されます。`;
      showNotice(msg);
      if (els.mcpHint) {
        els.mcpHint.textContent = msg;
      }
    },
  );
}

// Share the stage renderer without starting desktop IPC, device discovery or
// speech workers in a browser. Only wire operations available to a reader.
function renderReaderView({ participants, threads, detail }: import("./platform/reader").StageView, sidebarOnly = false): void {
  const switched = !document.body.classList.contains("reader-ready") ||
    state.currentThread?.meta.thread_id !== detail?.meta.thread_id;
  if (sidebarOnly) {
    state.threads = threads;
    renderThreadList();
    return;
  }
  const scroll = els.boardScroll.scrollTop;
  state.participants = participants;
  state.threads = threads;
  state.currentThread = detail;
  const running = threads.find(t => t.running && t.thread_id === detail?.meta.thread_id);
  state.relayStatus.running = !!running;
  state.relayStatus.thread_id = running?.thread_id;
  state.speechConfig.enabled = false;
  if (switched) {
    state.logDrawer.autoFollow = true;
    if (state.scenePersistTimer !== null) {
      window.clearTimeout(state.scenePersistTimer);
      state.scenePersistTimer = null;
    }
    if (reader?.scene) {
      state.liveScene = normalizeSceneState(
        reader.scene.resolveInitialScene(detail?.meta.thread_id ?? null),
      );
    } else {
      const scene = detail ? extractLatestThreadScene(detail) : DEFAULT_SCENE_STATE;
      state.liveScene = { ...scene, speech_display_mode: "bubble", log_layout: { ...scene.log_layout, open: !!detail } };
    }
    void applySceneVisual(state.liveScene);
  }
  renderThreadList();
  renderThreadDetail();
  if (!state.logDrawer.autoFollow) els.boardScroll.scrollTop = scroll;
  renderParticipantsSidebar();
  renderStage();
  renderTopbarStatus();
  if (!detail) {
    els.stageLocationSub.textContent = threads.length
      ? "スレッドを選ぶと、舞台と会話ログを表示します"
      : "まだスレッドがありません";
    els.threadMetaLine.title = "";
  }
  if (switched && window.innerWidth <= 960) els.sidebar.classList.add("collapsed");
}

async function bootstrap(): Promise<void> {
  if (reader) {
    state.backgrounds = [...FALLBACK_PRESET_BACKGROUNDS];
    renderSceneBgList();
    bindSceneEditEvents();
    bindLogFollow();
    syncLogDrawerLayout();
    els.btnToggleSidebar.onclick = () => els.sidebar.classList.toggle("collapsed");
    els.btnToggleEdit.onclick = els.btnImmersiveEdit.onclick = () => setEditMode(!state.editMode);
    els.btnToggleLog.onclick = els.btnImmersiveLog.onclick = () => setLogDrawerOpen(!state.logDrawer.open);
    els.btnCloseLog.onclick = () => setLogDrawerOpen(false);
    els.btnToggleImmersive.onclick = () => setImmersiveMode(!state.immersiveMode);
    els.btnImmersiveExit.onclick = () => setImmersiveMode(false);
    window.addEventListener("resize", syncLogDrawerLayout);
    window.addEventListener("keydown", (e) => {
      if (e.key === "Escape") setImmersiveMode(false);
    });
    return reader.start(
      renderReaderView,
      (post, speaking) => {
        if (!post) {
          state.activeSpeechDisplay = null;
          renderSpeechDisplay();
          return;
        }
        const speaker = state.participants.find(p => p.participant_id === post.participant_id);
        setLiveSpeechDisplay(post.post_id, post.participant_id, post.display_name,
          speaker?.manifest.accent_color ?? "", post.body, speaking);
      },
      {
        applyScene(scene) {
          state.liveScene = normalizeSceneState(scene);
          void applySceneVisual(state.liveScene);
        },
        setSpeechMode(mode) {
          updateLiveScene({ speech_display_mode: mode });
        },
        getSpeechMode() {
          return state.liveScene.speech_display_mode;
        },
        getLogOpen() {
          return state.logDrawer.open;
        },
        getRecordingSnapshot() {
          return {
            topic: state.currentThread?.meta.topic ?? "AI on Stage",
            stagePaneEl: els.stagePane,
            stageBgImgEl: els.stageBgImg,
            stageBgVideoEl: els.stageBgVideo,
            stageBgOverlayEl: els.stageBgOverlay,
            stageGridEl: els.stageGrid,
            stageSubtitleEl: els.stageSubtitle,
            activeSpeech: state.activeSpeechDisplay
              ? {
                  speakerName: state.activeSpeechDisplay.speakerName,
                  accentColor: state.activeSpeechDisplay.accentColor,
                  text: state.activeSpeechDisplay.text,
                  mode: state.activeSpeechDisplay.mode,
                }
              : null,
          };
        },
        setEditMode(open) {
          setEditMode(open);
        },
        setBackgrounds(items) {
          state.backgrounds = [...FALLBACK_PRESET_BACKGROUNDS, ...items];
          renderSceneBgList();
        },
      },
    );
  }
  bindEvents();
  await subscribeTauriEvents();

  const init = await invoke<InitialStateResponse>("get_initial_state");
  state.dataDir = init.data_dir;
  state.threads = init.threads;
  state.participants = init.participants;
  state.speechConfig = init.speech_config;
  state.speechStatus = init.speech_status;
  state.relayStatus = init.relay_status;
  state.mcpStatus = init.mcp_status ?? null;
  state.bridgeSetup = init.bridge_setup ?? null;
  state.mascotAdapters = init.mascot_adapters;
  const activeLeaseSet = new Set(init.active_mascot_leases ?? []);
  state.mascotLeaseActive = {};
  for (const a of state.mascotAdapters) {
    if (a.supports_stage_participation) {
      state.mascotLeaseActive[a.participant_id] = activeLeaseSet.has(a.participant_id);
    }
  }
  state.demoRunning = init.demo_running;
  state.demoMode = Boolean(init.demo_mode);
  applyDemoModeUi();

  els.dataDirNote.textContent = state.dataDir;
  if (window.innerWidth <= 960) {
    els.sidebar.classList.add("collapsed");
  }
  syncLogDrawerLayout();
  renderSceneBgList();

  try {
    const bridge = await invoke<UiBridgeInfo>("get_ui_bridge_info");
    state.stageClient = new StageClient(bridge);
    const [caps, bgs, layouts] = await Promise.all([
      state.stageClient.getCapabilities(),
      state.stageClient.listBackgrounds(),
      state.stageClient.listSceneLayouts().catch(() => ({})),
    ]);
    state.capabilities = caps;
    state.savedSceneLayouts = layouts;
    if (bgs.length > 0) {
      state.backgrounds = bgs;
      renderSceneBgList();
    }
  } catch (err) {
    showSceneEditError(`ローカル UI API 初期化をフォールバックしました: ${String(err)}`);
  }

  renderMcpCard();
  renderMascotAdapterList();
  void refreshNearbyMascots();
  void loadVoicePrefsInitial();
  void loadRelayPromptPrefs();
  void loadRecordingPrefs();
  renderApprovalBanner();
  renderCapabilityApprovalBanner();
  renderParticipantsSidebar();
  renderStage();
  for (const p of state.participants) {
    void syncAvatarCacheForParticipant(p);
  }
  renderThreadList();
  renderTopbarStatus();

  // Issue #57: 起動時は常に「🏛 会場ロビー（スレッド未選択）」で開く（STEP 5-6 / 6-1 整合）
  await enterLobby();

  speechPlayer.warmup();
  void refreshStalledMascotSessions();
  window.setInterval(() => void refreshStalledMascotSessions(), 1000);
}

void bootstrap();
