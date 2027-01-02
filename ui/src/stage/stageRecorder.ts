import { invoke } from "../platform/desktop";

export interface StageRecordingSnapshot {
  topic: string;
  stagePaneEl: HTMLElement;
  stageBgImgEl: HTMLImageElement;
  stageBgVideoEl: HTMLVideoElement;
  stageBgOverlayEl: HTMLElement;
  stageGridEl: HTMLElement;
  stageSubtitleEl: HTMLElement;
  activeSpeech: {
    speakerName: string;
    accentColor: string;
    text: string;
    mode: "bubble" | "subtitle";
  } | null;
}

export interface StageRecordingResult {
  saved: boolean;
  file_path: string | null;
  file_name: string | null;
  bytes_written: number;
  extension: string;
  durationMs: number;
}

export type StageRecordingMode = "window" | "live" | "replay";
export type RecordingQualityPreset = "standard" | "high" | "ultra";

export class RecordingCancelledError extends Error {
  constructor(message = "録画がキャンセルされました") {
    super(message);
    this.name = "RecordingCancelledError";
  }
}

export interface RecordingSink {
  start(params: {
    threadId: string | null;
    mode: StageRecordingMode;
    mimeType: string;
    extension: "mp4" | "webm";
    topic: string;
  }): Promise<{ recording_id: string; file_name: string; extension: string }>;
  append(recordingId: string, blob: Blob): Promise<void>;
  finish(params: {
    recordingId: string;
    discard: boolean;
    durationMs: number;
    mimeType: string;
    extension: "mp4" | "webm";
  }): Promise<{
    saved: boolean;
    file_path: string | null;
    file_name: string | null;
    bytes_written: number;
  }>;
}

const defaultTauriRecordingSink: RecordingSink = {
  async start({ threadId, mode, extension }) {
    return invoke<{
      recording_id: string;
      file_name: string;
      extension: string;
    }>("start_stage_recording", {
      threadId: threadId ?? null,
      mode,
      extension,
    });
  },
  async append(recordingId, blob) {
    const buf = await blob.arrayBuffer();
    const bytes = new Uint8Array(buf);
    await invoke("append_stage_recording_chunk", {
      recordingId,
      chunk: Array.from(bytes),
    });
  },
  async finish({ recordingId, discard, durationMs }) {
    return invoke<{
      saved: boolean;
      file_path: string | null;
      file_name: string | null;
      bytes_written: number;
    }>("finish_stage_recording", {
      recordingId,
      discard,
      durationMs,
    });
  },
};

export interface StageRecorderCallbacks {
  getSnapshot: () => StageRecordingSnapshot;
  getQualityPreset?: () => RecordingQualityPreset;
  acquireAudioStream: () => MediaStream;
  releaseAudioStream: () => void;
  sink?: RecordingSink;
  onTick?: (elapsedSecs: number) => void;
  onExternalStop?: () => void;
  onError?: (detail: string) => void;
}

interface MimeCandidate {
  mimeType: string;
  extension: "mp4" | "webm";
}

const MIME_CANDIDATES: MimeCandidate[] = [
  // H.264 High / Main Profile を優先して文字・立ち絵の輪郭を鮮明に保つ
  { mimeType: "video/mp4;codecs=avc1.640028,mp4a.40.2", extension: "mp4" },
  { mimeType: "video/mp4;codecs=avc1.4d4028,mp4a.40.2", extension: "mp4" },
  { mimeType: "video/mp4;codecs=avc1.42E01E,mp4a.40.2", extension: "mp4" },
  { mimeType: "video/mp4;codecs=avc1,mp4a.40.2", extension: "mp4" },
  { mimeType: "video/mp4", extension: "mp4" },
  { mimeType: "video/webm;codecs=vp9,opus", extension: "webm" },
  { mimeType: "video/webm;codecs=vp8,opus", extension: "webm" },
  { mimeType: "video/webm", extension: "webm" },
];

function resolveBitrates(
  mode: StageRecordingMode,
  preset: RecordingQualityPreset,
): { videoBitsPerSecond: number; audioBitsPerSecond: number } {
  const isWindow = mode === "window";
  switch (preset) {
    case "ultra":
      return {
        videoBitsPerSecond: isWindow ? 12_000_000 : 8_000_000,
        audioBitsPerSecond: 192_000,
      };
    case "high":
      return {
        videoBitsPerSecond: isWindow ? 8_000_000 : 5_500_000,
        audioBitsPerSecond: 160_000,
      };
    case "standard":
    default:
      return {
        videoBitsPerSecond: isWindow ? 4_500_000 : 3_500_000,
        audioBitsPerSecond: 128_000,
      };
  }
}

export function pickSupportedRecordingMime(): MimeCandidate | null {
  if (typeof MediaRecorder === "undefined") {
    return null;
  }
  for (const cand of MIME_CANDIDATES) {
    try {
      if (MediaRecorder.isTypeSupported(cand.mimeType)) {
        return cand;
      }
    } catch {
      // ignore
    }
  }
  return { mimeType: "", extension: "webm" };
}

const CANVAS_W = 1280;
const CANVAS_H = 720;
const TARGET_FPS = 30;
const CHUNK_TIMESLICE_MS = 2000;
const MAX_ANIMATED_DECODE_BYTES = 64 * 1024 * 1024;

/**
 * オフスクリーン Canvas 合成（背景動画/画像＋立ち絵＋口パク＋字幕）＋ AudioContext 音声分岐による
 * ステージ専用 MP4/WebM ストリーミングレコーダー（Issue #51）。
 */
type AnimatedFrameEntry = { bitmap: ImageBitmap; endMs: number };
type AnimatedWebpState =
  | "loading"
  | "static"
  | { frames: AnimatedFrameEntry[]; totalMs: number };

interface ActiveDecodeJob {
  abort: AbortController;
  decoder: WebCodecsImageDecoder | null;
  bitmaps: AnimatedFrameEntry[];
  reservedBytes: number;
  cancelled: boolean;
}

interface WebCodecsImageDecoder {
  tracks: { ready: Promise<void>; selectedTrack?: { frameCount: number } | null };
  decode(opts: { frameIndex: number }): Promise<{ image: VideoFrame & { duration?: number | null } }>;
  close(): void;
}
type WebCodecsImageDecoderCtor = new (init: {
  data: ArrayBuffer;
  type: string;
}) => WebCodecsImageDecoder;

export class StageRecorder {
  private canvas: HTMLCanvasElement | null = null;
  private ctx: CanvasRenderingContext2D | null = null;
  private recorder: MediaRecorder | null = null;
  private combinedStream: MediaStream | null = null;
  private videoStream: MediaStream | null = null;
  private drawTimer: number | null = null;
  private tickTimer: number | null = null;
  private recordingId: string | null = null;
  private extension: "mp4" | "webm" = "mp4";
  private activeMimeType = "";
  private mode: StageRecordingMode = "live";
  private startedAtMs = 0;
  private startedAtPerfMs = 0;
  private writeChain: Promise<void> = Promise.resolve();
  private stopping = false;
  private writeFailed = false;
  private animatedWebpCache = new Map<string, AnimatedWebpState>();
  private animatedCacheGen = 0;
  private animatedCacheBytes = 0;
  private activeDecodeJobs = new Set<ActiveDecodeJob>();

  private get sink(): RecordingSink {
    return this.callbacks.sink ?? defaultTauriRecordingSink;
  }

  constructor(private readonly callbacks: StageRecorderCallbacks) {}

  public isRecording(): boolean {
    return this.recorder !== null && !this.stopping;
  }

  public currentMode(): StageRecordingMode | null {
    return this.isRecording() ? this.mode : null;
  }

  public async start(threadId: string | null, mode: StageRecordingMode): Promise<void> {
    if (this.recorder) {
      throw new Error("すでに録画が進行中です");
    }
    const picked = pickSupportedRecordingMime();
    if (!picked) {
      throw new Error("この環境では MediaRecorder による録画に対応していません");
    }

    let videoStream: MediaStream;
    let canvas: HTMLCanvasElement | null = null;
    let ctx: CanvasRenderingContext2D | null = null;

    if (mode === "window") {
      if (!navigator.mediaDevices || typeof navigator.mediaDevices.getDisplayMedia !== "function") {
        throw new Error("この環境ではウィンドウ全体録画（getDisplayMedia）に対応していません");
      }
      try {
        // WebView2 / Chromium で現在のウィンドウを既定候補としてそのまま録画する
        const constraints: DisplayMediaStreamOptions & {
          preferCurrentTab?: boolean;
          selfBrowserSurface?: string;
        } = {
          video: {
            frameRate: { ideal: TARGET_FPS, max: TARGET_FPS },
          },
          audio: false,
          preferCurrentTab: true,
          selfBrowserSurface: "include",
        };
        videoStream = await navigator.mediaDevices.getDisplayMedia(constraints);
      } catch (err) {
        const name = err instanceof DOMException ? err.name : "";
        if (name === "AbortError" || name === "NotAllowedError") {
          throw new RecordingCancelledError();
        }
        throw new Error(`画面キャプチャを開始できませんでした: ${String(err)}`);
      }
      if (videoStream.getVideoTracks().length === 0) {
        throw new RecordingCancelledError("映像トラックが選択されませんでした");
      }
    } else {
      canvas = document.createElement("canvas");
      canvas.width = CANVAS_W;
      canvas.height = CANVAS_H;
      ctx = canvas.getContext("2d");
      if (!ctx) {
        throw new Error("録画用 Canvas 2D コンテキストを初期化できませんでした");
      }
      this.canvas = canvas;
      this.ctx = ctx;
      // 初回フレームを即座に描画してからストリーム生成
      this.drawFrame();
      videoStream = canvas.captureStream(TARGET_FPS);
    }

    let startRes: { recording_id: string; file_name: string; extension: string };
    const topic = this.callbacks.getSnapshot().topic ?? "";
    try {
      startRes = await this.sink.start({
        threadId: threadId ?? null,
        mode,
        mimeType: picked.mimeType,
        extension: picked.extension,
        topic,
      });
    } catch (err) {
      for (const t of videoStream.getTracks()) {
        try {
          t.stop();
        } catch {
          // ignore
        }
      }
      this.canvas = null;
      this.ctx = null;
      throw err;
    }

    this.canvas = canvas;
    this.ctx = ctx;
    this.recordingId = startRes.recording_id;
    this.extension = picked.extension;
    this.activeMimeType = picked.mimeType;
    this.mode = mode;
    this.stopping = false;
    this.writeFailed = false;
    this.writeChain = Promise.resolve();
    this.startedAtMs = Date.now();
    this.startedAtPerfMs = performance.now();
    this.videoStream = videoStream;

    let audioStream: MediaStream;
    try {
      audioStream = this.callbacks.acquireAudioStream();
    } catch (err) {
      const recId = startRes.recording_id;
      this.cleanupResources();
      await this.sink
        .finish({
          recordingId: recId,
          discard: true,
          durationMs: 0,
          mimeType: picked.mimeType,
          extension: picked.extension,
        })
        .catch(() => {});
      throw err;
    }
    const tracks: MediaStreamTrack[] = [
      ...videoStream.getVideoTracks(),
      ...audioStream.getAudioTracks(),
    ];
    const combinedStream = new MediaStream(tracks);
    this.combinedStream = combinedStream;

    if (mode === "window") {
      const primaryTrack = videoStream.getVideoTracks()[0];
      if (primaryTrack) {
        primaryTrack.addEventListener("ended", () => {
          if (this.isRecording()) {
            this.callbacks.onExternalStop?.();
          }
        });
      }
    }

    const preset = this.callbacks.getQualityPreset?.() ?? "standard";
    const bitrates = resolveBitrates(mode, preset);
    const options: MediaRecorderOptions = {
      videoBitsPerSecond: bitrates.videoBitsPerSecond,
      audioBitsPerSecond: bitrates.audioBitsPerSecond,
    };
    if (picked.mimeType) {
      options.mimeType = picked.mimeType;
    }

    let recorder: MediaRecorder;
    try {
      recorder = new MediaRecorder(combinedStream, options);
    } catch (err) {
      this.cleanupResources();
      await this.sink
        .finish({
          recordingId: startRes.recording_id,
          discard: true,
          durationMs: 0,
          mimeType: this.activeMimeType,
          extension: this.extension,
        })
        .catch(() => {});
      throw new Error(`MediaRecorder の起動に失敗しました: ${String(err)}`);
    }

    const actualMime = recorder.mimeType || picked.mimeType;
    this.activeMimeType = actualMime;
    if (actualMime.toLowerCase().includes("webm")) {
      this.extension = "webm";
    } else if (actualMime.toLowerCase().includes("mp4")) {
      this.extension = "mp4";
    }

    const recId = startRes.recording_id;
    recorder.ondataavailable = (ev: BlobEvent) => {
      if (!ev.data || ev.data.size === 0 || this.writeFailed) return;
      const blob = ev.data;
      if (blob.type) {
        this.activeMimeType = blob.type;
        const lower = blob.type.toLowerCase();
        if (lower.includes("webm")) {
          this.extension = "webm";
        } else if (lower.includes("mp4")) {
          this.extension = "mp4";
        }
      }
      this.writeChain = this.writeChain
        .then(async () => {
          if (this.writeFailed) return;
          await this.sink.append(recId, blob);
        })
        .catch((err) => {
          this.writeFailed = true;
          this.callbacks.onError?.(`録画データの書き込みエラー: ${String(err)}`);
        });
    };

    recorder.onerror = () => {
      this.writeFailed = true;
      this.callbacks.onError?.("録画エンコーダでエラーが発生しました");
    };

    this.recorder = recorder;
    try {
      recorder.start(CHUNK_TIMESLICE_MS);
    } catch (err) {
      this.cleanupResources();
      await this.sink
        .finish({
          recordingId: startRes.recording_id,
          discard: true,
          durationMs: 0,
          mimeType: this.activeMimeType,
          extension: this.extension,
        })
        .catch(() => {});
      throw new Error(`MediaRecorder の開始に失敗しました: ${String(err)}`);
    }

    if (mode !== "window") {
      // バックグラウンド／最小化時でもフレームが止まらないよう setInterval で描画
      this.drawTimer = window.setInterval(() => {
        this.drawFrame();
      }, Math.round(1000 / TARGET_FPS));
    }

    this.callbacks.onTick?.(0);
    this.tickTimer = window.setInterval(() => {
      const secs = Math.max(0, Math.floor((Date.now() - this.startedAtMs) / 1000));
      this.callbacks.onTick?.(secs);
    }, 500);
  }

  public async stopAndSave(discard = false): Promise<StageRecordingResult | null> {
    if (!this.recorder || !this.recordingId || this.stopping) {
      return null;
    }
    this.stopping = true;
    const rec = this.recorder;
    const recId = this.recordingId;
    const ext = this.extension;
    const durationMs = Math.max(0, Date.now() - this.startedAtMs);

    try {
      if (rec.state !== "inactive") {
        await new Promise<void>((resolve) => {
          const onStop = () => {
            rec.removeEventListener("stop", onStop);
            resolve();
          };
          rec.addEventListener("stop", onStop);
          try {
            rec.stop();
          } catch {
            resolve();
          }
          // 安全弁（最大 5 秒）
          window.setTimeout(resolve, 5000);
        });
      }
      // 最終チャンクの書込完了まで確実に待機
      await this.writeChain;
      const finalExt = this.extension;

      const res = await this.sink.finish({
        recordingId: recId,
        discard: discard || this.writeFailed,
        durationMs,
        mimeType: this.activeMimeType,
        extension: finalExt,
      });

      return {
        saved: res.saved,
        file_path: res.file_path,
        file_name: res.file_name,
        bytes_written: res.bytes_written,
        extension: finalExt,
        durationMs,
      };
    } finally {
      this.cleanupResources();
      this.stopping = false;
    }
  }

  private cleanupResources(): void {
    if (this.drawTimer !== null) {
      window.clearInterval(this.drawTimer);
      this.drawTimer = null;
    }
    if (this.tickTimer !== null) {
      window.clearInterval(this.tickTimer);
      this.tickTimer = null;
    }
    if (this.videoStream) {
      for (const t of this.videoStream.getTracks()) {
        try {
          t.stop();
        } catch {
          // ignore
        }
      }
      this.videoStream = null;
    }
    this.combinedStream = null;
    this.recorder = null;
    this.recordingId = null;
    this.canvas = null;
    this.ctx = null;
    this.animatedCacheGen++;
    for (const job of this.activeDecodeJobs) {
      job.cancelled = true;
      try {
        job.abort.abort();
      } catch {
        // ignore
      }
      try {
        job.decoder?.close();
      } catch {
        // ignore
      }
      job.decoder = null;
      for (const b of job.bitmaps) {
        try {
          b.bitmap.close();
        } catch {
          // ignore
        }
      }
      job.bitmaps.length = 0;
    }
    this.activeDecodeJobs.clear();
    for (const entry of this.animatedWebpCache.values()) {
      if (typeof entry !== "string") {
        for (const f of entry.frames) {
          try {
            f.bitmap.close();
          } catch {
            // ignore
          }
        }
      }
    }
    this.animatedWebpCache.clear();
    this.animatedCacheBytes = 0;
    this.callbacks.releaseAudioStream();
  }

  private resolveAnimatedWebpFrame(src: string, elapsedMs: number): ImageBitmap | null {
    if (!src) return null;
    const isWebp = /\.webp(?:[?#]|$)/i.test(src) || src.startsWith("data:image/webp");
    if (!isWebp) return null;
    const DecoderCtor = (globalThis as unknown as { ImageDecoder?: WebCodecsImageDecoderCtor })
      .ImageDecoder;
    if (typeof DecoderCtor !== "function") return null;

    const cached = this.animatedWebpCache.get(src);
    if (cached && typeof cached !== "string") {
      const t = cached.totalMs > 0 ? elapsedMs % cached.totalMs : 0;
      for (const f of cached.frames) {
        if (t < f.endMs) return f.bitmap;
      }
      return cached.frames[cached.frames.length - 1]?.bitmap ?? null;
    }
    if (cached === "loading" || cached === "static") return null;

    this.animatedWebpCache.set(src, "loading");
    const gen = this.animatedCacheGen;
    const job: ActiveDecodeJob = {
      abort: new AbortController(),
      decoder: null,
      bitmaps: [],
      reservedBytes: 0,
      cancelled: false,
    };
    this.activeDecodeJobs.add(job);

    const releaseJobResources = () => {
      for (const b of job.bitmaps) {
        try {
          b.bitmap.close();
        } catch {
          // ignore
        }
      }
      job.bitmaps.length = 0;
      if (job.reservedBytes > 0 && gen === this.animatedCacheGen) {
        this.animatedCacheBytes = Math.max(0, this.animatedCacheBytes - job.reservedBytes);
      }
      job.reservedBytes = 0;
    };

    void (async () => {
      try {
        const resp = await fetch(src, { signal: job.abort.signal });
        if (!resp.ok || job.cancelled || gen !== this.animatedCacheGen) return;
        const buf = await resp.arrayBuffer();
        if (job.cancelled || gen !== this.animatedCacheGen) return;
        const decoder = new DecoderCtor({ data: buf, type: "image/webp" });
        job.decoder = decoder;
        await decoder.tracks.ready;
        if (job.cancelled || gen !== this.animatedCacheGen) return;
        const frameCount = decoder.tracks.selectedTrack?.frameCount ?? 0;
        if (frameCount <= 1 || frameCount > 300) {
          if (!job.cancelled && gen === this.animatedCacheGen) {
            this.animatedWebpCache.set(src, "static");
          }
          return;
        }
        let cursorMs = 0;
        let exceededBudget = false;
        for (let i = 0; i < frameCount; i++) {
          if (job.cancelled || gen !== this.animatedCacheGen) break;
          const { image } = await decoder.decode({ frameIndex: i });
          let bitmap: ImageBitmap | null = null;
          let frameReserved = 0;
          try {
            if (job.cancelled || gen !== this.animatedCacheGen) break;
            const w = Math.max(1, image.displayWidth || image.codedWidth || 1);
            const h = Math.max(1, image.displayHeight || image.codedHeight || 1);
            const frameBytes = w * h * 4;
            if (
              (i === 0 && this.animatedCacheBytes + frameBytes * frameCount > MAX_ANIMATED_DECODE_BYTES) ||
              this.animatedCacheBytes + frameBytes > MAX_ANIMATED_DECODE_BYTES
            ) {
              exceededBudget = true;
              break;
            }
            this.animatedCacheBytes += frameBytes;
            job.reservedBytes += frameBytes;
            frameReserved = frameBytes;

            const rawDurUs =
              typeof image.duration === "number" && image.duration > 0 ? image.duration : 50_000;
            const durMs = Math.max(16, rawDurUs / 1000);
            bitmap = await createImageBitmap(image);
            if (job.cancelled || gen !== this.animatedCacheGen) {
              bitmap.close();
              bitmap = null;
              break;
            }
            cursorMs += durMs;
            job.bitmaps.push({ bitmap, endMs: cursorMs });
            bitmap = null;
            frameReserved = 0;
          } finally {
            if (frameReserved > 0) {
              if (gen === this.animatedCacheGen) {
                this.animatedCacheBytes = Math.max(0, this.animatedCacheBytes - frameReserved);
              }
              job.reservedBytes = Math.max(0, job.reservedBytes - frameReserved);
            }
            try {
              bitmap?.close();
            } catch {
              // ignore
            }
            image.close();
          }
        }
        if (job.cancelled || gen !== this.animatedCacheGen) {
          releaseJobResources();
          return;
        }
        if (exceededBudget || job.bitmaps.length <= 1) {
          releaseJobResources();
          this.animatedWebpCache.set(src, "static");
          return;
        }
        // 予約済みバイト数はキャッシュへそのまま引き継ぐ
        this.animatedWebpCache.set(src, {
          frames: job.bitmaps.slice(),
          totalMs: cursorMs,
        });
        job.bitmaps.length = 0;
        job.reservedBytes = 0;
      } catch {
        releaseJobResources();
        if (!job.cancelled && gen === this.animatedCacheGen) {
          this.animatedWebpCache.set(src, "static");
        }
      } finally {
        this.activeDecodeJobs.delete(job);
        try {
          job.decoder?.close();
        } catch {
          // ignore
        }
        job.decoder = null;
      }
    })();
    return null;
  }

  private drawFrame(): void {
    const ctx = this.ctx;
    if (!ctx) return;

    const snap = this.callbacks.getSnapshot();

    // 1. 背景（動画優先 → 静止画 → ダークグラデーション）
    const grad = ctx.createLinearGradient(0, 0, 0, CANVAS_H);
    grad.addColorStop(0, "#0f172a");
    grad.addColorStop(1, "#1e293b");
    ctx.fillStyle = grad;
    ctx.fillRect(0, 0, CANVAS_W, CANVAS_H);

    const videoEl = snap.stageBgVideoEl;
    const imgEl = snap.stageBgImgEl;
    ctx.save();
    if (
      videoEl &&
      !videoEl.classList.contains("hidden") &&
      videoEl.readyState >= 2 &&
      videoEl.videoWidth > 0 &&
      videoEl.videoHeight > 0
    ) {
      const f = window.getComputedStyle(videoEl).filter;
      if (f && f !== "none") ctx.filter = f;
      drawCoverImage(ctx, videoEl, videoEl.videoWidth, videoEl.videoHeight, CANVAS_W, CANVAS_H);
    } else if (
      imgEl &&
      !imgEl.classList.contains("hidden") &&
      imgEl.complete &&
      imgEl.naturalWidth > 0 &&
      imgEl.naturalHeight > 0
    ) {
      const f = window.getComputedStyle(imgEl).filter;
      if (f && f !== "none") ctx.filter = f;
      drawCoverImage(ctx, imgEl, imgEl.naturalWidth, imgEl.naturalHeight, CANVAS_W, CANVAS_H);
    }
    ctx.restore();

    // 実際の #stage-bg-overlay の暗さ設定をそのまま反映
    const overlayBg = snap.stageBgOverlayEl
      ? window.getComputedStyle(snap.stageBgOverlayEl).backgroundColor
      : "";
    if (overlayBg && overlayBg !== "rgba(0, 0, 0, 0)" && overlayBg !== "transparent") {
      ctx.fillStyle = overlayBg;
      ctx.fillRect(0, 0, CANVAS_W, CANVAS_H);
    }

    // 2. 各参加者の立ち絵・感情バッジ・名前・発話ハイライト（DOM の実配置を 1280×720 へ忠実に投影）
    const paneRect = snap.stagePaneEl.getBoundingClientRect();
    let drewCharBubble = false;
    if (paneRect.width > 10 && paneRect.height > 10) {
      const scaleX = CANVAS_W / paneRect.width;
      const scaleY = CANVAS_H / paneRect.height;
      const cards = snap.stageGridEl.querySelectorAll<HTMLElement>(".stage-card");

      for (const card of cards) {
        const cardRect = card.getBoundingClientRect();
        if (cardRect.width <= 0 || cardRect.height <= 0) continue;

        const isSpeaking = card.classList.contains("is-speaking");
        const img = card.querySelector<HTMLImageElement>("img");
        const nameWrap = card.querySelector<HTMLElement>(".stage-card-name, .stage-name");
        const nameSpan = nameWrap?.querySelector<HTMLElement>(
          "span:not(.stage-card-dot):not(.stage-moderator-badge)",
        );
        const modBadge = nameWrap?.querySelector<HTMLElement>(".stage-moderator-badge");
        const isModerator = Boolean(modBadge && !modBadge.classList.contains("hidden"));
        const baseName = (nameSpan?.textContent ?? nameWrap?.innerText ?? "").trim();
        const displayName = baseName ? (isModerator ? `${baseName} 🎙司会` : baseName) : "";

        const cx = (cardRect.left - paneRect.left + cardRect.width / 2) * scaleX;
        let labelBaseY = (cardRect.bottom - paneRect.top) * scaleY - 36;

        if (img && img.complete && img.naturalWidth > 0 && img.naturalHeight > 0) {
          const imgRect = img.getBoundingClientRect();
          const dx = (imgRect.left - paneRect.left) * scaleX;
          const dy = (imgRect.top - paneRect.top) * scaleY;
          const dw = imgRect.width * scaleX;
          const dh = imgRect.height * scaleY;
          labelBaseY = dy + dh + 8;

          ctx.save();
          if (isSpeaking) {
            ctx.shadowColor = "rgba(56, 189, 248, 0.85)";
            ctx.shadowBlur = 24;
          } else {
            ctx.shadowColor = "rgba(0, 0, 0, 0.45)";
            ctx.shadowBlur = 12;
          }
          const elapsedMs = Math.max(0, performance.now() - this.startedAtPerfMs);
          const animFrame = this.resolveAnimatedWebpFrame(img.currentSrc || img.src, elapsedMs);
          if (animFrame) {
            drawContainImage(ctx, animFrame, animFrame.width, animFrame.height, dx, dy, dw, dh);
          } else {
            drawContainImage(ctx, img, img.naturalWidth, img.naturalHeight, dx, dy, dw, dh);
          }
          ctx.restore();
        }

        // 感情バッジ（表示中かつ可視 opacity のとき実座標へそのまま描画）
        const emoEl = card.querySelector<HTMLElement>(".stage-emotion-badge");
        const emoText = (emoEl?.textContent ?? "").trim();
        const emoOpacity = emoEl ? parseFloat(window.getComputedStyle(emoEl).opacity || "0") : 0;
        if (emoEl && emoText && !emoEl.classList.contains("hidden") && emoOpacity > 0.08) {
          const emoRect = emoEl.getBoundingClientRect();
          if (emoRect.width > 0 && emoRect.height > 0) {
            const ex = (emoRect.left - paneRect.left + emoRect.width / 2) * scaleX;
            const ey = (emoRect.top - paneRect.top + emoRect.height / 2) * scaleY;
            ctx.save();
            ctx.globalAlpha = Math.max(0, Math.min(1, emoOpacity));
            ctx.font = "700 22px 'Segoe UI Emoji', 'Yu Gothic UI', sans-serif";
            const bw = Math.max(34, ctx.measureText(emoText).width + 18);
            const bh = 32;
            drawRoundedRect(ctx, ex - bw / 2, ey - bh / 2, bw, bh, bh / 2);
            ctx.fillStyle = "rgba(15, 23, 42, 0.88)";
            ctx.fill();
            ctx.strokeStyle = card.style.getPropertyValue("--card-accent") || "#38bdf8";
            ctx.lineWidth = 2;
            ctx.stroke();
            ctx.fillStyle = "#f8fafc";
            ctx.textAlign = "center";
            ctx.textBaseline = "middle";
            ctx.fillText(emoText, ex, ey + 1);
            ctx.restore();
          }
        }

        if (displayName) {
          ctx.save();
          ctx.font = "700 18px 'Yu Gothic UI', 'Meiryo', sans-serif";
          const tw = ctx.measureText(displayName).width;
          const pillW = Math.min(280, tw + 28);
          const pillH = 30;
          const px = Math.max(12, Math.min(CANVAS_W - pillW - 12, cx - pillW / 2));
          const py = Math.max(54, Math.min(CANVAS_H - 40, labelBaseY));

          drawRoundedRect(ctx, px, py, pillW, pillH, 15);
          ctx.fillStyle = isSpeaking ? "rgba(14, 165, 233, 0.92)" : "rgba(15, 23, 42, 0.78)";
          ctx.fill();
          ctx.strokeStyle = isSpeaking ? "#7dd3fc" : "rgba(255, 255, 255, 0.22)";
          ctx.lineWidth = isSpeaking ? 2 : 1;
          ctx.stroke();

          ctx.fillStyle = "#f8fafc";
          ctx.textAlign = "center";
          ctx.textBaseline = "middle";
          ctx.fillText(displayName, px + pillW / 2, py + pillH / 2 + 1, pillW - 16);
          ctx.restore();
        }
      }

      // 3. 表示中のキャラ頭上吹き出し（.char-bubble）を実 DOM 位置そのまま描画
      const bubbles = snap.stageGridEl.querySelectorAll<HTMLElement>(".char-bubble:not(.hidden)");
      for (const bubble of bubbles) {
        const bText = (
          bubble.querySelector<HTMLElement>(".char-bubble-text")?.textContent ??
          bubble.textContent ??
          ""
        ).trim();
        if (!bText) continue;
        const bRect = bubble.getBoundingClientRect();
        if (bRect.width <= 0 || bRect.height <= 0) continue;

        ctx.save();
        let bw = Math.min(CANVAS_W - 32, Math.max(280, bRect.width * scaleX));
        const bCenterX = (bRect.left + bRect.width / 2 - paneRect.left) * scaleX;
        ctx.font = "600 19px 'Yu Gothic UI', 'Meiryo', sans-serif";
        const lineH = 26;
        const domBottom = (bRect.bottom - paneRect.top) * scaleY;
        const cardImg = bubble.closest<HTMLElement>(".stage-card")?.querySelector<HTMLImageElement>("img");
        const imgRect = cardImg?.getBoundingClientRect();
        const imgTop = imgRect && imgRect.height > 0 ? (imgRect.top - paneRect.top) * scaleY : null;
        const targetBottom = imgTop !== null ? Math.min(domBottom, imgTop - 12) : domBottom;

        let lines = wrapText(ctx, bText, bw - 32, 5);
        let bh = Math.max(bRect.height * scaleY, lines.length * lineH + 26);
        let drawTail = true;
        let clampedBx = Math.max(16, Math.min(CANVAS_W - bw - 16, bCenterX - bw / 2));
        let by = targetBottom - bh;

        if (by < 16) {
          const availTop = targetBottom - 16;
          const fitLines = Math.floor((availTop - 26) / lineH);
          if (fitLines >= 1) {
            // 上端余白に収まるよう横幅を少し広げて行数を合わせる
            bw = Math.min(CANVAS_W - 32, Math.max(bw, 480));
            lines = wrapText(ctx, bText, bw - 32, Math.min(5, fitLines));
            bh = Math.min(availTop, lines.length * lineH + 26);
            clampedBx = Math.max(16, Math.min(CANVAS_W - bw - 16, bCenterX - bw / 2));
            by = Math.max(16, targetBottom - bh);
          } else if (imgRect && imgRect.width > 0) {
            // アバターが画面上端ギリギリの場合は顔を避けて左右の空きスペースへ退避
            const imgLeft = (imgRect.left - paneRect.left) * scaleX;
            const imgRight = (imgRect.right - paneRect.left) * scaleX;
            const rightSpace = CANVAS_W - 16 - (imgRight + 12);
            const leftSpace = imgLeft - 12 - 16;
            const sideSpace = Math.max(rightSpace, leftSpace);
            if (sideSpace >= 200) {
              bw = Math.min(sideSpace, Math.max(260, bw));
              lines = wrapText(ctx, bText, bw - 32, 5);
              bh = lines.length * lineH + 26;
              clampedBx = rightSpace >= leftSpace ? imgRight + 12 : Math.max(16, imgLeft - 12 - bw);
              by = Math.max(16, Math.min(CANVAS_H - bh - 24, imgTop ?? 16));
              drawTail = false;
            } else {
              const bottomTop = (imgRect.bottom - paneRect.top) * scaleY + 42;
              const availBottom = CANVAS_H - 24 - bottomTop;
              const fitBottomLines = Math.floor((availBottom - 26) / lineH);
              if (fitBottomLines >= 1) {
                bw = Math.min(CANVAS_W - 32, Math.max(bw, 480));
                lines = wrapText(ctx, bText, bw - 32, Math.min(5, fitBottomLines));
                bh = Math.min(availBottom, lines.length * lineH + 26);
                clampedBx = Math.max(16, Math.min(CANVAS_W - bw - 16, bCenterX - bw / 2));
                by = bottomTop;
                drawTail = false;
              } else {
                // 上・左右・下のいずれにも重ならない余白が無い場合は顔被りを避けてスキップ（字幕へフォールバック可）
                ctx.restore();
                continue;
              }
            }
          } else {
            by = 16;
          }
        }
        by = Math.max(16, Math.min(CANVAS_H - bh - 24, by));

        ctx.shadowColor = "rgba(15, 23, 42, 0.35)";
        ctx.shadowBlur = 16;
        drawRoundedRect(ctx, clampedBx, by, bw, bh, 16);
        ctx.fillStyle = "rgba(255, 255, 255, 0.96)";
        ctx.fill();
        ctx.shadowBlur = 0;
        ctx.strokeStyle = snap.activeSpeech?.accentColor || "#38bdf8";
        ctx.lineWidth = 2.5;
        ctx.stroke();

        // 下向きしっぽ（頭上配置時のみ）
        if (drawTail) {
          const tailX = Math.max(clampedBx + 20, Math.min(clampedBx + bw - 20, bCenterX));
          ctx.beginPath();
          ctx.moveTo(tailX - 9, by + bh - 1);
          ctx.lineTo(tailX, by + bh + 10);
          ctx.lineTo(tailX + 9, by + bh - 1);
          ctx.closePath();
          ctx.fillStyle = "rgba(255, 255, 255, 0.96)";
          ctx.fill();
        }

        ctx.fillStyle = "#0f172a";
        ctx.textAlign = "left";
        ctx.textBaseline = "top";
        for (let i = 0; i < lines.length; i++) {
          ctx.fillText(lines[i], clampedBx + 16, by + 13 + i * lineH);
        }
        ctx.restore();
        drewCharBubble = true;
      }
    }

    // 4. 字幕モード（または吹き出し未表示で下部字幕が表示中のとき）のみ下部字幕を描画
    const subtitleVisible =
      !drewCharBubble &&
      snap.stageSubtitleEl &&
      !snap.stageSubtitleEl.classList.contains("hidden") &&
      snap.activeSpeech &&
      snap.activeSpeech.text.trim().length > 0;
    if (subtitleVisible && snap.activeSpeech) {
      const { speakerName, accentColor, text } = snap.activeSpeech;
      ctx.save();
      const boxX = 48;
      const boxW = CANVAS_W - 96;
      ctx.font = "600 22px 'Yu Gothic UI', 'Meiryo', sans-serif";
      const lines = wrapText(ctx, text.trim(), boxW - 48, 3);
      const lineH = 31;
      const boxH = 44 + lines.length * lineH + 14;
      const boxY = CANVAS_H - boxH - 22;

      drawRoundedRect(ctx, boxX, boxY, boxW, boxH, 16);
      ctx.fillStyle = "rgba(15, 23, 42, 0.88)";
      ctx.fill();
      ctx.strokeStyle = accentColor || "#38bdf8";
      ctx.lineWidth = 2;
      ctx.stroke();

      ctx.beginPath();
      ctx.arc(boxX + 24, boxY + 24, 6, 0, Math.PI * 2);
      ctx.fillStyle = accentColor || "#38bdf8";
      ctx.fill();

      ctx.font = "700 17px 'Yu Gothic UI', 'Meiryo', sans-serif";
      ctx.fillStyle = "#cbd5e1";
      ctx.textBaseline = "middle";
      ctx.fillText(speakerName, boxX + 38, boxY + 24);

      ctx.font = "600 22px 'Yu Gothic UI', 'Meiryo', sans-serif";
      ctx.fillStyle = "#f8fafc";
      ctx.textBaseline = "top";
      for (let i = 0; i < lines.length; i++) {
        ctx.fillText(lines[i], boxX + 24, boxY + 42 + i * lineH);
      }
      ctx.restore();
    }
  }
}

function drawCoverImage(
  ctx: CanvasRenderingContext2D,
  source: CanvasImageSource,
  srcW: number,
  srcH: number,
  dstW: number,
  dstH: number,
): void {
  const srcRatio = srcW / srcH;
  const dstRatio = dstW / dstH;
  let sx = 0;
  let sy = 0;
  let sw = srcW;
  let sh = srcH;
  if (srcRatio > dstRatio) {
    sw = srcH * dstRatio;
    sx = (srcW - sw) / 2;
  } else {
    sh = srcW / dstRatio;
    sy = (srcH - sh) / 2;
  }
  ctx.drawImage(source, sx, sy, sw, sh, 0, 0, dstW, dstH);
}

function drawContainImage(
  ctx: CanvasRenderingContext2D,
  source: CanvasImageSource,
  srcW: number,
  srcH: number,
  dx: number,
  dy: number,
  dw: number,
  dh: number,
): void {
  const scale = Math.min(dw / srcW, dh / srcH);
  const rw = srcW * scale;
  const rh = srcH * scale;
  const rx = dx + (dw - rw) / 2;
  const ry = dy + (dh - rh) / 2;
  ctx.drawImage(source, 0, 0, srcW, srcH, rx, ry, rw, rh);
}

function drawRoundedRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
): void {
  const radius = Math.min(r, w / 2, h / 2);
  ctx.beginPath();
  ctx.moveTo(x + radius, y);
  ctx.arcTo(x + w, y, x + w, y + h, radius);
  ctx.arcTo(x + w, y + h, x, y + h, radius);
  ctx.arcTo(x, y + h, x, y, radius);
  ctx.arcTo(x, y, x + w, y, radius);
  ctx.closePath();
}

function wrapText(
  ctx: CanvasRenderingContext2D,
  text: string,
  maxWidth: number,
  maxLines: number,
): string[] {
  const normalized = text.replace(/\r\n/g, "\n").replace(/\n+/g, " ");
  const chars = Array.from(normalized);
  const lines: string[] = [];
  let current = "";
  for (let i = 0; i < chars.length; i++) {
    const next = current + chars[i];
    if (ctx.measureText(next).width > maxWidth && current.length > 0) {
      lines.push(current);
      if (lines.length >= maxLines) {
        const last = lines[maxLines - 1];
        lines[maxLines - 1] = last.length > 1 ? `${last.slice(0, -1)}…` : "…";
        return lines;
      }
      current = chars[i];
    } else {
      current = next;
    }
  }
  if (current) {
    lines.push(current);
  }
  return lines;
}
