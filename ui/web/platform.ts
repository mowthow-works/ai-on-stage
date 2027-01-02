import type { StageReader, StageReaderControls } from "../src/platform/reader";
import type { SceneState } from "../src/types/stage";
import { call, changes, RequestError, scope as apiScope, snapshot, type Session, type Snapshot } from "./transport";
import { stageView } from "./stageView";
import { mountActions } from "./actions";
import * as historyView from "./history";
import { entrance, stopEffects } from "./entrance";
import * as media from "./media";
import { mountWebRecording, type WebRecordingController } from "./recording";
import {
  revokeAllCustomAvatarUrls,
  syncCustomAvatarsForScope,
} from "./participantPrefs";
import {
  buildServerSceneFromPatch,
  clearPersonalScene,
  deleteUserBackground,
  dismissServerSceneRevision,
  hasNewerServerScene,
  listUserBackgrounds,
  loadPersonalScene,
  resolveEffectiveWebScene,
  resolveUserMediaUrl,
  revokeAllMediaUrls,
  savePersonalScene,
  saveUserImage,
  saveUserVideo,
  updatePersonalBaseRevision,
  WEB_DEFAULT_SCENE,
  type SceneScope,
} from "./sceneStore";
import "./reader.css";

// Build-time replacement for the desktop entry point. Never forward IPC by name.
export async function invoke(): Promise<never> {
  throw new Error("Desktop command unavailable in the browser");
}
export async function listen(): Promise<never> {
  throw new Error("Desktop events unavailable in the browser");
}

const gate = () => location.replace(location.pathname);
const selected = () => location.hash.startsWith("#stage/") ? location.hash.slice(7) : "";
const approved = (s: Session) => !s.exited && (s.admission === "full" || s.admission === "observer");

const isCompactViewport = () => window.innerWidth <= 768 || window.innerHeight <= 540;
// Treat tablets with an attached mouse/trackpad (any-pointer: fine) as fine-pointer devices.
const isCoarseOnlyPointer = () =>
  typeof window.matchMedia === "function" &&
  !window.matchMedia("(any-pointer: fine)").matches &&
  window.matchMedia("(pointer: coarse)").matches;

let currentSession: Session | undefined;
let currentSnapshot: Snapshot | undefined;
let readerControls: StageReaderControls | undefined;
let speechModeToggleBtn: HTMLButtonElement | undefined;
let clearSharedBtn: HTMLButtonElement | undefined;
let sceneBannerEl: HTMLElement | undefined;
let refreshCurrentView: (() => void) | undefined;
let lastPresetBgId = WEB_DEFAULT_SCENE.background_id;
const conflictThreads = new Set<string>();
const failedSaveMessages = new Map<string, string>();
const personalEditGen = new Map<string, number>();

interface SharedSaveQueue {
  timer: number | null;
  inFlight: boolean;
  pendingPatch: Partial<SceneState> | null;
  scope: SceneScope;
  auth: Session;
  threadId: string;
  baseServerScene: Partial<SceneState> | null;
  baseRevision: number;
  fallbackPresetId: string;
  personalGenAtEdit: number;
}
const sharedSaveQueues = new Map<string, SharedSaveQueue>();

function genKey(scope: SceneScope, threadId: string): string {
  return `${scope.venueId}:${scope.eventId}:${scope.participantId}:${threadId || "lobby"}`;
}
function bumpPersonalGen(scope: SceneScope, threadId: string): number {
  const key = genKey(scope, threadId);
  const next = (personalEditGen.get(key) ?? 0) + 1;
  personalEditGen.set(key, next);
  return next;
}
function getPersonalGen(scope: SceneScope, threadId: string): number {
  return personalEditGen.get(genKey(scope, threadId)) ?? 0;
}

function showWebSceneError(message: string | null) {
  const errEl = document.getElementById("scene-edit-error");
  if (!errEl) return;
  if (message) {
    errEl.textContent = message;
    errEl.classList.remove("hidden");
  } else {
    errEl.textContent = "";
    errEl.classList.add("hidden");
  }
}

function currentSceneScope(): SceneScope | null {
  if (!currentSession) return null;
  return {
    venueId: currentSnapshot?.venue_id ?? "",
    eventId: currentSession.event_id,
    participantId: currentSession.participant_id,
  };
}

// Auto-publish on edit is restricted to the thread creator so delegated managers
// editing their own view never overwrite the shared thread initial scene accidentally.
function isThreadCreator(threadId: string | null): boolean {
  if (!threadId || !currentSession || !currentSnapshot?.stage) return false;
  const stage = currentSnapshot.stage;
  if (stage.thread_id !== threadId || stage.archived) return false;
  return currentSession.admission === "full" && stage.creator_id === currentSession.participant_id;
}

// Explicit clear of the shared initial scene is allowed for creator and managers/delegates.
function canControlThreadScene(threadId: string | null): boolean {
  if (!threadId || !currentSession || !currentSnapshot?.stage) return false;
  const stage = currentSnapshot.stage;
  if (stage.thread_id !== threadId || stage.archived) return false;
  return currentSnapshot.manager || isThreadCreator(threadId);
}

function currentServerScene(threadId: string | null): { scene: Partial<SceneState> | null; revision: number } {
  if (!threadId || !currentSnapshot?.stage || currentSnapshot.stage.thread_id !== threadId) {
    return { scene: null, revision: 0 };
  }
  return {
    scene: (currentSnapshot.stage.scene as Partial<SceneState> | null | undefined) ?? null,
    revision: currentSnapshot.stage.scene_revision ?? 0,
  };
}

function syncSceneEditControls(threadId: string | null) {
  const btn = document.getElementById("btn-scene-reset");
  const s = currentSceneScope();
  const hasPersonal = Boolean(s && loadPersonalScene(s, threadId ?? ""));
  const hasServer = Boolean(currentServerScene(threadId).scene);
  const creator = isThreadCreator(threadId);
  const canClearShared = canControlThreadScene(threadId) && hasServer;

  if (btn) {
    if (threadId && hasPersonal && hasServer) {
      btn.textContent = "↺ 初期値に戻す";
      btn.title = "個人設定を解除して共有初期値へ戻します";
    } else {
      btn.textContent = "↺ リセット";
      btn.title = "個人設定を既定へ戻します";
    }
  }
  if (clearSharedBtn) {
    clearSharedBtn.hidden = !canClearShared;
  }
  if (threadId && failedSaveMessages.has(threadId)) {
    showWebSceneError(failedSaveMessages.get(threadId)!);
  }

  const foot = document.querySelector<HTMLElement>("#scene-edit-bar .scene-edit-foot");
  if (foot) {
    let badge = document.getElementById("web-scene-edit-role");
    if (!badge) {
      badge = document.createElement("span");
      badge.id = "web-scene-edit-role";
      badge.className = "scene-edit-hint";
      foot.prepend(badge);
    }
    if (!threadId) {
      badge.textContent = "🏛 ロビーの個人設定を編集中（この端末のみ保存）";
    } else if (creator) {
      badge.textContent = "🌐 このスレッドの初期値を編集中（共有対象の変更は自動で反映されます）";
    } else if (hasPersonal) {
      badge.textContent = "👤 個人設定で上書き中（他の参加者には影響しません）";
    } else {
      badge.textContent = "👤 閲覧者として表示中（変更するとこの端末のみ上書きされます）";
    }
  }
}

function updateSceneUpdateBanner(threadId: string | null) {
  const banner = sceneBannerEl;
  if (!banner) return;
  banner.replaceChildren();
  banner.hidden = true;
  if (!threadId) return;
  const s = currentSceneScope();
  if (!s) return;
  const personal = loadPersonalScene(s, threadId);
  const { scene: serverScene, revision } = currentServerScene(threadId);
  const conflictNote = conflictThreads.has(threadId);
  const hasNewer = hasNewerServerScene(personal, revision);
  if (!conflictNote && (!hasNewer || isThreadCreator(threadId))) return;
  if (!conflictNote && !serverScene && revision === 0) return;

  const msg = document.createElement("span");
  msg.textContent = conflictNote
    ? "他のタブまたは管理者により舞台の初期値が更新されました（未保存の編集は維持しています）"
    : serverScene
      ? "作成者が舞台の初期値を更新しました"
      : "作成者または管理者が舞台の共有初期値を消去しました";
  const applyBtn = document.createElement("button");
  applyBtn.type = "button";
  applyBtn.className = "btn-mini";
  applyBtn.textContent = "適用する";
  applyBtn.onclick = () => {
    conflictThreads.delete(threadId);
    bumpPersonalGen(s, threadId);
    clearPersonalScene(s, threadId);
    const resolved = resolveEffectiveWebScene({
      personal: null,
      serverScene,
      isLobby: false,
      isCompactViewport: isCompactViewport(),
      currentLogOpen: readerControls?.getLogOpen(),
    });
    readerControls?.applyScene(resolved.scene);
    syncSceneEditControls(threadId);
    updateSceneUpdateBanner(threadId);
  };
  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "btn-mini";
  closeBtn.textContent = "×";
  closeBtn.setAttribute("aria-label", "通知を閉じる");
  closeBtn.onclick = () => {
    conflictThreads.delete(threadId);
    dismissServerSceneRevision(s, threadId, revision);
    banner.hidden = true;
  };
  banner.append(msg, applyBtn, closeBtn);
  banner.hidden = false;
}

function syncSceneFromSnapshot(
  prevRevision: number | undefined,
  data: Snapshot,
  threadId: string,
  switched: boolean,
) {
  if (!threadId || !data.stage) {
    syncSceneEditControls(null);
    updateSceneUpdateBanner(null);
    return;
  }
  const nextRevision = data.stage.scene_revision ?? 0;
  if (!switched && prevRevision !== undefined && nextRevision !== prevRevision) {
    const sc = currentSceneScope();
    const personal = sc ? loadPersonalScene(sc, threadId) : null;
    if (!personal) {
      const resolved = resolveEffectiveWebScene({
        personal: null,
        serverScene: (data.stage.scene as Partial<SceneState> | null | undefined) ?? null,
        isLobby: false,
        isCompactViewport: isCompactViewport(),
        currentLogOpen: readerControls?.getLogOpen(),
      });
      readerControls?.applyScene(resolved.scene);
    }
  }
  syncSceneEditControls(threadId);
  updateSceneUpdateBanner(threadId);
}

async function flushSharedSaveQueue(queueKey: string): Promise<void> {
  const queue = sharedSaveQueues.get(queueKey);
  if (!queue || queue.inFlight || !queue.pendingPatch) return;

  const patch = queue.pendingPatch;
  queue.pendingPatch = null;
  const sentGen = queue.personalGenAtEdit;
  const { hasSharedChanges, payload, usedPresetFallback } = buildServerSceneFromPatch(
    queue.baseServerScene,
    patch,
    queue.fallbackPresetId,
  );
  if (!hasSharedChanges) {
    if (!queue.pendingPatch && queue.timer === null) sharedSaveQueues.delete(queueKey);
    return;
  }
  if (usedPresetFallback && currentSession === queue.auth && selected() === queue.threadId) {
    showWebSceneError(
      "※ 端末から追加した背景画像・動画はこの端末のみに表示され、他の参加者にはプリセット背景が表示されます",
    );
  }

  queue.inFlight = true;
  let hadConflict = false;
  try {
    const res = await call<{ scene?: Record<string, unknown> | null; scene_revision?: number }>(
      "set_thread_scene",
      {
        ...apiScope(queue.auth, queue.threadId),
        scene: payload,
        expected_scene_revision: queue.baseRevision,
      },
    );
    const nextRev = typeof res.scene_revision === "number" ? res.scene_revision : queue.baseRevision;
    if (nextRev >= queue.baseRevision) {
      queue.baseRevision = nextRev;
      queue.baseServerScene = (res.scene as Partial<SceneState> | null | undefined) ?? null;
    }
    // Only advance shared snapshot cache forward; never overwrite a newer SSE revision.
    if (
      currentSession === queue.auth &&
      currentSnapshot?.stage?.thread_id === queue.threadId &&
      nextRev > (currentSnapshot.stage.scene_revision ?? 0)
    ) {
      currentSnapshot.stage.scene = res.scene ?? null;
      currentSnapshot.stage.scene_revision = nextRev;
    }
    // Only bump personal base_revision if no newer local edit or reset happened while in flight.
    if (getPersonalGen(queue.scope, queue.threadId) === sentGen) {
      updatePersonalBaseRevision(queue.scope, queue.threadId, nextRev);
    }
    if (currentSession === queue.auth) {
      conflictThreads.delete(queue.threadId);
      failedSaveMessages.delete(queue.threadId);
      if (selected() === queue.threadId) {
        if (!usedPresetFallback) showWebSceneError(null);
        syncSceneEditControls(queue.threadId);
        updateSceneUpdateBanner(queue.threadId);
      }
    }
  } catch (e) {
    if (currentSession === queue.auth) {
      if (e instanceof RequestError && e.status === 409) {
        hadConflict = true;
        // Record conflict regardless of current route so returning to the thread still surfaces it.
        conflictThreads.add(queue.threadId);
        if (selected() === queue.threadId) {
          updateSceneUpdateBanner(queue.threadId);
          refreshCurrentView?.();
        }
      } else {
        const msg =
          "共有初期値の保存に失敗しました（この端末の編集は維持されますが、他の参加者へは反映されていません）";
        failedSaveMessages.set(queue.threadId, msg);
        if (selected() === queue.threadId) {
          showWebSceneError(msg);
        }
      }
    }
  } finally {
    queue.inFlight = false;
    if (!hadConflict && queue.pendingPatch) {
      void flushSharedSaveQueue(queueKey);
    } else if (!queue.pendingPatch && queue.timer === null) {
      sharedSaveQueues.delete(queueKey);
    }
  }
}

function enqueueSharedSceneSave(params: {
  scope: SceneScope;
  auth: Session;
  threadId: string;
  baseServerScene: Partial<SceneState> | null;
  baseRevision: number;
  fallbackPresetId: string;
  patch: Partial<SceneState>;
  personalGenAtEdit: number;
}) {
  const queueKey = `${params.scope.venueId}:${params.scope.eventId}:${params.scope.participantId}:${params.threadId}`;
  let queue = sharedSaveQueues.get(queueKey);
  if (!queue) {
    queue = {
      timer: null,
      inFlight: false,
      pendingPatch: { ...params.patch },
      scope: params.scope,
      auth: params.auth,
      threadId: params.threadId,
      baseServerScene: params.baseServerScene,
      baseRevision: params.baseRevision,
      fallbackPresetId: params.fallbackPresetId,
      personalGenAtEdit: params.personalGenAtEdit,
    };
    sharedSaveQueues.set(queueKey, queue);
  } else {
    queue.pendingPatch = { ...(queue.pendingPatch ?? {}), ...params.patch };
    queue.fallbackPresetId = params.fallbackPresetId;
    queue.personalGenAtEdit = params.personalGenAtEdit;
    if (!queue.inFlight && params.baseRevision >= queue.baseRevision) {
      queue.baseRevision = params.baseRevision;
      queue.baseServerScene = params.baseServerScene;
    }
  }
  if (queue.timer !== null) {
    window.clearTimeout(queue.timer);
  }
  queue.timer = window.setTimeout(() => {
    const q = sharedSaveQueues.get(queueKey);
    if (!q) return;
    q.timer = null;
    void flushSharedSaveQueue(queueKey);
  }, 250);
}

function cancelAllSharedSaveQueues() {
  for (const q of sharedSaveQueues.values()) {
    if (q.timer !== null) window.clearTimeout(q.timer);
  }
  sharedSaveQueues.clear();
}

export const reader: StageReader = {
  select(id) {
    if (id && window.innerWidth <= 960) {
      document.getElementById("sidebar")?.classList.add("collapsed");
    }
    location.hash = id ? "stage/" + id : "";
  },

  scene: {
    resolveInitialScene(threadId) {
      const s = currentSceneScope();
      const personal = s ? loadPersonalScene(s, threadId ?? "") : null;
      const { scene: serverScene } = currentServerScene(threadId);
      const { scene } = resolveEffectiveWebScene({
        personal,
        serverScene,
        isLobby: !threadId,
        isCompactViewport: isCompactViewport(),
      });
      if (scene.background_kind === "preset") {
        lastPresetBgId = scene.background_id;
      }
      syncSceneEditControls(threadId);
      return scene;
    },

    saveScene(threadId, scene, patch) {
      // Pin venue/event/participant/thread/revision/creator status at edit time.
      const capturedScope = currentSceneScope();
      const capturedAuth = currentSession;
      if (!capturedScope || !capturedAuth) return;
      if (scene.background_kind === "preset") {
        lastPresetBgId = scene.background_id;
      }
      const { scene: capturedServerScene, revision: capturedRevision } = currentServerScene(threadId);
      const capturedIsCreator = isThreadCreator(threadId);
      const gen = bumpPersonalGen(capturedScope, threadId ?? "");

      // Save personal override synchronously so navigating away never drops the user's edit.
      const personalSaved = savePersonalScene(capturedScope, threadId ?? "", scene, capturedRevision);
      if (!personalSaved) {
        showWebSceneError(
          "このブラウザでは個人設定を保存できませんでした（表示は維持されますが、再読込後は復元されません）",
        );
      }
      syncSceneEditControls(threadId);

      if (threadId && capturedIsCreator) {
        enqueueSharedSceneSave({
          scope: capturedScope,
          auth: capturedAuth,
          threadId,
          baseServerScene: capturedServerScene,
          baseRevision: capturedRevision,
          fallbackPresetId: lastPresetBgId,
          patch,
          personalGenAtEdit: gen,
        });
      }
    },

    async resetScene(threadId) {
      // Personal reset only clears the viewer's own local override and restores creator's initial scene (or default).
      const s = currentSceneScope();
      if (s) {
        bumpPersonalGen(s, threadId ?? "");
        clearPersonalScene(s, threadId ?? "");
      }
      const { scene: serverScene } = currentServerScene(threadId);
      const { scene } = resolveEffectiveWebScene({
        personal: null,
        serverScene,
        isLobby: !threadId,
        isCompactViewport: isCompactViewport(),
        currentLogOpen: readerControls?.getLogOpen(),
      });
      syncSceneEditControls(threadId);
      updateSceneUpdateBanner(threadId);
      return scene;
    },

    async listBackgrounds() {
      const s = currentSceneScope();
      return s ? listUserBackgrounds(s) : [];
    },

    async uploadImage(file) {
      const s = currentSceneScope();
      if (!s) throw new Error("セッションが確立されていません");
      return saveUserImage(s, file);
    },

    async uploadVideo(file, meta) {
      const s = currentSceneScope();
      if (!s) throw new Error("セッションが確立されていません");
      return saveUserVideo(s, file, meta);
    },

    async deleteBackground(backgroundId) {
      const s = currentSceneScope();
      if (!s) return;
      await deleteUserBackground(s, backgroundId);
    },

    async resolveMediaUrl(backgroundId, kind) {
      const s = currentSceneScope();
      if (!s) return null;
      return resolveUserMediaUrl(s, backgroundId, kind);
    },

    hasAvatarSprites(participantId) {
      return Boolean(currentSnapshot?.avatars.some((a) => a.participant_id === participantId));
    },

    onSceneApplied(scene) {
      if (speechModeToggleBtn) {
        speechModeToggleBtn.textContent =
          scene.speech_display_mode === "subtitle" ? "💬 言葉: 下部字幕" : "💬 言葉: 吹き出し";
      }
    },
  },

  async start(render, speech, controls) {
    readerControls = controls;
    const status = document.createElement("span");
    status.className = "pill";
    status.role = "status";
    const classic = document.createElement("a");
    classic.className = "btn-secondary";
    classic.textContent = "従来画面";
    const voice = document.createElement("select");
    voice.id = "voice";
    voice.className = "btn-secondary";
    voice.setAttribute("aria-label", "音声モード");
    voice.title = "本人音声が遅れた場合は chibi-tts を使用します。読み上げモデルは初回に外部から取得します。";
    voice.add(new Option("本人音声優先", "original"));
    voice.add(new Option("chibi-tts のみ", "chibi"));
    voice.add(new Option("音声なし", "mute"));
    const enable = document.createElement("button");
    enable.className = "btn-secondary";
    enable.id = "enableVoice";
    enable.textContent = "音声を有効にする";
    const speechModeBtn = document.createElement("button");
    speechModeToggleBtn = speechModeBtn;
    speechModeBtn.type = "button";
    speechModeBtn.id = "btn-web-speech-mode";
    speechModeBtn.className = "btn-secondary";
    speechModeBtn.textContent = "💬 言葉: 吹き出し";
    speechModeBtn.onclick = () => {
      const cur = readerControls?.getSpeechMode() ?? "bubble";
      readerControls?.setSpeechMode(cur === "bubble" ? "subtitle" : "bubble");
    };
    const refresh = document.createElement("button");
    refresh.type = "button";
    refresh.className = "btn-secondary reader-refresh";
    refresh.textContent = "更新";

    // Explicit clear button for server-shared thread initial scene (creator / manager only).
    const clearShared = document.createElement("button");
    clearSharedBtn = clearShared;
    clearShared.type = "button";
    clearShared.id = "btn-web-clear-shared-scene";
    clearShared.className = "btn-mini";
    clearShared.textContent = "🗑 共有初期値を消去";
    clearShared.title = "このスレッドの共有初期値を消去して全員の既定へ戻します";
    clearShared.hidden = true;
    clearShared.onclick = async () => {
      const capturedThreadId = selected() || null;
      const capturedScope = currentSceneScope();
      const capturedAuth = currentSession;
      if (!capturedThreadId || !capturedScope || !capturedAuth || !canControlThreadScene(capturedThreadId)) return;
      if (!window.confirm("このスレッドの共有初期値を消去して既定へ戻しますか？")) return;
      const capturedExpected = currentServerScene(capturedThreadId).revision;
      const queueKey = `${capturedScope.venueId}:${capturedScope.eventId}:${capturedScope.participantId}:${capturedThreadId}`;
      let queue = sharedSaveQueues.get(queueKey);
      if (!queue) {
        queue = {
          timer: null,
          inFlight: false,
          pendingPatch: null,
          scope: capturedScope,
          auth: capturedAuth,
          threadId: capturedThreadId,
          baseServerScene: currentServerScene(capturedThreadId).scene,
          baseRevision: capturedExpected,
          fallbackPresetId: lastPresetBgId,
          personalGenAtEdit: getPersonalGen(capturedScope, capturedThreadId),
        };
        sharedSaveQueues.set(queueKey, queue);
      }
      if (queue.inFlight) return;
      if (queue.timer !== null) {
        window.clearTimeout(queue.timer);
        queue.timer = null;
      }
      // Snapshot pre-clear edits separately so edits made DURING the clear request
      // accumulate in queue.pendingPatch and flush after clear completes using the new revision.
      const preClearPatch = queue.pendingPatch;
      queue.pendingPatch = null;
      queue.inFlight = true;
      let hadConflict = false;
      try {
        const res = await call<{ scene?: Record<string, unknown> | null; scene_revision?: number }>(
          "set_thread_scene",
          {
            ...apiScope(capturedAuth, capturedThreadId),
            scene: null,
            expected_scene_revision: capturedExpected,
          },
        );
        const nextRev = typeof res.scene_revision === "number" ? res.scene_revision : capturedExpected;
        if (nextRev >= queue.baseRevision) {
          queue.baseRevision = nextRev;
          queue.baseServerScene = null;
        }
        if (
          currentSession === capturedAuth &&
          currentSnapshot?.stage?.thread_id === capturedThreadId &&
          nextRev > (currentSnapshot.stage.scene_revision ?? 0)
        ) {
          currentSnapshot.stage.scene = null;
          currentSnapshot.stage.scene_revision = nextRev;
        }
        if (currentSession === capturedAuth) {
          conflictThreads.delete(capturedThreadId);
          failedSaveMessages.delete(capturedThreadId);
        }
        // Only update visible stage if we are still on the exact captured session and thread.
        // Resolve using the latest snapshot scene (never hardcoded null) so a newer SSE revision is never rolled back.
        if (currentSession === capturedAuth && selected() === capturedThreadId) {
          const personal = loadPersonalScene(capturedScope, capturedThreadId);
          if (!personal) {
            const latestServer = currentServerScene(capturedThreadId).scene;
            const resolved = resolveEffectiveWebScene({
              personal: null,
              serverScene: latestServer,
              isLobby: false,
              isCompactViewport: isCompactViewport(),
              currentLogOpen: readerControls?.getLogOpen(),
            });
            readerControls?.applyScene(resolved.scene);
          }
          syncSceneEditControls(capturedThreadId);
          updateSceneUpdateBanner(capturedThreadId);
        }
      } catch (e) {
        // Restore pre-clear edits underneath any edits made while clear was in flight.
        if (preClearPatch) {
          queue.pendingPatch = { ...preClearPatch, ...(queue.pendingPatch ?? {}) };
        }
        if (currentSession === capturedAuth) {
          if (e instanceof RequestError && e.status === 409) {
            hadConflict = true;
            conflictThreads.add(capturedThreadId);
            if (selected() === capturedThreadId) {
              updateSceneUpdateBanner(capturedThreadId);
              refreshCurrentView?.();
            }
          } else {
            const msg = "共有初期値の消去に失敗しました（通信状況を確認してください）";
            failedSaveMessages.set(capturedThreadId, msg);
            if (selected() === capturedThreadId) {
              showWebSceneError(msg);
            }
          }
        }
      } finally {
        queue.inFlight = false;
        if (!hadConflict && queue.pendingPatch && queue.timer === null) {
          void flushSharedSaveQueue(queueKey);
        } else if (!queue.pendingPatch && queue.timer === null) {
          sharedSaveQueues.delete(queueKey);
        }
      }
    };
    document.getElementById("btn-scene-reset")?.after(clearShared);

    // Compact overflow menu ("⋯") for narrow viewports.
    const moreWrap = document.createElement("div");
    moreWrap.className = "web-more-wrap";
    const moreBtn = document.createElement("button");
    moreBtn.type = "button";
    moreBtn.id = "btn-web-more";
    moreBtn.className = "btn-secondary";
    moreBtn.textContent = "⋯";
    moreBtn.setAttribute("aria-label", "その他の操作");
    moreBtn.setAttribute("aria-expanded", "false");
    const moreMenu = document.createElement("div");
    moreMenu.className = "web-more-menu hidden";
    moreMenu.id = "web-more-menu";
    moreMenu.setAttribute("role", "menu");
    moreWrap.append(moreBtn, moreMenu);

    const setMoreOpen = (open: boolean) => {
      moreMenu.classList.toggle("hidden", !open);
      moreBtn.setAttribute("aria-expanded", String(open));
    };
    moreBtn.onclick = (ev) => {
      ev.stopPropagation();
      setMoreOpen(moreMenu.classList.contains("hidden"));
    };
    document.addEventListener("click", (ev) => {
      if (!moreWrap.contains(ev.target as Node)) setMoreOpen(false);
    });
    window.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape") setMoreOpen(false);
    });

    const topActions = document.querySelector<HTMLElement>(".top-actions")!;
    document.querySelector(".top-info")!.append(status);
    topActions.prepend(voice, enable, classic, refresh);
    topActions.append(moreWrap);

    const sceneBanner = document.createElement("div");
    sceneBannerEl = sceneBanner;
    sceneBanner.className = "web-scene-banner";
    sceneBanner.id = "web-scene-banner";
    sceneBanner.role = "status";
    sceneBanner.hidden = true;
    document.querySelector(".topbar")!.after(sceneBanner);

    const mobileRecHint = document.createElement("div");
    mobileRecHint.className = "web-mobile-rec-hint";
    mobileRecHint.id = "web-mobile-rec-hint";
    mobileRecHint.textContent = "📱 録画は端末の画面収録をご利用ください";

    const syncViewportLayout = () => {
      const compact = isCompactViewport();
      const coarseOnly = isCoarseOnlyPointer();
      document.body.classList.toggle("web-compact", compact);
      document.body.classList.toggle("web-coarse-edit", !compact && coarseOnly);
      const backBtn = document.getElementById("btn-back-to-lobby");
      if (backBtn) {
        backBtn.textContent = compact ? "🏛 ロビー" : "🏛 ロビーへ戻る";
        backBtn.setAttribute("aria-label", "ロビーへ戻る");
      }
      if (compact) {
        readerControls?.setEditMode(false);
        const cur = readerControls?.getSpeechMode() ?? "bubble";
        speechModeBtn.textContent = cur === "subtitle" ? "💬 言葉: 下部字幕" : "💬 言葉: 吹き出し";
        classic.hidden = true;
        classic.remove();
        moreMenu.append(speechModeBtn, voice, refresh, mobileRecHint);
      } else {
        setMoreOpen(false);
        speechModeBtn.remove();
        mobileRecHint.remove();
        classic.hidden = false;
        topActions.prepend(voice, enable, classic, refresh);
      }
      media.syncEnableButtonLabel();
    };
    syncViewportLayout();
    window.addEventListener("resize", syncViewportLayout);

    media.bind(voice, enable, () =>
      Array.from(document.querySelectorAll<HTMLElement>("#stage-grid .stage-card[data-participant-id]"), card => ({
        pid: card.dataset.participantId!,
        img: card.querySelector<HTMLImageElement>(".stage-avatar img")!,
        offline: card.dataset.visualState === "offline",
        card,
      })),
    );
    media.onSpeechDisplay(speech);
    let playback: { id: string; historyThrough: number; latest: number } | undefined;
    function stopPlayback() {
      playback = undefined;
      media.reset();
    }
    function syncPlayback(data: Snapshot, auth: Session, id: string) {
      const latest = data.stage?.latest_res_no ?? 0;
      // First snapshot after navigation or reconnect is history. A refresh
      // after a local action, however, can beat the SSE for that same post.
      playback ??= { id, historyThrough: latest, latest };
      media.sync(data, auth, id, playback.historyThrough);
      for (const post of data.stage?.posts ?? []) {
        if (!post.withdrawn && post.res_no > playback.latest) media.speak(post);
      }
      playback.latest = latest;
    }

    let active: AbortController | undefined;
    let session: Session | undefined;
    let timer: number | undefined;
    let loadedMediaScope = "";
    const actions = mountActions(() => void load(), id => reader.select(id), () => {
      void recording.stopForTransition().finally(() => {
        reset();
        gate();
      });
    });
    const recording: WebRecordingController = mountWebRecording({
      getSnapshot: () => controls!.getRecordingSnapshot(),
      showNotice: (msg) => {
        const noticeEl = document.querySelector<HTMLElement>(".web-notice");
        if (noticeEl) noticeEl.textContent = msg;
      },
    });
    const panels = document.querySelectorAll<HTMLElement>(".center, #sidebar");

    function reset() {
      cancelAllSharedSaveQueues();
      void recording.stopForTransition();
      recording.sync(undefined, undefined);
      stopEffects();
      stopPlayback();
      actions.clear();
      revokeAllMediaUrls();
      revokeAllCustomAvatarUrls();
      media.setParticipantAudioScope(null);
      panels.forEach(panel => panel.inert = false);
      active?.abort();
      window.clearInterval(timer);
      session = undefined;
      currentSession = undefined;
      currentSnapshot = undefined;
      loadedMediaScope = "";
      conflictThreads.clear();
      failedSaveMessages.clear();
      sceneBanner.hidden = true;
      document.body.classList.remove("reader-ready");
    }

    let arrival = location.hash === "#arrival";
    if (arrival) history.replaceState(null, "", location.pathname + location.search);

    function ended() {
      reset();
      window.removeEventListener("hashchange", load);
      document.body.classList.remove("immersive-mode");
      status.textContent = "参加状態が変わりました";
      document.body.classList.add("reader-error");
      refresh.textContent = "現在の会場を開く";
      refresh.onclick = gate;
    }

    async function heartbeat(auth: Session) {
      try {
        const s = await call("heartbeat", { session_id: auth.session_id });
        if (session === auth && (!approved(s) || s.generation !== auth.generation ||
            s.event_id !== auth.event_id || s.admission !== auth.admission)) void load();
      } catch (e) {
        if (session === auth && e instanceof RequestError) void load();
      }
    }

    async function syncUserBackgrounds(auth: Session, venueId: string) {
      const key = `${venueId}:${auth.event_id}:${auth.participant_id}`;
      if (loadedMediaScope === key) return;
      loadedMediaScope = key;
      const items = await listUserBackgrounds({
        venueId,
        eventId: auth.event_id,
        participantId: auth.participant_id,
      });
      if (currentSession === auth) {
        readerControls?.setBackgrounds(items);
      }
    }

    async function load() {
      active?.abort();
      stopEffects();
      const { signal } = active = new AbortController();
      const id = selected();
      const current = () => !signal.aborted && selected() === id;
      if (playback?.id !== id) {
        // Stop and download any active recording BEFORE clearing playback or switching stage DOM.
        await recording.stopForTransition("舞台を切り替えたため録画を停止し、ダウンロードを開始しました");
        if (!current()) return;
        stopPlayback();
      }
      panels.forEach(panel => panel.inert = true);
      classic.href = location.pathname + "?view=classic" + location.hash;
      status.textContent = "読み込み中";
      let resume = !session;
      while (current()) {
        try {
          if (!session || resume) {
            const s = await call("status");
            if (!current()) return;
            if (!approved(s)) {
              reset();
              return gate();
            }
            if (session && (session.generation !== s.generation || session.event_id !== s.event_id ||
                session.participant_id !== s.participant_id)) return ended();
            const auth = await call("resume", { event_id: s.event_id, generation: s.generation });
            if (!current()) return;
            if (!approved(auth) || auth.participant_id !== s.participant_id) return ended();
            window.clearInterval(timer);
            session = auth;
            currentSession = auth;
            timer = window.setInterval(() => void heartbeat(auth), 15000);
            resume = false;
          }
          const auth = session;
          const prevRevision =
            currentSnapshot?.stage?.thread_id === id ? currentSnapshot.stage.scene_revision : undefined;
          const wasSameThread =
            document.body.classList.contains("reader-ready") &&
            (currentSnapshot?.stage?.thread_id ?? "") === id;
          let data = await snapshot(auth, id, signal);
          if (!current()) return;
          currentSnapshot = data;
          const prefScope = {
            venueId: data.venue_id ?? "",
            eventId: auth.event_id,
            viewerId: auth.participant_id,
          };
          media.setParticipantAudioScope(prefScope);
          await Promise.all([
            syncUserBackgrounds(auth, data.venue_id ?? ""),
            syncCustomAvatarsForScope(prefScope),
          ]);
          if (!current()) return;
          render(stageView(data));
          actions.render(auth, data);
          syncPlayback(data, auth, id);
          syncSceneFromSnapshot(prevRevision, data, id, !wasSameThread);
          recording.sync(auth, data);
          status.textContent = "接続中 • LIVE";
          document.body.classList.remove("reader-error");
          document.body.classList.add("reader-ready");
          panels.forEach(panel => panel.inert = false);
          const me = data.members.find(m => m.participant_id === auth.participant_id);
          if (arrival && me) entrance(me, id);
          arrival = false;

          for await (const { venueSeq, change } of changes(auth, id, data.venue_seq, signal, true)) {
            if (!current()) return;
            // Filtered events can skip numbers. The server signals actual gaps with reset.
            if (venueSeq <= data.venue_seq) continue;
            const thread = data.threads.find(t => t.thread_id === change.thread_id);
            if (change.kind === "summary" && thread) {
              thread.latest_res_no = change.count;
              thread.updated_at = change.updated_at;
              data.venue_seq = venueSeq;
              historyView.onVenueChange(venueSeq);
              render(stageView(data), true);
              continue;
            }
            if (change.kind === "withdrawn" && change.thread_id === id && change.post) {
              media.cancelPost(change.post.post_id);
              historyView.invalidate();
            }
            const previous = data;
            if (change.kind === "posted" && thread && data.stage && change.thread_id === id &&
                change.post.res_no === data.stage.latest_res_no + 1) {
              thread.latest_res_no = change.post.res_no;
              thread.updated_at = change.post.created_at;
              data = { ...data, venue_seq: venueSeq, server_ms: change.server_ms, playback: change.playback,
                stage: { ...data.stage, latest_res_no: thread.latest_res_no,
                  posts: [...data.stage.posts, change.post].slice(-100) } };
            } else {
              data = await snapshot(auth, id, signal);
              if (!current()) return;
            }
            currentSnapshot = data;
            render(stageView(data));
            actions.render(auth, data);
            syncPlayback(data, auth, id);
            syncSceneFromSnapshot(previous.stage?.scene_revision, data, id, false);
            recording.sync(auth, data);
            if (!id && previous.members !== data.members) {
              const newcomer = data.members.find(m => m.online && !m.exited &&
                !previous.members.some(old => old.participant_id === m.participant_id && !old.exited));
              if (newcomer) entrance(newcomer, id);
            }
          }
        } catch (e) {
          if (!current()) return;
          const isReset = e instanceof Error && e.message === "reset";
          const isEnd = e instanceof Error && e.message === "end";
          const isFatalStatus =
            e instanceof RequestError && [400, 401, 403, 404, 409].includes(e.status);
          if (isEnd || isFatalStatus) {
            await recording.stopForTransition("通信状態が変わったため録画を停止し、ダウンロードを開始しました");
            if (!current()) return;
            stopPlayback();
          }
          stopEffects();
          arrival = false;
          if (e instanceof RequestError && id && [400, 404].includes(e.status)) return reader.select("");
          if (isReset) continue;
          if (e instanceof RequestError && [401, 403, 409].includes(e.status)) {
            if (resume) {
              reset();
              return gate();
            }
            resume = true;
          }
          if (isEnd) resume = true;
          if (resume) {
            window.clearInterval(timer);
            document.body.classList.remove("reader-ready");
          }
          status.textContent = "再接続中…";
          document.body.classList.add("reader-error");
          await new Promise(resolve => setTimeout(resolve, 1000));
        }
      }
    }

    refreshCurrentView = () => void load();
    document.getElementById("btn-back-to-lobby")!.onclick = () => reader.select("");
    refresh.onclick = document.getElementById("btn-refresh-threads")!.onclick = () => void load();
    window.addEventListener("hashchange", load);
    window.addEventListener("pagehide", () => {
      recording.handlePageHide();
      revokeAllCustomAvatarUrls();
      reset();
    });
    window.addEventListener("pageshow", e => { if (e.persisted) void load(); });
    await load();
  },
};
