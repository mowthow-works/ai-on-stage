import {
  pickSupportedRecordingMime,
  StageRecorder,
  type RecordingQualityPreset,
  type StageRecordingSnapshot,
} from "../src/stage/stageRecorder";
import { createWebRecordingSink } from "./recorderSink";
import {
  acquireRecordingAudioStream,
  hasActiveOrPendingSpeech,
  onSpeechIdle,
  releaseRecordingAudioStream,
} from "./media";
import { loadAllParticipantAudioPrefs } from "./participantPrefs";
import { admin, call, RequestError, scope as apiScope, snapshot, type Session, type Snapshot } from "./transport";

const QUALITY_STORAGE_KEY = "ai_on_stage_web_rec_quality_v1";
const DEFAULT_LEASE_HEARTBEAT_MS = 5_000;
const DEFAULT_LEASE_TTL_MS = 20_000;
const MAX_RECORDING_DURATION_MS = 60 * 60 * 1000;

type RecordingPhase = "idle" | "starting" | "recording" | "stopping";

interface ActiveLease {
  auth: Session;
  threadId: string;
  recordingId: string;
  validUntilMs: number;
}

function loadQualityPreset(): RecordingQualityPreset {
  try {
    const raw = window.localStorage.getItem(QUALITY_STORAGE_KEY);
    if (raw === "high" || raw === "ultra") return raw;
  } catch {
    // ignore
  }
  return "standard";
}

function saveQualityPreset(preset: RecordingQualityPreset) {
  try {
    window.localStorage.setItem(QUALITY_STORAGE_KEY, preset);
  } catch {
    // ignore
  }
}

function formatDuration(secs: number): string {
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

export function isPcRecordingEnvironment(): boolean {
  if (window.innerWidth <= 768 || window.innerHeight <= 540) return false;
  if (typeof window.matchMedia === "function" && !window.matchMedia("(any-pointer: fine)").matches) {
    return false;
  }
  if (typeof MediaRecorder === "undefined") return false;
  if (typeof HTMLCanvasElement === "undefined" || typeof HTMLCanvasElement.prototype.captureStream !== "function") {
    return false;
  }
  return pickSupportedRecordingMime() !== null;
}

export function canRecordStage(auth: Session | undefined, data: Snapshot | undefined): boolean {
  if (!auth || !data?.stage) return false;
  const stage = data.stage;
  if (stage.archived || stage.state === "closed") return false;
  return data.manager || (auth.admission === "full" && stage.creator_id === auth.participant_id);
}

export interface WebRecordingController {
  sync(auth: Session | undefined, data: Snapshot | undefined): void;
  stopForTransition(reason?: string): Promise<void>;
  handlePageHide(): void;
  isRecording(): boolean;
}

export function mountWebRecording(params: {
  getSnapshot: () => StageRecordingSnapshot;
  showNotice: (msg: string) => void;
  softLimitBytes?: number;
  hardLimitBytes?: number;
}): WebRecordingController {
  const btnTop = document.getElementById("btn-live-record-toggle") as HTMLButtonElement | null;
  const btnImmersive = document.getElementById("btn-immersive-record") as HTMLButtonElement | null;
  const pillTop = document.getElementById("rec-status-pill");
  const pillImmersive = document.getElementById("immersive-rec-pill");

  const qualitySelect = document.createElement("select");
  qualitySelect.id = "web-rec-quality";
  qualitySelect.className = "btn-secondary web-rec-quality";
  qualitySelect.setAttribute("aria-label", "録画画質");
  qualitySelect.title = "録画画質（720p）を選択します";
  qualitySelect.add(new Option("画質: 標準", "standard"));
  qualitySelect.add(new Option("画質: 高画質", "high"));
  qualitySelect.add(new Option("画質: 最高画質", "ultra"));
  qualitySelect.value = loadQualityPreset();
  qualitySelect.onchange = () => {
    const val = qualitySelect.value as RecordingQualityPreset;
    saveQualityPreset(val);
  };
  btnTop?.before(qualitySelect);
  const muteHintBadge = document.createElement("span");
  muteHintBadge.id = "web-rec-mute-hint";
  muteHintBadge.className = "web-rec-mute-hint";
  muteHintBadge.hidden = true;
  btnTop?.before(muteHintBadge);
  window.addEventListener("web:participant-prefs-changed", () => renderUi());

  const winOverrides = (window as unknown as {
    __STAGE_REC_LIMITS__?: {
      softLimitBytes?: number;
      hardLimitBytes?: number;
      heartbeatMs?: number;
      leaseTtlMs?: number;
    };
  }).__STAGE_REC_LIMITS__;

  const heartbeatIntervalMs = winOverrides?.heartbeatMs ?? DEFAULT_LEASE_HEARTBEAT_MS;
  const leaseTtlMs = winOverrides?.leaseTtlMs ?? DEFAULT_LEASE_TTL_MS;

  let latestAuth: Session | undefined;
  let latestData: Snapshot | undefined;
  let phase: RecordingPhase = "idle";
  let startAttemptSeq = 0;
  let activeLease: ActiveLease | null = null;
  let heartbeatTimer: number | null = null;
  let heartbeatInFlight = false;
  let maxDurationTimer: number | null = null;
  let closeDrainTimer: number | null = null;
  let closeDrainTailTimer: number | null = null;
  let unsubscribeIdle: (() => void) | null = null;
  let closingDrain = false;
  let elapsedSecs = 0;
  let localStopPromise: Promise<void> | null = null;

  const sink = createWebRecordingSink({
    softLimitBytes: params.softLimitBytes ?? winOverrides?.softLimitBytes,
    hardLimitBytes: params.hardLimitBytes ?? winOverrides?.hardLimitBytes,
    onSoftLimit: () => {
      void stopRecording("録画サイズが上限に近づいたため自動停止し、ダウンロードを開始しました");
    },
  });

  const recorder = new StageRecorder({
    getSnapshot: params.getSnapshot,
    getQualityPreset: () => (qualitySelect.value as RecordingQualityPreset) || "standard",
    acquireAudioStream: acquireRecordingAudioStream,
    releaseAudioStream: releaseRecordingAudioStream,
    sink,
    onTick: (secs) => {
      elapsedSecs = secs;
      renderUi();
    },
    onError: (detail) => {
      params.showNotice(`⚠️ ${detail}`);
      void stopRecording();
    },
  });

  function clearCloseDrain() {
    closingDrain = false;
    if (closeDrainTimer !== null) {
      window.clearTimeout(closeDrainTimer);
      closeDrainTimer = null;
    }
    if (closeDrainTailTimer !== null) {
      window.clearTimeout(closeDrainTailTimer);
      closeDrainTailTimer = null;
    }
    if (unsubscribeIdle) {
      unsubscribeIdle();
      unsubscribeIdle = null;
    }
  }

  function clearTimers() {
    if (heartbeatTimer !== null) {
      window.clearInterval(heartbeatTimer);
      heartbeatTimer = null;
    }
    heartbeatInFlight = false;
    if (maxDurationTimer !== null) {
      window.clearTimeout(maxDurationTimer);
      maxDurationTimer = null;
    }
    clearCloseDrain();
  }

  function beginCloseDrain(data: Snapshot) {
    if (closingDrain || phase !== "recording") return;
    closingDrain = true;
    // Server trigger clears recording_leases on thread close; stop heartbeats so 409 won't cut off local drain.
    if (heartbeatTimer !== null) {
      window.clearInterval(heartbeatTimer);
      heartbeatTimer = null;
    }
    heartbeatInFlight = false;

    const nowMs = Date.now();
    const remainingPlaybackMs = (data.playback ?? []).reduce((maxMs, clip) => {
      const endMs = clip.start - data.offset + clip.duration;
      return Math.max(maxMs, endMs - nowMs);
    }, 0);

    const scheduleTailStop = () => {
      if (!closingDrain || phase !== "recording") return;
      if (closeDrainTailTimer !== null) return;
      closeDrainTailTimer = window.setTimeout(() => {
        closeDrainTailTimer = null;
        if (!closingDrain || phase !== "recording") return;
        if (hasActiveOrPendingSpeech()) return;
        void stopRecording("閉会後の読み上げが完了したため録画を停止し、ダウンロードを開始しました");
      }, 700);
    };

    unsubscribeIdle = onSpeechIdle(() => {
      scheduleTailStop();
    });

    // Safety cap: guarantee recording stops even if audio never reports idle.
    const maxDrainMs = Math.min(60_000, Math.max(8_000, Math.ceil(remainingPlaybackMs) + 4_000));
    closeDrainTimer = window.setTimeout(() => {
      closeDrainTimer = null;
      if (!closingDrain || phase !== "recording") return;
      void stopRecording("閉会したため録画を停止し、ダウンロードを開始しました");
    }, maxDrainMs);

    if (!hasActiveOrPendingSpeech() && remainingPlaybackMs <= 0) {
      scheduleTailStop();
    }
  }

  function renderUi() {
    const isRec = phase === "recording";
    const isBusy = phase === "starting" || phase === "stopping";
    const remoteRecording = Boolean(latestData?.stage?.recording_active);
    const eligible = isPcRecordingEnvironment() && canRecordStage(latestAuth, latestData);

    document.body.classList.toggle("web-recording-active", isRec || isBusy);
    document.body.classList.toggle("web-recording-eligible", eligible);

    const mutedCount =
      latestAuth && latestData
        ? Object.values(
            loadAllParticipantAudioPrefs({
              venueId: latestData.venue_id ?? "",
              eventId: latestAuth.event_id,
              viewerId: latestAuth.participant_id,
            }),
          ).filter((p) => p.muted).length
        : 0;
    const recHint =
      mutedCount > 0
        ? `舞台を録画します（※あなたの個人ミュート・話者設定は録画音声にも反映されます／現在 ${mutedCount} 名ミュート中）`
        : "舞台を録画します（※あなたの個人ミュート・話者設定は録画音声にも反映されます）";
    const showButtons = isRec || isBusy || eligible;
    if (btnTop) {
      btnTop.hidden = !showButtons;
      btnTop.disabled = isBusy;
      btnTop.textContent = isRec ? "■ 録画停止" : phase === "stopping" ? "保存中…" : "🎥 録画";
      btnTop.title = isRec ? "録画を停止して端末へ保存します" : recHint;
      btnTop.classList.toggle("is-recording", isRec);
      btnTop.setAttribute("aria-pressed", String(isRec));
    }
    if (btnImmersive) {
      btnImmersive.hidden = !showButtons;
      btnImmersive.disabled = isBusy;
      btnImmersive.textContent = isRec ? "■ 停止" : phase === "stopping" ? "保存中…" : "🎥 録画";
      btnImmersive.title = isRec ? "録画を停止して端末へ保存します" : recHint;
      btnImmersive.classList.toggle("is-recording", isRec);
      btnImmersive.setAttribute("aria-pressed", String(isRec));
    }
    qualitySelect.hidden = !eligible || isRec || isBusy;
    qualitySelect.disabled = isRec || isBusy;
    muteHintBadge.hidden = !showButtons || mutedCount === 0;
    if (mutedCount > 0) {
      muteHintBadge.textContent = `🔇 ${mutedCount}名ミュート中（録画反映）`;
      muteHintBadge.title = recHint;
    }

    const showPill = isRec || remoteRecording;
    const pillText = isRec ? `🔴 REC ${formatDuration(elapsedSecs)}` : "🔴 録画中";
    for (const pill of [pillTop, pillImmersive]) {
      if (!pill) continue;
      pill.classList.toggle("hidden", !showPill);
      if (showPill) pill.textContent = pillText;
    }
  }

  function releaseServerLeaseDetached(lease: { auth: Session; threadId: string; recordingId: string }) {
    void call("stop_recording", {
      ...apiScope(lease.auth, lease.threadId),
      recording_id: lease.recordingId,
    }).catch(() => {
      // Best-effort release; server TTL cleans up if offline.
    });
  }

  async function startRecording() {
    if (phase !== "idle" || localStopPromise) return;
    const auth = latestAuth;
    const data = latestData;
    const threadId = data?.stage?.thread_id;
    if (!auth || !data || !threadId || !canRecordStage(auth, data) || !isPcRecordingEnvironment()) {
      return;
    }

    phase = "starting";
    const myAttempt = ++startAttemptSeq;
    renderUi();

    const recordingId = `rec_${crypto.randomUUID().slice(0, 16)}`;
    let leaseAcquired = false;
    try {
      const startSentAt = Date.now();
      const startRes = await call<{ ttl_seconds?: number }>("start_recording", {
        ...apiScope(auth, threadId),
        recording_id: recordingId,
      });
      leaseAcquired = true;
      const startTtlMs =
        winOverrides?.leaseTtlMs ??
        (typeof startRes.ttl_seconds === "number" ? startRes.ttl_seconds * 1000 : leaseTtlMs);
      const initialValidUntilMs = startSentAt + startTtlMs;

      // Verify attempt/session/thread AND that the lease has not already expired during slow response delivery.
      if (
        phase !== "starting" ||
        startAttemptSeq !== myAttempt ||
        latestAuth !== auth ||
        latestData?.stage?.thread_id !== threadId ||
        !canRecordStage(latestAuth, latestData) ||
        Date.now() >= initialValidUntilMs
      ) {
        releaseServerLeaseDetached({ auth, threadId, recordingId });
        if (startAttemptSeq === myAttempt && phase === "starting") {
          phase = "idle";
          renderUi();
        }
        return;
      }

      await recorder.start(threadId, "live");

      // Re-check after async recorder.start() in case a transition or expiry occurred during startup.
      if (
        phase !== "starting" ||
        startAttemptSeq !== myAttempt ||
        latestAuth !== auth ||
        latestData?.stage?.thread_id !== threadId ||
        Date.now() >= initialValidUntilMs
      ) {
        await recorder.stopAndSave(true).catch(() => {});
        releaseServerLeaseDetached({ auth, threadId, recordingId });
        if (startAttemptSeq === myAttempt && phase === "starting") {
          phase = "idle";
          renderUi();
        }
        return;
      }

      const lease: ActiveLease = {
        auth,
        threadId,
        recordingId,
        validUntilMs: initialValidUntilMs,
      };
      activeLease = lease;
      phase = "recording";
      elapsedSecs = 0;

      const tickMs = Math.min(heartbeatIntervalMs, Math.max(250, Math.floor(leaseTtlMs / 3)));
      let lastSentAt = startSentAt;
      heartbeatTimer = window.setInterval(() => {
        const cur = activeLease;
        if (!cur || cur.recordingId !== recordingId || phase !== "recording") return;
        const now = Date.now();
        // Local expiry guard: if heartbeats hang without response, stop locally before server lease disappears.
        if (now >= cur.validUntilMs) {
          void stopRecording("録画の接続確認が途絶えたため録画を停止し、ダウンロードを開始しました");
          return;
        }
        if (heartbeatInFlight || now - lastSentAt < heartbeatIntervalMs) return;
        heartbeatInFlight = true;
        const hbSentAt = now;
        lastSentAt = hbSentAt;
        void call<{ ttl_seconds?: number }>("heartbeat_recording", {
          ...apiScope(cur.auth, cur.threadId),
          recording_id: cur.recordingId,
        })
          .then((res) => {
            if (activeLease?.recordingId !== recordingId || phase !== "recording") return;
            const ttl =
              winOverrides?.leaseTtlMs ??
              (typeof res.ttl_seconds === "number" ? res.ttl_seconds * 1000 : leaseTtlMs);
            const nextValidUntil = hbSentAt + ttl;
            if (Date.now() >= nextValidUntil) {
              void stopRecording("録画の接続確認が遅延して期限を超えたため録画を停止し、ダウンロードを開始しました");
              return;
            }
            activeLease.validUntilMs = nextValidUntil;
          })
          .catch((err) => {
            if (activeLease?.recordingId !== recordingId || phase !== "recording") return;
            if (
              err instanceof RequestError &&
              [400, 401, 403, 404, 409, 410].includes(err.status)
            ) {
              if (closingDrain && (err.status === 409 || err.status === 410)) {
                // Server clears recording_leases on thread close; ignore in-flight 409/410 during graceful drain,
                // while still stopping immediately on 401/403/404 permission/auth revocations.
                return;
              }
              if (err.status === 409) {
                // 409 may arrive just before the state="closed" SSE; verify thread state before cutting off closing speech.
                void snapshot(cur.auth, cur.threadId)
                  .then((fresh) => {
                    if (activeLease?.recordingId !== recordingId || phase !== "recording" || closingDrain) return;
                    const sameThread = fresh.stage?.thread_id === cur.threadId;
                    const hasControl =
                      Boolean(fresh.stage) &&
                      (fresh.manager || (cur.auth.admission === "full" && fresh.stage!.creator_id === cur.auth.participant_id));
                    if (sameThread && hasControl && !fresh.stage!.archived && fresh.stage!.state === "closed") {
                      const hasPendingPlayback = (fresh.playback ?? []).some(
                        (clip) => clip.start - fresh.offset + clip.duration > Date.now(),
                      );
                      if (hasActiveOrPendingSpeech() || hasPendingPlayback) {
                        beginCloseDrain(fresh);
                        return;
                      }
                    }
                    void stopRecording("録画権限または接続状態が変わったため録画を停止しました");
                  })
                  .catch(() => {
                    if (activeLease?.recordingId !== recordingId || phase !== "recording" || closingDrain) return;
                    void stopRecording("録画権限または接続状態が変わったため録画を停止しました");
                  });
                return;
              }
              void stopRecording("録画権限または接続状態が変わったため録画を停止しました");
            }
          })
          .finally(() => {
            if (activeLease?.recordingId === recordingId) {
              heartbeatInFlight = false;
            }
          });
      }, tickMs);

      maxDurationTimer = window.setTimeout(() => {
        if (activeLease?.recordingId !== recordingId || phase !== "recording") return;
        void stopRecording("録画時間の上限（60分）に達したため自動停止し、ダウンロードを開始しました");
      }, MAX_RECORDING_DURATION_MS);
    } catch (err) {
      if (leaseAcquired) {
        releaseServerLeaseDetached({ auth, threadId, recordingId });
      }
      if (startAttemptSeq === myAttempt && phase === "starting") {
        phase = "idle";
      }
      if (latestAuth === auth && latestData?.stage?.thread_id === threadId) {
        params.showNotice(`⚠️ 録画を開始できませんでした: ${err instanceof Error ? err.message : String(err)}`);
      }
    } finally {
      renderUi();
    }
  }

  async function stopRecording(customNotice?: string): Promise<void> {
    if (localStopPromise) return localStopPromise;
    if (phase === "starting") {
      // Cancel in-flight start attempt; any late lease response will self-release.
      startAttemptSeq++;
      phase = "idle";
      renderUi();
      return;
    }
    const lease = activeLease;
    if (phase !== "recording" && !lease && !recorder.isRecording()) return;

    phase = "stopping";
    clearTimers();
    activeLease = null;
    renderUi();

    localStopPromise = (async () => {
      try {
        const result = await recorder.stopAndSave(false);
        if (customNotice) {
          params.showNotice(customNotice);
        } else if (result?.saved) {
          params.showNotice(`🎥 録画ファイル（${result.file_name}）のダウンロードを開始しました`);
        }
      } catch (err) {
        params.showNotice(`⚠️ 録画の保存に失敗しました: ${err instanceof Error ? err.message : String(err)}`);
      } finally {
        if (lease) {
          // Detach network lease release so stage transitions and subsequent recordings are never blocked.
          releaseServerLeaseDetached(lease);
        }
        elapsedSecs = 0;
        phase = "idle";
        localStopPromise = null;
        renderUi();
      }
    })();
    return localStopPromise;
  }

  const toggle = () => {
    if (phase === "recording") {
      void stopRecording();
    } else if (phase === "idle") {
      void startRecording();
    }
  };
  if (btnTop) btnTop.onclick = toggle;
  if (btnImmersive) btnImmersive.onclick = toggle;
  window.addEventListener("resize", renderUi);
  renderUi();

  return {
    sync(auth, data) {
      latestAuth = auth;
      latestData = data;
      if (phase === "recording" && activeLease) {
        const sameThread = data?.stage?.thread_id === activeLease.threadId;
        const hasControl =
          Boolean(auth && data?.stage) &&
          (data!.manager || (auth!.admission === "full" && data!.stage!.creator_id === auth!.participant_id));
        const gracefulClose =
          sameThread &&
          hasControl &&
          !data!.stage!.archived &&
          data!.stage!.state === "closed";
        if (gracefulClose) {
          const hasPendingPlayback = (data!.playback ?? []).some(
            (clip) => clip.start - data!.offset + clip.duration > Date.now(),
          );
          if (hasActiveOrPendingSpeech() || hasPendingPlayback) {
            beginCloseDrain(data!);
          } else if (!closingDrain) {
            void stopRecording("閉会したため録画を停止し、ダウンロードを開始しました");
          }
        } else {
          const stillAllowed = sameThread && canRecordStage(auth, data);
          if (!stillAllowed) {
            void stopRecording("スレッド状態または権限が変わったため録画を停止し、ダウンロードを開始しました");
          }
        }
      }
      renderUi();
    },

    async stopForTransition(reason) {
      // Immediately clear stale stage authority so no new recording can start while the target snapshot is loading.
      latestData = undefined;
      if (phase === "starting") {
        startAttemptSeq++;
        phase = "idle";
        renderUi();
        return;
      }
      if (localStopPromise) {
        renderUi();
        await localStopPromise;
        return;
      }
      if (phase === "recording" || activeLease || recorder.isRecording()) {
        await stopRecording(reason);
        return;
      }
      renderUi();
    },

    handlePageHide() {
      if (phase === "starting") {
        startAttemptSeq++;
        phase = "idle";
      }
      const lease = activeLease;
      if (!lease) return;
      // Best-effort lease release on tab close / navigation (file download on tab close is not guaranteed).
      try {
        void fetch(admin ? "/admin" : "/api", {
          method: "POST",
          keepalive: true,
          credentials: "same-origin",
          headers: {
            "Content-Type": "application/json",
            ...(admin ? { "X-Stage-Role": "admin" } : {}),
          },
          body: JSON.stringify({
            action: "stop_recording",
            ...apiScope(lease.auth, lease.threadId),
            recording_id: lease.recordingId,
          }),
        });
      } catch {
        // ignore
      }
      void stopRecording();
    },

    isRecording() {
      return phase === "recording" || phase === "starting" || phase === "stopping";
    },
  };
}
