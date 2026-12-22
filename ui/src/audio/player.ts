import { computeLipSyncEnvelope } from "./envelope";
import type {
  RenderedMascotSpeech,
  SpeechCancelPayload,
  SpeechDispatchPayload,
} from "../types/stage";
import type { WorkerRequest, WorkerResponse } from "./tts.worker";

export interface SpeechPlayerCallbacks {
  onEngineStatus: (phase: "idle" | "loading" | "ready" | "error", detail: string) => void;
  onLipSyncLevel: (speakerId: string | null, level: number) => void;
  onRenderMascotSpeech?: (
    speakerId: string,
    text: string,
    emotion: string,
  ) => Promise<RenderedMascotSpeech>;
  onReportProgress: (
    speechId: string,
    stage: "synth_started" | "first_audio" | "playing",
  ) => Promise<void>;
  onReportResult: (
    speechId: string,
    status: string,
    durationMs: number | null,
    reason: string | null,
  ) => Promise<void>;
}

interface PendingSynth {
  resolve: (val: {
    audio: Float32Array;
    sampleRate: number;
    envelope: number[];
    durationMs: number;
  }) => void;
  reject: (err: Error) => void;
}

export class ChibiSpeechPlayer {
  private worker: Worker | null = null;
  private audioCtx: AudioContext | null = null;
  private activeSource: AudioBufferSourceNode | null = null;
  private activeSpeechId: string | null = null;
  private activeSpeakerId: string | null = null;
  private rafId: number | null = null;
  private progressTimer: number | null = null;
  private pending = new Map<string, PendingSynth>();
  private simulateNextFailure = false;
  private replaySeq = 0;
  private activeReplaySpeechId: string | null = null;
  private activeReplaySource: AudioBufferSourceNode | null = null;
  private replayRafId: number | null = null;

  constructor(private readonly callbacks: SpeechPlayerCallbacks) {}

  public setSimulateNextFailure(enabled: boolean): void {
    this.simulateNextFailure = enabled;
  }

  public warmup(): void {
    const w = this.ensureWorker();
    w.postMessage({ type: "warmup" } satisfies WorkerRequest);
  }

  private ensureWorker(): Worker {
    if (!this.worker) {
      this.worker = new Worker(new URL("./tts.worker.ts", import.meta.url), {
        type: "module",
      });
      this.worker.onmessage = (ev: MessageEvent<WorkerResponse>) => {
        const msg = ev.data;
        if (msg.type === "status") {
          this.callbacks.onEngineStatus(msg.phase, msg.detail);
          return;
        }
        if (msg.type === "synthesized") {
          const slot = this.pending.get(msg.speechId);
          if (slot) {
            this.pending.delete(msg.speechId);
            slot.resolve({
              audio: msg.audio,
              sampleRate: msg.sampleRate,
              envelope: msg.envelope,
              durationMs: msg.durationMs,
            });
          }
          return;
        }
        if (msg.type === "error") {
          const slot = this.pending.get(msg.speechId);
          if (slot) {
            this.pending.delete(msg.speechId);
            slot.reject(new Error(msg.detail));
          }
        }
      };
      this.worker.onerror = (ev) => {
        this.callbacks.onEngineStatus("error", `TTS Worker エラー: ${ev.message}`);
        for (const [id, slot] of this.pending.entries()) {
          slot.reject(new Error(`TTS Worker クラッシュ: ${ev.message}`));
          this.pending.delete(id);
        }
      };
    }
    return this.worker;
  }

  private ensureAudioContext(): AudioContext {
    if (!this.audioCtx) {
      this.audioCtx = new AudioContext();
    }
    if (this.audioCtx.state === "suspended") {
      void this.audioCtx.resume();
    }
    return this.audioCtx;
  }

  public async handleDispatch(payload: SpeechDispatchPayload): Promise<void> {
    this.stopLocalPlaybackOnly();
    this.activeSpeechId = payload.speech_id;
    this.activeSpeakerId = payload.speaker;

    const shouldFail = this.simulateNextFailure;
    if (shouldFail) {
      this.simulateNextFailure = false;
    }

    try {
      await this.callbacks.onReportProgress(payload.speech_id, "synth_started");

      let buffer: AudioBuffer | null = null;
      let envelope: number[] = [];
      let durationMs = 0;

      // マスコット専用音声レンダリング対応時は優先実行し、失敗・タイムアウト時は chibi-tts へ自動フォールバック
      if (
        payload.engine === "mascot_render" &&
        !shouldFail &&
        this.callbacks.onRenderMascotSpeech
      ) {
        try {
          const rendered = await this.callbacks.onRenderMascotSpeech(
            payload.speaker,
            payload.text,
            payload.emotion || "neutral",
          );
          if (this.activeSpeechId !== payload.speech_id) {
            return;
          }
          const ctx = this.ensureAudioContext();
          if (ctx.state === "suspended") {
            await ctx.resume();
          }
          const rawBin = window.atob(rendered.audio_base64);
          const bytes = new Uint8Array(rawBin.length);
          for (let i = 0; i < rawBin.length; i += 1) {
            bytes[i] = rawBin.charCodeAt(i);
          }
          buffer = await ctx.decodeAudioData(bytes.buffer.slice(0));
          durationMs = rendered.duration_ms ?? Math.round(buffer.duration * 1000);
          envelope =
            rendered.lip_sync_envelope && rendered.lip_sync_envelope.length > 0
              ? rendered.lip_sync_envelope
              : computeLipSyncEnvelope(buffer.getChannelData(0), buffer.sampleRate, 20);
        } catch {
          // 失敗時は止めずに chibi-tts へフォールバック
          buffer = null;
        }
      }

      const ctx = this.ensureAudioContext();
      if (ctx.state === "suspended") {
        await ctx.resume();
      }

      if (!buffer) {
        const synth = await this.requestSynthesize(
          payload.speech_id,
          payload.text,
          payload.voice_id,
          shouldFail,
        );
        if (this.activeSpeechId !== payload.speech_id) {
          return;
        }
        buffer = ctx.createBuffer(1, synth.audio.length, synth.sampleRate);
        buffer.copyToChannel(new Float32Array(synth.audio), 0);
        envelope = synth.envelope;
        durationMs = synth.durationMs;
      }

      const source = ctx.createBufferSource();
      source.buffer = buffer;
      source.connect(ctx.destination);
      this.activeSource = source;

      const startedAt = ctx.currentTime;
      await this.callbacks.onReportProgress(payload.speech_id, "first_audio");

      await new Promise<void>((resolve) => {
        let finished = false;
        const finish = () => {
          if (finished) return;
          finished = true;
          this.stopAnimationTimers();
          this.callbacks.onLipSyncLevel(null, 0);
          resolve();
        };

        source.onended = () => {
          finish();
        };

        this.progressTimer = window.setInterval(() => {
          if (this.activeSpeechId === payload.speech_id) {
            void this.callbacks.onReportProgress(payload.speech_id, "playing");
          }
        }, 2000);

        const tickLipSync = () => {
          if (finished || this.activeSpeechId !== payload.speech_id) {
            return;
          }
          const elapsedMs = Math.max(0, (ctx.currentTime - startedAt) * 1000);
          const idx = Math.floor(elapsedMs / 20);
          const level = idx >= 0 && idx < envelope.length ? envelope[idx] : 0;
          this.callbacks.onLipSyncLevel(payload.speaker, level);
          this.rafId = window.requestAnimationFrame(tickLipSync);
        };

        source.start(0);
        this.rafId = window.requestAnimationFrame(tickLipSync);
      });

      if (this.activeSpeechId === payload.speech_id) {
        this.activeSpeechId = null;
        this.activeSpeakerId = null;
        this.activeSource = null;
        await this.callbacks.onReportResult(
          payload.speech_id,
          "completed",
          durationMs,
          null,
        );
      }
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err);
      if (this.activeSpeechId === payload.speech_id) {
        this.activeSpeechId = null;
        this.activeSpeakerId = null;
        this.stopLocalPlaybackOnly();
        await this.callbacks.onReportResult(payload.speech_id, "error", null, detail);
      }
    }
  }

  public handleCancel(payload: SpeechCancelPayload): void {
    if (payload.speech_id && this.activeSpeechId && payload.speech_id !== this.activeSpeechId) {
      return;
    }
    const cancellingId = this.activeSpeechId;
    this.activeSpeechId = null;
    this.activeSpeakerId = null;
    if (cancellingId) {
      const slot = this.pending.get(cancellingId);
      if (slot) {
        this.pending.delete(cancellingId);
        slot.reject(new Error(payload.reason || "cancelled"));
      }
    }
    this.stopLocalPlaybackOnly();
  }

  /**
   * 振り返り再生用の読み取り専用音声合成・再生（JSONL speech_result への報告は一切行わない）。
   * シーク・一時停止・停止時は `stopReplayAudio()` で即座に中断される。
   */
  public async playReplayCue(
    cueKey: string,
    speakerId: string,
    text: string,
    voiceId: string,
    hooks?: {
      onAudioStart?: (durationMs: number) => void;
      onAudioError?: (detail: string) => void;
    },
  ): Promise<"completed" | "cancelled" | "error"> {
    this.stopReplayAudio();
    const trimmed = text.trim();
    if (!trimmed) {
      return "completed";
    }
    const seq = ++this.replaySeq;
    const speechId = `replay_${seq}_${cueKey}`;
    this.activeReplaySpeechId = speechId;

    try {
      const synth = await this.requestSynthesize(speechId, trimmed, voiceId || "mio", false);
      if (this.replaySeq !== seq || this.activeReplaySpeechId !== speechId) {
        return "cancelled";
      }

      const ctx = this.ensureAudioContext();
      if (ctx.state === "suspended") {
        await ctx.resume();
      }
      if (this.replaySeq !== seq || this.activeReplaySpeechId !== speechId) {
        return "cancelled";
      }

      const buffer = ctx.createBuffer(1, synth.audio.length, synth.sampleRate);
      buffer.copyToChannel(new Float32Array(synth.audio), 0);

      const source = ctx.createBufferSource();
      source.buffer = buffer;
      source.connect(ctx.destination);
      this.activeReplaySource = source;

      const startedAt = ctx.currentTime;
      hooks?.onAudioStart?.(synth.durationMs);

      const outcome = await new Promise<"completed" | "cancelled">((resolve) => {
        let finished = false;
        const finish = (res: "completed" | "cancelled") => {
          if (finished) return;
          finished = true;
          if (this.replayRafId !== null) {
            window.cancelAnimationFrame(this.replayRafId);
            this.replayRafId = null;
          }
          if (this.activeReplaySource === source) {
            this.activeReplaySource = null;
          }
          this.callbacks.onLipSyncLevel(null, 0);
          resolve(res);
        };

        source.onended = () => {
          finish(this.replaySeq === seq ? "completed" : "cancelled");
        };

        const tickLipSync = () => {
          if (finished || this.replaySeq !== seq) {
            finish("cancelled");
            return;
          }
          const elapsedMs = Math.max(0, (ctx.currentTime - startedAt) * 1000);
          const idx = Math.floor(elapsedMs / 20);
          const level = idx >= 0 && idx < synth.envelope.length ? synth.envelope[idx] : 0;
          this.callbacks.onLipSyncLevel(speakerId, level);
          this.replayRafId = window.requestAnimationFrame(tickLipSync);
        };

        source.start(0);
        this.replayRafId = window.requestAnimationFrame(tickLipSync);
      });

      if (this.activeReplaySpeechId === speechId) {
        this.activeReplaySpeechId = null;
      }
      return outcome;
    } catch (err) {
      if (this.replaySeq !== seq) {
        return "cancelled";
      }
      if (this.activeReplaySpeechId === speechId) {
        this.activeReplaySpeechId = null;
      }
      this.callbacks.onLipSyncLevel(null, 0);
      hooks?.onAudioError?.(err instanceof Error ? err.message : String(err));
      return "error";
    }
  }

  /** 振り返り再生の音声合成・再生を即座にキャンセル・停止する。 */
  public stopReplayAudio(): void {
    this.replaySeq += 1;
    const cancellingId = this.activeReplaySpeechId;
    this.activeReplaySpeechId = null;
    if (cancellingId) {
      const slot = this.pending.get(cancellingId);
      if (slot) {
        this.pending.delete(cancellingId);
        slot.reject(new Error("replay_cancelled"));
      }
    }
    if (this.replayRafId !== null) {
      window.cancelAnimationFrame(this.replayRafId);
      this.replayRafId = null;
    }
    if (this.activeReplaySource) {
      try {
        this.activeReplaySource.onended = null;
        this.activeReplaySource.stop();
        this.activeReplaySource.disconnect();
      } catch {
        // 既に停止済みの場合を無視
      }
      this.activeReplaySource = null;
    }
    this.callbacks.onLipSyncLevel(null, 0);
  }

  private requestSynthesize(
    speechId: string,
    text: string,
    voiceId: string,
    simulateFailure: boolean,
  ): Promise<{
    audio: Float32Array;
    sampleRate: number;
    envelope: number[];
    durationMs: number;
  }> {
    const worker = this.ensureWorker();
    return new Promise((resolve, reject) => {
      this.pending.set(speechId, { resolve, reject });
      worker.postMessage({
        type: "synthesize",
        speechId,
        text,
        voiceId,
        simulateFailure,
      } satisfies WorkerRequest);
    });
  }

  private stopAnimationTimers(): void {
    if (this.rafId !== null) {
      window.cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    if (this.progressTimer !== null) {
      window.clearInterval(this.progressTimer);
      this.progressTimer = null;
    }
  }

  private stopLocalPlaybackOnly(): void {
    this.stopAnimationTimers();
    if (this.activeSource) {
      try {
        this.activeSource.onended = null;
        this.activeSource.stop();
        this.activeSource.disconnect();
      } catch {
        // 既に停止済みの場合を無視
      }
      this.activeSource = null;
    }
    this.callbacks.onLipSyncLevel(null, 0);
  }
}
