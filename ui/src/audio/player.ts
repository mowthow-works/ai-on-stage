import type { SpeechCancelPayload, SpeechDispatchPayload } from "../types/stage";
import type { WorkerRequest, WorkerResponse } from "./tts.worker";

export interface SpeechPlayerCallbacks {
  onEngineStatus: (phase: "idle" | "loading" | "ready" | "error", detail: string) => void;
  onLipSyncLevel: (speakerId: string | null, level: number) => void;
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
      const synth = await this.requestSynthesize(
        payload.speech_id,
        payload.text,
        payload.voice_id,
        shouldFail,
      );

      if (this.activeSpeechId !== payload.speech_id) {
        return;
      }

      const ctx = this.ensureAudioContext();
      if (ctx.state === "suspended") {
        await ctx.resume();
      }
      const buffer = ctx.createBuffer(1, synth.audio.length, synth.sampleRate);
      buffer.copyToChannel(new Float32Array(synth.audio), 0);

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
          const level = idx >= 0 && idx < synth.envelope.length ? synth.envelope[idx] : 0;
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
          synth.durationMs,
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
