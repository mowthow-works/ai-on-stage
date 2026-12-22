/// <reference lib="webworker" />
import { load as loadTts, type Speaker } from "chibi-runtime/tts";
import { computeLipSyncEnvelope } from "./envelope";

export type WorkerRequest =
  | { type: "warmup" }
  | {
      type: "synthesize";
      speechId: string;
      text: string;
      voiceId: string;
      speed?: number;
      simulateFailure?: boolean;
    };

export type WorkerResponse =
  | { type: "status"; phase: "loading" | "ready" | "error"; detail: string }
  | {
      type: "synthesized";
      speechId: string;
      audio: Float32Array;
      sampleRate: number;
      envelope: number[];
      durationMs: number;
    }
  | { type: "error"; speechId: string; detail: string };

let speakerPromise: Promise<Speaker> | null = null;

async function ensureSpeaker(): Promise<Speaker> {
  if (!speakerPromise) {
    postMessage({
      type: "status",
      phase: "loading",
      detail: "chibi-tts / chibi-yomi モデルを初回自動取得中…",
    } satisfies WorkerResponse);

    speakerPromise = loadTts("chibi-tts", {
      progress: (fraction: number) => {
        const pct = Math.max(0, Math.min(100, Math.round(fraction * 100)));
        postMessage({
          type: "status",
          phase: "loading",
          detail: `chibi-tts モデル初回取得中… ${pct}%`,
        } satisfies WorkerResponse);
      },
    })
      .then((sp) => {
        postMessage({
          type: "status",
          phase: "ready",
          detail: `chibi-tts 準備完了（声: ${sp.voices.join(", ")}）`,
        } satisfies WorkerResponse);
        return sp;
      })
      .catch((err) => {
        speakerPromise = null;
        const msg = err instanceof Error ? err.message : String(err);
        postMessage({
          type: "status",
          phase: "error",
          detail: `chibi-tts 読み込み失敗: ${msg}`,
        } satisfies WorkerResponse);
        throw err;
      });
  }
  return speakerPromise;
}

self.onmessage = async (ev: MessageEvent<WorkerRequest>) => {
  const msg = ev.data;
  if (msg.type === "warmup") {
    try {
      await ensureSpeaker();
    } catch {
      // status イベントで通知済み
    }
    return;
  }

  if (msg.type === "synthesize") {
    if (msg.simulateFailure) {
      postMessage({
        type: "error",
        speechId: msg.speechId,
        detail: "テスト用シミュレーション: chibi-tts 音声合成エラー",
      } satisfies WorkerResponse);
      return;
    }

    try {
      const speaker = await ensureSpeaker();
      const voice = speaker.voices.includes(msg.voiceId)
        ? msg.voiceId
        : speaker.voices[0] ?? "mio";
      const { audio, sampleRate } = speaker.speak(msg.text, {
        voice,
        speed: msg.speed ?? 1.0,
      });
      const envelope = computeLipSyncEnvelope(audio, sampleRate, 20);
      const durationMs = Math.round((audio.length / Math.max(1, sampleRate)) * 1000);
      const reply: WorkerResponse = {
        type: "synthesized",
        speechId: msg.speechId,
        audio,
        sampleRate,
        envelope,
        durationMs,
      };
      self.postMessage(reply, [audio.buffer]);
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err);
      postMessage({
        type: "error",
        speechId: msg.speechId,
        detail: `chibi-tts 合成エラー: ${detail}`,
      } satisfies WorkerResponse);
    }
  }
};
