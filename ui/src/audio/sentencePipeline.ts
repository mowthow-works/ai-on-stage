import type { SpeechDispatchPayload, SpeechSegment } from "../types/stage";

export interface SynthesizedSegmentAudio<TBuf> {
  buffer: TBuf;
  envelope: number[];
  durationMs: number;
}

export interface PreparedSegmentAudio<TBuf> extends SynthesizedSegmentAudio<TBuf> {
  segment: SpeechSegment;
  usedFallback: boolean;
  fallbackReason: string | null;
}

export interface SentenceFallbackNote {
  index: number;
  reason: string;
  skipped?: boolean;
}

export interface SentencePipelineResult {
  playedCount: number;
  totalDurationMs: number;
  fallbackNotes: SentenceFallbackNote[];
  cancelled: boolean;
  allFailedError: string | null;
}

export interface SentencePipelineOptions<TBuf> {
  segments: SpeechSegment[];
  preferMascot: boolean;
  isCancelled: () => boolean;
  synthesizeMascot?: (segment: SpeechSegment) => Promise<SynthesizedSegmentAudio<TBuf>>;
  synthesizeChibi: (segment: SpeechSegment) => Promise<SynthesizedSegmentAudio<TBuf>>;
  playSegment: (
    prepared: PreparedSegmentAudio<TBuf>,
    isFirstAudio: boolean,
  ) => Promise<void>;
  onSegmentStart?: (
    segment: SpeechSegment,
    index: number,
    total: number,
    usedFallback: boolean,
  ) => void;
}

export function normalizeDispatchSegments(payload: SpeechDispatchPayload): SpeechSegment[] {
  if (Array.isArray(payload.segments) && payload.segments.length > 0) {
    return payload.segments
      .filter((s) => s && typeof s.text === "string" && s.text.trim().length > 0)
      .map((s, idx) => ({
        index: idx,
        emotion: s.emotion?.trim() || "neutral",
        text: s.text.trim(),
        ...(typeof s.audio_base64 === "string" && s.audio_base64.length > 0
          ? { audio_base64: s.audio_base64 }
          : {}),
      }));
  }
  const text = payload.text?.trim() || "";
  if (!text) return [];
  return [
    {
      index: 0,
      emotion: payload.emotion?.trim() || "neutral",
      text,
    },
  ];
}

export function summarizeSegmentError(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  const lower = raw.toLowerCase();
  if (
    lower.includes("timeout") ||
    lower.includes("timed out") ||
    raw.includes("タイムアウト")
  ) {
    return "タイムアウト";
  }
  if (lower.includes("connect") || raw.includes("接続")) {
    return "接続断";
  }
  if (raw.includes("HTTP 401") || raw.includes("HTTP 403")) {
    return "認証エラー";
  }
  if (raw.includes("レート上限")) {
    return "レート上限";
  }
  const clean = raw.replace(/\s+/g, " ").trim();
  return clean.length > 42 ? `${clean.slice(0, 42)}…` : clean || "合成エラー";
}

export function formatPartialFallbackReason(
  totalSegments: number,
  notes: SentenceFallbackNote[],
): string | null {
  if (notes.length === 0) return null;
  const fallbackOnly = notes.filter((n) => !n.skipped);
  const skippedOnly = notes.filter((n) => n.skipped);
  const detailItems = notes
    .slice(0, 3)
    .map((n) => `#${n.index + 1} ${n.skipped ? "省略" : "代替"}:${n.reason}`);
  const suffix = notes.length > 3 ? ` 他${notes.length - 3}文` : "";

  const parts: string[] = [];
  if (fallbackOnly.length > 0) {
    parts.push(`${fallbackOnly.length}文をchibi-tts代替`);
  }
  if (skippedOnly.length > 0) {
    parts.push(`${skippedOnly.length}文を省略`);
  }
  return `部分フォールバック（全${totalSegments}文中 ${parts.join("・")}: ${detailItems.join(", ")}${suffix}）`;
}

type PrepareOutcome<TBuf> =
  | { kind: "ready"; audio: PreparedSegmentAudio<TBuf> }
  | { kind: "skipped"; note: SentenceFallbackNote; rawError: string }
  | { kind: "cancelled" };

const MAX_CONSECUTIVE_HARD_MASCOT_FAILURES = 3;

/**
 * 1文目即再生（TTFA短縮）＋次1文先読み（深さ1）＋途中1文失敗時の部分フォールバックを実行する純粋パイプライン。
 */
export async function runSentencePlaybackPipeline<TBuf>(
  opts: SentencePipelineOptions<TBuf>,
): Promise<SentencePipelineResult> {
  const { segments, preferMascot, isCancelled, synthesizeMascot, synthesizeChibi, playSegment, onSegmentStart } = opts;
  if (segments.length === 0) {
    return {
      playedCount: 0,
      totalDurationMs: 0,
      fallbackNotes: [],
      cancelled: false,
      allFailedError: null,
    };
  }

  let consecutiveHardFailures = 0;
  const fallbackNotes: SentenceFallbackNote[] = [];
  let playedCount = 0;
  let totalDurationMs = 0;
  let lastError: string | null = null;

  const prepareOne = async (seg: SpeechSegment): Promise<PrepareOutcome<TBuf>> => {
    if (isCancelled()) return { kind: "cancelled" };

    let fallbackReason: string | null = null;
    let usedFallback = false;

    if (preferMascot && synthesizeMascot) {
      if (consecutiveHardFailures < MAX_CONSECUTIVE_HARD_MASCOT_FAILURES) {
        try {
          const rendered = await synthesizeMascot(seg);
          if (isCancelled()) return { kind: "cancelled" };
          consecutiveHardFailures = 0;
          return {
            kind: "ready",
            audio: {
              segment: seg,
              ...rendered,
              usedFallback: false,
              fallbackReason: null,
            },
          };
        } catch (err) {
          if (isCancelled()) return { kind: "cancelled" };
          const raw = err instanceof Error ? err.message : String(err);
          const lower = raw.toLowerCase();
          if (
            lower.includes("connect") ||
            raw.includes("HTTP 401") ||
            raw.includes("HTTP 403") ||
            raw.includes("ドリフト")
          ) {
            consecutiveHardFailures += 1;
          }
          usedFallback = true;
          fallbackReason = summarizeSegmentError(err);
        }
      } else {
        usedFallback = true;
        fallbackReason = "接続断のため代替";
      }
    }

    if (isCancelled()) return { kind: "cancelled" };

    try {
      const synth = await synthesizeChibi(seg);
      if (isCancelled()) return { kind: "cancelled" };
      return {
        kind: "ready",
        audio: {
          segment: seg,
          ...synth,
          usedFallback,
          fallbackReason,
        },
      };
    } catch (err) {
      if (isCancelled()) return { kind: "cancelled" };
      const raw = err instanceof Error ? err.message : String(err);
      return {
        kind: "skipped",
        note: {
          index: seg.index,
          reason: summarizeSegmentError(err),
          skipped: true,
        },
        rawError: raw,
      };
    }
  };

  let nextPrefetch: Promise<PrepareOutcome<TBuf>> | null = null;

  for (let i = 0; i < segments.length; i += 1) {
    if (isCancelled()) {
      return {
        playedCount,
        totalDurationMs,
        fallbackNotes,
        cancelled: true,
        allFailedError: null,
      };
    }

    const currentPromise = nextPrefetch ?? prepareOne(segments[i]);
    nextPrefetch = null;

    const outcome = await currentPromise;
    if (isCancelled() || outcome.kind === "cancelled") {
      return {
        playedCount,
        totalDurationMs,
        fallbackNotes,
        cancelled: true,
        allFailedError: null,
      };
    }

    // 1文再生開始と同時に次の1文だけ先読み開始（深さ1・TTFA短縮＆ギャップ最小化）
    if (i + 1 < segments.length && !isCancelled()) {
      nextPrefetch = prepareOne(segments[i + 1]);
    }

    if (outcome.kind === "skipped") {
      fallbackNotes.push(outcome.note);
      lastError = outcome.rawError;
      continue;
    }

    const prepared = outcome.audio;
    if (prepared.usedFallback && prepared.fallbackReason) {
      fallbackNotes.push({
        index: prepared.segment.index,
        reason: prepared.fallbackReason,
      });
    }

    onSegmentStart?.(prepared.segment, i, segments.length, prepared.usedFallback);
    await playSegment(prepared, playedCount === 0);

    if (isCancelled()) {
      return {
        playedCount,
        totalDurationMs,
        fallbackNotes,
        cancelled: true,
        allFailedError: null,
      };
    }

    playedCount += 1;
    totalDurationMs += prepared.durationMs;
  }

  return {
    playedCount,
    totalDurationMs,
    fallbackNotes,
    cancelled: false,
    allFailedError: playedCount === 0 ? lastError ?? "全セグメントの音声合成に失敗しました" : null,
  };
}
