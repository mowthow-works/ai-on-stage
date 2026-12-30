import { computeLipSyncEnvelope } from "./envelope";
import {
  formatPartialFallbackReason,
  normalizeDispatchSegments,
  runSentencePlaybackPipeline,
} from "./sentencePipeline";
import type {
  RenderedMascotSpeech,
  SpeechCancelPayload,
  SpeechDispatchPayload,
} from "../types/stage";
import type { WorkerRequest, WorkerResponse } from "./tts.worker";

export interface SpeechPlayerCallbacks {
  onEngineStatus: (phase: "idle" | "loading" | "ready" | "error", detail: string) => void;
  onLipSyncLevel: (speakerId: string | null, level: number) => void;
  onSegmentEmotionChange?: (
    speakerId: string,
    emotion: string,
    segmentIndex: number,
    segmentCount: number,
  ) => void;
  onSpeechEnd?: (speakerId: string, cancelled: boolean) => void;
  onRenderMascotSpeech?: (
    speakerId: string,
    text: string,
    emotion: string,
    engine?: string,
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
  private dispatchSeq = 0;
  private rafId: number | null = null;
  private progressTimer: number | null = null;
  private pending = new Map<string, PendingSynth>();
  private simulateNextFailure = false;
  private replaySeq = 0;
  private activeReplaySpeechId: string | null = null;
  private activeReplaySource: AudioBufferSourceNode | null = null;
  private replayRafId: number | null = null;
  private recordingDest: MediaStreamAudioDestinationNode | null = null;
  private recordingKeepAliveOsc: OscillatorNode | null = null;
  private recordingKeepAliveGain: GainNode | null = null;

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

  /**
   * 録画用のデジタル音声ストリームを取得する（全TTSエンジンの再生音声をクリアに分岐）。
   * 無音区間で MediaRecorder の音声トラックが脱落・音ズレするのを防ぐため極小無音ノードを接続する。
   */
  public acquireRecordingAudioStream(): MediaStream {
    const ctx = this.ensureAudioContext();
    if (!this.recordingDest) {
      this.recordingDest = ctx.createMediaStreamDestination();
    }
    if (!this.recordingKeepAliveOsc) {
      try {
        const osc = ctx.createOscillator();
        const gain = ctx.createGain();
        osc.frequency.value = 240;
        gain.gain.value = 0.00001;
        osc.connect(gain);
        gain.connect(this.recordingDest);
        osc.start();
        this.recordingKeepAliveOsc = osc;
        this.recordingKeepAliveGain = gain;
      } catch {
        // 無音キープアライブ生成失敗時も本体ストリームは返却する
      }
    }
    return this.recordingDest.stream;
  }

  /** 録画終了時に無音キープアライブノードを解放する。 */
  public releaseRecordingAudioStream(): void {
    if (this.recordingKeepAliveOsc) {
      try {
        this.recordingKeepAliveOsc.stop();
        this.recordingKeepAliveOsc.disconnect();
      } catch {
        // ignore
      }
      this.recordingKeepAliveOsc = null;
    }
    if (this.recordingKeepAliveGain) {
      try {
        this.recordingKeepAliveGain.disconnect();
      } catch {
        // ignore
      }
      this.recordingKeepAliveGain = null;
    }
  }

  public async handleDispatch(payload: SpeechDispatchPayload): Promise<void> {
    this.stopLocalPlaybackOnly();
    const mySeq = ++this.dispatchSeq;
    this.activeSpeechId = payload.speech_id;
    this.activeSpeakerId = payload.speaker;

    const shouldFail = this.simulateNextFailure;
    if (shouldFail) {
      this.simulateNextFailure = false;
    }

    const isCancelled = () =>
      this.dispatchSeq !== mySeq || this.activeSpeechId !== payload.speech_id;

    const segments = normalizeDispatchSegments(payload);
    if (segments.length === 0) {
      if (!isCancelled()) {
        this.activeSpeechId = null;
        this.activeSpeakerId = null;
        await this.callbacks.onReportResult(
          payload.speech_id,
          "skipped",
          null,
          "読み上げ対象セグメントが空のため省略しました",
        );
        this.callbacks.onSpeechEnd?.(payload.speaker, false);
      }
      return;
    }

    try {
      await this.callbacks.onReportProgress(payload.speech_id, "synth_started");

      const ctx = this.ensureAudioContext();
      if (ctx.state === "suspended") {
        await ctx.resume();
      }
      if (isCancelled()) return;

      const hasPushedAudio =
        payload.engine === "pushed_audio" &&
        segments.some((s) => typeof s.audio_base64 === "string" && s.audio_base64.length > 0);
      const preferMascot = Boolean(
        !shouldFail &&
          (hasPushedAudio ||
            ((payload.engine === "mascot_render" || payload.engine === "irodori_cpu") &&
              this.callbacks.onRenderMascotSpeech)),
      );

      const result = await runSentencePlaybackPipeline<AudioBuffer>({
        segments,
        preferMascot,
        isCancelled,
        synthesizeMascot:
          hasPushedAudio || this.callbacks.onRenderMascotSpeech
            ? async (seg) => {
                if (hasPushedAudio && seg.audio_base64) {
                  const rawBin = window.atob(seg.audio_base64);
                  const bytes = new Uint8Array(rawBin.length);
                  for (let i = 0; i < rawBin.length; i += 1) {
                    bytes[i] = rawBin.charCodeAt(i);
                  }
                  const buffer = await ctx.decodeAudioData(bytes.buffer.slice(0));
                  const durationMs = Math.round(buffer.duration * 1000);
                  const envelope = computeLipSyncEnvelope(
                    buffer.getChannelData(0),
                    buffer.sampleRate,
                    20,
                  );
                  return { buffer, envelope, durationMs };
                }
                const rendered = await this.callbacks.onRenderMascotSpeech!(
                  payload.speaker,
                  seg.text,
                  seg.emotion || "neutral",
                  payload.engine,
                );
                const rawBin = window.atob(rendered.audio_base64);
                const bytes = new Uint8Array(rawBin.length);
                for (let i = 0; i < rawBin.length; i += 1) {
                  bytes[i] = rawBin.charCodeAt(i);
                }
                const buffer = await ctx.decodeAudioData(bytes.buffer.slice(0));
                const durationMs = rendered.duration_ms ?? Math.round(buffer.duration * 1000);
                const envelope =
                  rendered.lip_sync_envelope && rendered.lip_sync_envelope.length > 0
                    ? rendered.lip_sync_envelope
                    : computeLipSyncEnvelope(buffer.getChannelData(0), buffer.sampleRate, 20);
                return { buffer, envelope, durationMs };
              }
            : undefined,
        synthesizeChibi: async (seg) => {
          const reqId = `${payload.speech_id}_seg_${seg.index}_${mySeq}`;
          const synth = await this.requestSynthesize(
            reqId,
            seg.text,
            payload.voice_id,
            shouldFail,
          );
          const buffer = ctx.createBuffer(1, synth.audio.length, synth.sampleRate);
          buffer.copyToChannel(new Float32Array(synth.audio), 0);
          return {
            buffer,
            envelope: synth.envelope,
            durationMs: synth.durationMs,
          };
        },
        onSegmentStart: (seg, idx, total) => {
          if (isCancelled()) return;
          this.callbacks.onSegmentEmotionChange?.(
            payload.speaker,
            seg.emotion || "neutral",
            idx,
            total,
          );
        },
        playSegment: async (prepared, isFirstAudio) => {
          if (isCancelled()) return;
          if (ctx.state === "suspended") {
            await ctx.resume();
          }
          if (isCancelled()) return;

          const source = ctx.createBufferSource();
          source.buffer = prepared.buffer;
          source.connect(ctx.destination);
          if (this.recordingDest) {
            source.connect(this.recordingDest);
          }
          this.activeSource = source;

          const startedAt = ctx.currentTime;
          await this.callbacks.onReportProgress(
            payload.speech_id,
            isFirstAudio ? "first_audio" : "playing",
          );
          if (isCancelled()) {
            this.stopLocalPlaybackOnly();
            return;
          }

          await new Promise<void>((resolve) => {
            let finished = false;
            const finish = () => {
              if (finished) return;
              finished = true;
              this.stopAnimationTimers();
              if (this.activeSource === source) {
                this.activeSource = null;
              }
              this.callbacks.onLipSyncLevel(null, 0);
              resolve();
            };

            source.onended = () => {
              finish();
            };

            this.progressTimer = window.setInterval(() => {
              if (!isCancelled()) {
                void this.callbacks.onReportProgress(payload.speech_id, "playing");
              }
            }, 2000);

            const tickLipSync = () => {
              if (finished || isCancelled()) {
                finish();
                return;
              }
              const elapsedMs = Math.max(0, (ctx.currentTime - startedAt) * 1000);
              const idx = Math.floor(elapsedMs / 20);
              const level =
                idx >= 0 && idx < prepared.envelope.length ? prepared.envelope[idx] : 0;
              this.callbacks.onLipSyncLevel(payload.speaker, level);
              this.rafId = window.requestAnimationFrame(tickLipSync);
            };

            source.start(0);
            this.rafId = window.requestAnimationFrame(tickLipSync);
          });
        },
      });

      if (!isCancelled()) {
        this.activeSpeechId = null;
        this.activeSpeakerId = null;
        this.activeSource = null;
        if (result.allFailedError) {
          await this.callbacks.onReportResult(
            payload.speech_id,
            "error",
            null,
            result.allFailedError,
          );
        } else {
          const partialReason = formatPartialFallbackReason(
            segments.length,
            result.fallbackNotes,
          );
          await this.callbacks.onReportResult(
            payload.speech_id,
            "completed",
            result.totalDurationMs,
            partialReason,
          );
        }
        this.callbacks.onSpeechEnd?.(payload.speaker, false);
      }
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err);
      if (!isCancelled()) {
        this.activeSpeechId = null;
        this.activeSpeakerId = null;
        this.stopLocalPlaybackOnly();
        await this.callbacks.onReportResult(payload.speech_id, "error", null, detail);
        this.callbacks.onSpeechEnd?.(payload.speaker, false);
      }
    }
  }

  public handleCancel(payload: SpeechCancelPayload): void {
    if (payload.speech_id && this.activeSpeechId && payload.speech_id !== this.activeSpeechId) {
      return;
    }
    this.dispatchSeq += 1;
    const cancellingId = this.activeSpeechId;
    const cancellingSpeaker = this.activeSpeakerId;
    this.activeSpeechId = null;
    this.activeSpeakerId = null;
    if (cancellingId) {
      // 現行文・先読み文すべての pending 合成を即座に破棄
      for (const [reqId, slot] of this.pending.entries()) {
        if (reqId === cancellingId || reqId.startsWith(`${cancellingId}_seg_`)) {
          this.pending.delete(reqId);
          slot.reject(new Error(payload.reason || "cancelled"));
        }
      }
    }
    this.stopLocalPlaybackOnly();
    if (cancellingSpeaker) {
      this.callbacks.onSpeechEnd?.(cancellingSpeaker, true);
    }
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
      if (this.recordingDest) {
        source.connect(this.recordingDest);
      }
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
