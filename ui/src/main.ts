import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ChibiSpeechPlayer } from "./audio/player";
import type {
  InitialStateResponse,
  MascotAdapterPublicInfo,
  McpPublicStatus,
  Participant,
  ParticipantPermissions,
  PostApprovalRequestEvent,
  PostRecord,
  RelayRuntimeStatus,
  SpeechCancelPayload,
  SpeechConfig,
  SpeechDispatchPayload,
  SpeechResultRecord,
  SpeechRuntimeStatus,
  StoppedRecord,
  ThreadDetail,
  ThreadSummary,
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

interface UiState {
  dataDir: string;
  threads: ThreadSummary[];
  currentThread: ThreadDetail | null;
  participants: Participant[];
  speechConfig: SpeechConfig;
  speechStatus: SpeechRuntimeStatus;
  relayStatus: RelayRuntimeStatus;
  mcpStatus: McpPublicStatus | null;
  mascotAdapters: MascotAdapterPublicInfo[];
  pendingApproval: PostApprovalRequestEvent | null;
  dismissedApprovals: Map<string, number>;
  demoRunning: boolean;
  lipSyncLevels: Record<string, number>;
  renderedStageKey: string;
  latestAddedPostId: string | null;
}

const APPROVAL_DISMISS_COOLDOWN_MS = 60_000;

const state: UiState = {
  dataDir: "",
  threads: [],
  currentThread: null,
  participants: [],
  speechConfig: { enabled: true, participants: {} },
  speechStatus: { queue_len: 0, max_queue_len: 8 },
  relayStatus: {
    running: false,
    phase: "idle",
    current_round: 0,
    max_rounds: 5,
  },
  mcpStatus: null,
  mascotAdapters: [],
  pendingApproval: null,
  dismissedApprovals: new Map(),
  demoRunning: false,
  lipSyncLevels: {},
  renderedStageKey: "",
  latestAddedPostId: null,
};

const els = {
  sidebar: document.getElementById("sidebar") as HTMLElement,
  btnToggleSidebar: document.getElementById("btn-toggle-sidebar") as HTMLButtonElement,
  speechGlobalToggle: document.getElementById("speech-global-toggle") as HTMLInputElement,
  participantList: document.getElementById("participant-list") as HTMLElement,
  mcpStatusTag: document.getElementById("mcp-status-tag") as HTMLElement,
  mcpEndpointUrl: document.getElementById("mcp-endpoint-url") as HTMLElement,
  mcpTokenMasked: document.getElementById("mcp-token-masked") as HTMLElement,
  btnCopyMcpUrl: document.getElementById("btn-copy-mcp-url") as HTMLButtonElement,
  btnCopyMcpToken: document.getElementById("btn-copy-mcp-token") as HTMLButtonElement,
  mcpHint: document.getElementById("mcp-hint") as HTMLElement,
  mascotConnectForm: document.getElementById("mascot-connect-form") as HTMLFormElement,
  mascotNameInput: document.getElementById("mascot-name-input") as HTMLInputElement,
  mascotUrlInput: document.getElementById("mascot-url-input") as HTMLInputElement,
  mascotPrefixSelect: document.getElementById("mascot-prefix-select") as HTMLSelectElement,
  mascotVoiceSelect: document.getElementById("mascot-voice-select") as HTMLSelectElement,
  mascotTokenInput: document.getElementById("mascot-token-input") as HTMLInputElement,
  mascotPersistToken: document.getElementById("mascot-persist-token") as HTMLInputElement,
  btnConnectMascot: document.getElementById("btn-connect-mascot") as HTMLButtonElement,
  mascotError: document.getElementById("mascot-error") as HTMLElement,
  mascotAdapterList: document.getElementById("mascot-adapter-list") as HTMLElement,
  createThreadForm: document.getElementById("create-thread-form") as HTMLFormElement,
  topicInput: document.getElementById("topic-input") as HTMLTextAreaElement,
  relayFirstSelect: document.getElementById("relay-first-select") as HTMLSelectElement,
  relayMaxRounds: document.getElementById("relay-max-rounds") as HTMLInputElement,
  btnCreateThread: document.getElementById("btn-create-thread") as HTMLButtonElement,
  btnCreateAndRelay: document.getElementById("btn-create-and-relay") as HTMLButtonElement,
  formError: document.getElementById("form-error") as HTMLElement,
  btnRefreshThreads: document.getElementById("btn-refresh-threads") as HTMLButtonElement,
  threadList: document.getElementById("thread-list") as HTMLElement,
  dataDirNote: document.getElementById("data-dir-note") as HTMLElement,
  stageStatePill: document.getElementById("stage-state-pill") as HTMLElement,
  relayRoundPill: document.getElementById("relay-round-pill") as HTMLElement,
  ttsEnginePill: document.getElementById("tts-engine-pill") as HTMLElement,
  queuePill: document.getElementById("queue-pill") as HTMLElement,
  btnStartRelay: document.getElementById("btn-start-relay") as HTMLButtonElement,
  btnDemoDialogue: document.getElementById("btn-demo-dialogue") as HTMLButtonElement,
  btnStop: document.getElementById("btn-stop") as HTMLButtonElement,
  boardScroll: document.getElementById("board-scroll") as HTMLElement,
  approvalBanner: document.getElementById("approval-banner") as HTMLElement,
  approvalBannerText: document.getElementById("approval-banner-text") as HTMLElement,
  btnApprovePost: document.getElementById("btn-approve-post") as HTMLButtonElement,
  btnDismissApproval: document.getElementById("btn-dismiss-approval") as HTMLButtonElement,
  threadTitle: document.getElementById("thread-title") as HTMLElement,
  threadMetaLine: document.getElementById("thread-meta-line") as HTMLElement,
  resList: document.getElementById("res-list") as HTMLElement,
  stopBanner: document.getElementById("stop-banner") as HTMLElement,
  stopBannerText: document.getElementById("stop-banner-text") as HTMLElement,
  stopBannerCode: document.getElementById("stop-banner-code") as HTMLElement,
  noticeBanner: document.getElementById("notice-banner") as HTMLElement,
  stageGrid: document.getElementById("stage-grid") as HTMLElement,
  postForm: document.getElementById("post-form") as HTMLFormElement,
  speakerSelect: document.getElementById("speaker-select") as HTMLSelectElement,
  postBodyInput: document.getElementById("post-body-input") as HTMLInputElement,
  btnSubmitPost: document.getElementById("btn-submit-post") as HTMLButtonElement,
  simulateTtsFail: document.getElementById("simulate-tts-fail") as HTMLInputElement,
  footerThreadId: document.getElementById("footer-thread-id") as HTMLElement,
};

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

function renderMcpCard(): void {
  const m = state.mcpStatus;
  if (!m || !m.running) {
    els.mcpStatusTag.textContent = "停止";
    els.mcpEndpointUrl.textContent = "未起動";
    els.mcpTokenMasked.textContent = "—";
    els.btnCopyMcpUrl.disabled = true;
    els.btnCopyMcpToken.disabled = true;
    return;
  }
  els.mcpStatusTag.textContent = `稼働中 v${m.stage_protocol_version}`;
  els.mcpEndpointUrl.textContent = m.endpoint_url;
  els.mcpTokenMasked.textContent = m.token_masked;
  els.btnCopyMcpUrl.disabled = false;
  els.btnCopyMcpToken.disabled = false;
}

function renderMascotAdapterList(): void {
  els.mascotAdapterList.innerHTML = "";
  if (state.mascotAdapters.length === 0) {
    return;
  }
  for (const a of state.mascotAdapters) {
    const row = document.createElement("div");
    row.className = "mascot-adapter-item";
    row.innerHTML = `
      <div>
        <strong>${escapeHtml(a.display_name)}</strong> (${escapeHtml(a.tool_prefix)})<br>
        <span>${escapeHtml(a.endpoint_url)} / ${escapeHtml(a.token_masked)}</span>
      </div>
      <button type="button" class="btn-mini" data-remove-mascot="${escapeHtml(a.participant_id)}">解除</button>
    `;
    els.mascotAdapterList.appendChild(row);
  }
}

function renderApprovalBanner(): void {
  const req = state.pendingApproval;
  if (!req) {
    els.approvalBanner.classList.add("hidden");
    els.approvalBannerText.textContent = "";
    return;
  }
  els.approvalBannerText.textContent = `⚠ 外部参加者「${req.display_name}」(${req.participant_id}) が投稿権限（${req.requested_permission}）を要求しています（本文は未保持・承認後に再送されます）`;
  els.approvalBanner.classList.remove("hidden");
}

function renderParticipantsSidebar(): void {
  els.speechGlobalToggle.checked = state.speechConfig.enabled;
  els.participantList.innerHTML = "";

  for (const p of state.participants) {
    const row = document.createElement("div");
    row.className = "participant-row";
    const ttsOn =
      state.speechConfig.participants[p.participant_id] ?? p.permissions.tts_enabled;
    const isExternal = p.client_kind !== "local_demo";
    const badgeHtml =
      p.client_kind === "mascot"
        ? `<span class="perm-badge approved">🤖 MCP</span>`
        : isExternal
          ? p.permissions.can_post
            ? `<span class="perm-badge approved">✍ 投稿可</span>`
            : `<span class="perm-badge observer">👀 参照のみ</span>`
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

    row.innerHTML = `
      <div class="participant-row-top">
        <div class="participant-row-main">
          <span class="dot ${escapeHtml(p.presence)}"></span>
          <span class="participant-name" style="color:${escapeHtml(p.manifest.accent_color || "#1e293b")}">${escapeHtml(p.display_name)}</span>
          <span class="voice-chip">${escapeHtml(p.manifest.voice_id || "mio")}</span>
          ${badgeHtml}
        </div>
      </div>
      ${permsRowHtml}
    `;
    els.participantList.appendChild(row);
  }

  // 発言者セレクト同期
  const prevSpeaker = els.speakerSelect.value;
  els.speakerSelect.innerHTML = "";
  for (const p of state.participants) {
    if (!p.permissions.can_post) continue;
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
  }

  // リレー先攻セレクト同期
  const prevFirst = els.relayFirstSelect.value;
  els.relayFirstSelect.innerHTML = "";
  for (const p of state.participants) {
    if (!p.permissions.can_relay || !p.permissions.can_post) continue;
    const opt = document.createElement("option");
    opt.value = p.participant_id;
    opt.textContent = p.display_name;
    els.relayFirstSelect.appendChild(opt);
  }
  if (
    prevFirst &&
    Array.from(els.relayFirstSelect.options).some((o) => o.value === prevFirst)
  ) {
    els.relayFirstSelect.value = prevFirst;
  }
}

function getStageStatusText(p: Participant): { text: string; isSpeaking: boolean } {
  const speakingId = state.speechStatus.speaking_speaker;
  const activeRelaySpeaker = state.relayStatus.running
    ? state.relayStatus.active_speaker
    : null;
  const isSpeaking = speakingId === p.participant_id || p.presence === "speaking";
  const isWaitingReply =
    activeRelaySpeaker === p.participant_id && state.relayStatus.phase === "waiting_reply";
  const text = isSpeaking
    ? "🔊 発話中…"
    : isWaitingReply
      ? `⏳ 返信待ち中 (${state.relayStatus.waiting_elapsed_secs ?? 0}s)`
      : p.presence === "online"
        ? p.client_kind !== "local_demo" && !p.permissions.can_post
          ? "👀 参照のみ（承認待ち）"
          : "● 待機中（オンライン）"
        : `○ ${p.presence}`;
  return { text, isSpeaking };
}

function updateStageStatusOnly(): void {
  const cards = els.stageGrid.querySelectorAll<HTMLElement>(".stage-card");
  const pMap = new Map(state.participants.map((p) => [p.participant_id, p]));
  for (const card of cards) {
    const pid = card.dataset.participantId;
    if (!pid) continue;
    const p = pMap.get(pid);
    if (!p) continue;
    const { text, isSpeaking } = getStageStatusText(p);
    card.classList.toggle("speaking", isSpeaking);
    const stEl = card.querySelector<HTMLElement>(".stage-card-status");
    if (stEl && stEl.textContent !== text) {
      stEl.textContent = text;
    }
  }
}

function renderStage(): void {
  const key = state.participants
    .map((p) => `${p.participant_id}:${p.display_name}:${p.manifest.voice_id}:${p.manifest.accent_color}`)
    .join("|");
  if (key === state.renderedStageKey && els.stageGrid.childElementCount === state.participants.length) {
    updateStageStatusOnly();
    return;
  }
  state.renderedStageKey = key;
  els.stageGrid.innerHTML = "";

  for (const p of state.participants) {
    const { text: statusLabel, isSpeaking } = getStageStatusText(p);
    const card = document.createElement("div");
    card.className = `stage-card${isSpeaking ? " speaking" : ""}`;
    card.style.setProperty("--card-accent", p.manifest.accent_color || "#38bdf8");
    card.dataset.participantId = p.participant_id;

    card.innerHTML = `
      <div class="stage-avatar">
        <svg viewBox="0 0 64 64" aria-hidden="true">
          <circle cx="32" cy="32" r="28" fill="#1e293b" stroke="${escapeHtml(p.manifest.accent_color || "#38bdf8")}" stroke-width="2.5"></circle>
          <circle cx="22" cy="26" r="3.2" fill="#f8fafc"></circle>
          <circle cx="42" cy="26" r="3.2" fill="#f8fafc"></circle>
          <ellipse
            class="avatar-mouth"
            data-mouth-for="${escapeHtml(p.participant_id)}"
            cx="32"
            cy="41"
            rx="7"
            ry="2"
            fill="#fb923c"
          ></ellipse>
        </svg>
      </div>
      <div class="stage-card-info">
        <div class="stage-card-name">
          <span>${escapeHtml(p.display_name)}</span>
        </div>
        <div class="stage-card-status">${escapeHtml(statusLabel)}</div>
        <div class="stage-card-voice">chibi-tts: ${escapeHtml(p.manifest.voice_id || "mio")}</div>
      </div>
    `;
    els.stageGrid.appendChild(card);
  }
  updateMouthSvgs();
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
}

function renderThreadList(): void {
  els.threadList.innerHTML = "";
  if (state.threads.length === 0) {
    const empty = document.createElement("div");
    empty.className = "field-label";
    empty.textContent = "まだスレッドがありません";
    els.threadList.appendChild(empty);
    return;
  }

  for (const t of state.threads) {
    const btn = document.createElement("button");
    btn.type = "button";
    const isActive = state.currentThread?.meta.thread_id === t.thread_id;
    btn.className = `thread-item${isActive ? " active" : ""}`;
    btn.dataset.threadId = t.thread_id;
    btn.innerHTML = `
      <div class="thread-item-title">${escapeHtml(t.title)}</div>
      <div class="thread-item-meta">
        <span>レス ${t.post_count}件</span>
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
  const busy = state.demoRunning || state.relayStatus.running;
  els.postBodyInput.disabled = !hasThread;
  els.btnSubmitPost.disabled = !hasThread;
  els.btnDemoDialogue.disabled = !hasThread || busy;
  els.btnStartRelay.disabled = !hasThread || busy;

  if (!detail) {
    els.threadTitle.textContent =
      "スレッドを選択するか、左のフォームから新しいスレッドを立ててください";
    els.threadMetaLine.textContent = "";
    els.resList.innerHTML = "";
    els.footerThreadId.textContent = "";
    els.stopBanner.classList.add("hidden");
    return;
  }

  els.threadTitle.textContent = detail.meta.title;
  els.threadMetaLine.textContent = `スレッドID: ${detail.meta.thread_id} / レス ${detail.posts.length} 件 / presence記録 ${detail.presence_events.length} 件（レス番号非消費）`;
  els.footerThreadId.textContent = `JSONL: ${detail.meta.thread_id}.jsonl`;

  els.resList.innerHTML = "";
  const participantMap = new Map(state.participants.map((p) => [p.participant_id, p]));
  const speakingPostId = state.speechStatus.speaking_post_id;

  for (const post of detail.posts) {
    const item = document.createElement("article");
    const isSpeaking = speakingPostId === post.post_id;
    const isNew = state.latestAddedPostId === post.post_id;
    item.className = `res-item${isSpeaking ? " speaking" : ""}${isNew ? " is-new" : ""}`;
    item.dataset.postId = post.post_id;

    const pInfo = participantMap.get(post.speaker);
    const color = pInfo?.manifest.accent_color || "#1e293b";
    const demoBadgeHtml = post.is_demo ? `<span class="demo-badge">DEMO</span>` : "";
    const emotionsHtml = post.emotion_tags
      .map((tag) => `<span class="emotion-badge">[${escapeHtml(tag)}]</span>`)
      .join("");
    const speakingHtml = isSpeaking
      ? `<span class="speaking-badge">🔊 読み上げ中</span>`
      : "";
    const foot = formatSpeechFooter(post);
    const footHtml = foot
      ? `<div class="res-speech-foot ${foot.cls}">${escapeHtml(foot.text)}</div>`
      : "";

    item.innerHTML = `
      <div class="res-head">
        <span class="res-no">${post.res_no}</span>
        <span class="res-speaker" style="color:${escapeHtml(color)}">${escapeHtml(post.speaker_name)}</span>
        ${demoBadgeHtml}
        <span class="res-time">${escapeHtml(formatShortTime(post.created_at))}</span>
        ${emotionsHtml}
        ${speakingHtml}
      </div>
      <div class="res-body">${escapeHtml(post.body)}</div>
      ${footHtml}
    `;
    els.resList.appendChild(item);
  }

  if (detail.stopped) {
    els.stopBanner.classList.remove("hidden");
    const possibleNote = detail.stopped.possible_sent ? "（送信済み可能性あり・非再送）" : "";
    els.stopBannerText.textContent = `■ 停止: ${detail.stopped.detail}${possibleNote}`;
    els.stopBannerCode.textContent = detail.stopped.sub_reason
      ? `${detail.stopped.reason} / ${detail.stopped.sub_reason}`
      : detail.stopped.reason;
  } else {
    els.stopBanner.classList.add("hidden");
  }

  els.boardScroll.scrollTop = els.boardScroll.scrollHeight;
}

function renderTopbarStatus(): void {
  const isSpeaking = Boolean(state.speechStatus.speaking_speech_id);
  const hasQueued = state.speechStatus.queue_len > 0;
  const relayRunning = state.relayStatus.running;
  const active = relayRunning || state.demoRunning || isSpeaking || hasQueued;

  els.btnStop.disabled = !active;
  els.btnStartRelay.disabled = !state.currentThread || relayRunning || state.demoRunning;
  els.btnDemoDialogue.disabled = !state.currentThread || relayRunning || state.demoRunning;
  els.queuePill.textContent = `キュー ${state.speechStatus.queue_len} / ${state.speechStatus.max_queue_len}`;
  els.relayRoundPill.textContent = `往復 ${state.relayStatus.current_round} / ${state.relayStatus.max_rounds}`;

  if (relayRunning) {
    const who = state.relayStatus.active_speaker_name ?? "";
    if (state.relayStatus.phase === "cooldown") {
      els.stageStatePill.textContent = `⏱ クールダウン (${who}・残り ${state.relayStatus.cooldown_remaining_secs ?? 0}s)`;
      els.stageStatePill.className = "pill tts-loading";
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
  } else {
    els.stageStatePill.textContent = "待機中";
    els.stageStatePill.className = "pill idle";
  }
}

async function refreshThreads(): Promise<void> {
  state.threads = await invoke<ThreadSummary[]>("list_threads");
  renderThreadList();
}

async function selectThread(threadId: string): Promise<void> {
  showNotice(null);
  state.currentThread = await invoke<ThreadDetail>("load_thread", { threadId });
  renderThreadList();
  renderThreadDetail();
  renderTopbarStatus();
}

async function startRelayForCurrentThread(): Promise<void> {
  if (!state.currentThread) return;
  showNotice(null);
  const firstSpeakerId = els.relayFirstSelect.value;
  if (!firstSpeakerId) {
    showNotice("リレー可能な先攻参加者がいません（can_relay=true の参加者が 2 名以上必要です）");
    return;
  }
  const maxRounds = Math.max(1, Math.min(10, Number(els.relayMaxRounds.value) || 5));
  try {
    await invoke("start_relay_conversation", {
      payload: {
        thread_id: state.currentThread.meta.thread_id,
        topic: state.currentThread.meta.topic,
        first_speaker_id: firstSpeakerId,
        max_rounds: maxRounds,
      },
    });
  } catch (err) {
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
  const maxRounds = Math.max(1, Math.min(10, Number(els.relayMaxRounds.value) || 5));
  try {
    const detail = await invoke<ThreadDetail>("create_thread", {
      topic,
      mode: "stage_relay",
      maxRounds,
    });
    els.topicInput.value = "";
    state.currentThread = detail;
    await refreshThreads();
    renderThreadDetail();
    renderTopbarStatus();
    if (andRelay) {
      await startRelayForCurrentThread();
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

  els.btnCopyMcpToken.addEventListener("click", async () => {
    try {
      const token = await invoke<string>("get_mcp_token_for_copy");
      await navigator.clipboard.writeText(token);
      els.mcpHint.textContent = "Bearer トークンをクリップボードへコピーしました";
    } catch (err) {
      els.mcpHint.textContent = `トークン取得エラー: ${String(err)}`;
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
          accent_color: "#7c3aed",
          persist_token: els.mascotPersistToken.checked,
        },
      });
      els.mascotNameInput.value = "";
      els.mascotUrlInput.value = "";
      els.mascotPrefixSelect.value = "auto";
      els.mascotTokenInput.value = ""; // セキュリティのため即座にクリア
      els.mascotPersistToken.checked = false;
      showNotice(`マスコット「${info.display_name}」（ツール: ${info.tool_prefix}）を接続し舞台へ追加しました`);
    } catch (err) {
      showMascotError(String(err));
    } finally {
      els.btnConnectMascot.disabled = false;
    }
  });

  els.mascotAdapterList.addEventListener("click", async (ev) => {
    const target = ev.target as HTMLElement;
    const pid = target.dataset.removeMascot;
    if (!pid) return;
    try {
      await invoke("remove_mascot_adapter", { participantId: pid });
      showNotice("マスコット接続を解除しました");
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
      state.dismissedApprovals.set(
        state.pendingApproval.participant_id,
        Date.now() + APPROVAL_DISMISS_COOLDOWN_MS,
      );
    }
    state.pendingApproval = null;
    renderApprovalBanner();
  });

  els.createThreadForm.addEventListener("submit", (ev) => {
    ev.preventDefault();
    void createThreadFlow(false);
  });

  els.btnCreateAndRelay.addEventListener("click", () => {
    void createThreadFlow(true);
  });

  els.btnStartRelay.addEventListener("click", () => {
    void startRelayForCurrentThread();
  });

  els.btnRefreshThreads.addEventListener("click", () => {
    void refreshThreads();
  });

  els.speechGlobalToggle.addEventListener("change", () => {
    state.speechConfig.enabled = els.speechGlobalToggle.checked;
    void invoke("update_speech_config", { config: state.speechConfig });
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
    const speakerId = els.speakerSelect.value;
    if (!speakerId) return;

    els.postBodyInput.value = "";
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

  els.btnStop.addEventListener("click", async () => {
    try {
      await invoke("stop_stage", {
        threadId: state.currentThread?.meta.thread_id ?? null,
      });
    } catch (err) {
      showNotice(String(err));
    }
  });
}

async function subscribeTauriEvents(): Promise<void> {
  await listen<PostRecord>("stage:post_added", (ev) => {
    const post = ev.payload;
    if (state.currentThread && state.currentThread.meta.thread_id === post.thread_id) {
      if (!state.currentThread.posts.some((p) => p.post_id === post.post_id)) {
        state.currentThread.posts.push(post);
        state.latestAddedPostId = post.post_id;
      }
      renderThreadDetail();
      state.latestAddedPostId = null;
    }
    void refreshThreads();
  });

  await listen<Participant>("stage:participant_updated", (ev) => {
    const updated = ev.payload;
    const idx = state.participants.findIndex((p) => p.participant_id === updated.participant_id);
    if (idx >= 0) {
      state.participants[idx] = updated;
    } else {
      state.participants.push(updated);
    }
    state.speechConfig.participants[updated.participant_id] = updated.permissions.tts_enabled;
    if (
      state.pendingApproval &&
      state.pendingApproval.participant_id === updated.participant_id &&
      updated.permissions.can_post
    ) {
      state.pendingApproval = null;
      renderApprovalBanner();
    }
    renderParticipantsSidebar();
    renderStage();
  });

  await listen<Participant[]>("stage:participants_replaced", (ev) => {
    state.participants = ev.payload;
    renderParticipantsSidebar();
    renderStage();
  });

  await listen<MascotAdapterPublicInfo[]>("stage:mascot_adapters_updated", (ev) => {
    state.mascotAdapters = ev.payload;
    renderMascotAdapterList();
  });

  await listen<PostApprovalRequestEvent>("stage:post_approval_requested", (ev) => {
    const req = ev.payload;
    const cooldownUntil = state.dismissedApprovals.get(req.participant_id) ?? 0;
    if (Date.now() < cooldownUntil) {
      return;
    }
    if (state.pendingApproval?.participant_id === req.participant_id) {
      return;
    }
    state.pendingApproval = req;
    renderApprovalBanner();
  });

  await listen<RelayRuntimeStatus>("stage:relay_status", (ev) => {
    state.relayStatus = ev.payload;
    renderTopbarStatus();
    updateStageStatusOnly();
  });

  await listen<SpeechDispatchPayload>("stage:speech_dispatch", (ev) => {
    void speechPlayer.handleDispatch(ev.payload);
  });

  await listen<SpeechCancelPayload>("stage:speech_cancel", (ev) => {
    speechPlayer.handleCancel(ev.payload);
  });

  await listen<SpeechRuntimeStatus>("stage:speech_status", (ev) => {
    state.speechStatus = ev.payload;
    renderTopbarStatus();
    updateSpeakingHighlightOnly();
    updateStageStatusOnly();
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
    if (state.currentThread) {
      state.currentThread.stopped = ev.payload;
      renderThreadDetail();
    }
  });

  await listen<{ thread_id: string; message: string }>("stage:notice", (ev) => {
    showNotice(ev.payload.message);
  });
}

async function bootstrap(): Promise<void> {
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
  state.mascotAdapters = init.mascot_adapters;
  state.demoRunning = init.demo_running;

  els.dataDirNote.textContent = `JSONL正本保存先: ${state.dataDir}`;
  renderMcpCard();
  renderMascotAdapterList();
  renderApprovalBanner();
  renderParticipantsSidebar();
  renderStage();
  renderThreadList();
  renderTopbarStatus();

  if (state.threads.length > 0) {
    await selectThread(state.threads[0].thread_id);
  }

  speechPlayer.warmup();
}

void bootstrap();
