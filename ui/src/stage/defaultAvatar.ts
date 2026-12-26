import type { Participant } from "../types/stage";

export type DefaultAvatarKind = "human" | "ai";
export type DefaultAvatarEmotion =
  | "neutral"
  | "happy"
  | "gentle"
  | "serious"
  | "surprised"
  | "sad";

export interface DefaultAvatarSpec {
  kind: DefaultAvatarKind;
  src: string;
  accentColor: string;
  waveColor: string;
}

export interface DefaultAvatarEmotionEffect {
  emotion: DefaultAvatarEmotion;
  accentColor: string;
  waveColor: string;
  orbitDurationSec: number;
  badgeSymbol: string | null;
}

export const DEFAULT_HUMAN_AVATAR_URL = "/avatars/default-avatar-voiceonly-pop.webp?v=1";
export const DEFAULT_AI_AVATAR_URL = "/avatars/default-avatar-ai-anim.webp?v=2";
export const DEFAULT_HUMAN_ACCENT = "#38bdf8";
export const DEFAULT_AI_ACCENT = "#8b5cf6";

export function normalizeDefaultAvatarEmotion(raw: string | null | undefined): DefaultAvatarEmotion {
  const key = (raw || "").trim().toLowerCase();
  if (
    key === "happy" ||
    key === "gentle" ||
    key === "serious" ||
    key === "surprised" ||
    key === "sad"
  ) {
    return key;
  }
  return "neutral";
}

/**
 * 既定アバター A/B の感情表現 3点セット（色・AI外周リング回転速度・右上感情記号）を解決する。
 * PoC の調整がしやすいよう、色・周期・記号をこの1関数に集約している。
 */
export function resolveDefaultAvatarEmotionEffect(
  kind: DefaultAvatarKind,
  rawEmotion: string | null | undefined,
): DefaultAvatarEmotionEffect {
  const emotion = normalizeDefaultAvatarEmotion(rawEmotion);
  switch (emotion) {
    case "happy":
      return {
        emotion,
        accentColor: "#f3d58d",
        waveColor: "#f6e0ab",
        orbitDurationSec: 3.6,
        badgeSymbol: "♪",
      };
    case "gentle":
      return {
        emotion,
        accentColor: "#34d399",
        waveColor: "#6ee7b7",
        orbitDurationSec: 7.0,
        badgeSymbol: "✦",
      };
    case "serious":
      return {
        emotion,
        accentColor: "#60a5fa",
        waveColor: "#93c5fd",
        orbitDurationSec: 4.5,
        badgeSymbol: "…",
      };
    case "surprised":
      return {
        emotion,
        accentColor: "#22d3ee",
        waveColor: "#67e8f9",
        orbitDurationSec: 2.4,
        badgeSymbol: "!!",
      };
    case "sad":
      return {
        emotion,
        accentColor: "#6366f1",
        waveColor: "#818cf8",
        orbitDurationSec: 14.0,
        badgeSymbol: "💧",
      };
    case "neutral":
    default:
      return {
        emotion: "neutral",
        accentColor: kind === "human" ? DEFAULT_HUMAN_ACCENT : DEFAULT_AI_ACCENT,
        waveColor: kind === "human" ? "#38bdf8" : "#a78bfa",
        orbitDurationSec: 10.0,
        badgeSymbol: null,
      };
  }
}

/**
 * 自分の絵（立ち絵・アイコン）を持たない参加者の既定アバター A/B を解決する。
 * - 人間参加者（client_kind === "human" または p_human）→ A（人間・記号寄り / シアン基調）
 * - 絵を持たない AI 参加者（Codex / Antigravity 等）→ B（AI・記号寄り / 紫基調）
 * - すでに自分の絵（customSpriteUrl）を持っている場合は null を返し、既定アバターで上書きしない。
 */
export function resolveDefaultAvatar(
  participant: Pick<Participant, "participant_id" | "client_kind">,
  customSpriteUrl: string | null | undefined,
): DefaultAvatarSpec | null {
  if (customSpriteUrl && customSpriteUrl.trim().length > 0) {
    return null;
  }
  const isHuman =
    participant.client_kind === "human" || participant.participant_id === "p_human";
  if (isHuman) {
    return {
      kind: "human",
      src: DEFAULT_HUMAN_AVATAR_URL,
      accentColor: DEFAULT_HUMAN_ACCENT,
      waveColor: "#38bdf8",
    };
  }
  return {
    kind: "ai",
    src: DEFAULT_AI_AVATAR_URL,
    accentColor: DEFAULT_AI_ACCENT,
    waveColor: "#a78bfa",
  };
}

/**
 * 発話中の音量レベル（0..1）から、下部音声波形バー（7本）の正規化高さ（0.2..1.0）を計算する。
 * 中央ほど大きく振れ、非発話時は静かな最小値（0.22）を返す。
 */
export function computeVoiceWaveHeights(level: number, isSpeaking: boolean): number[] {
  const weights = [0.46, 0.72, 0.94, 1.0, 0.92, 0.7, 0.44];
  const clamped = Number.isFinite(level) ? Math.max(0, Math.min(1, level)) : 0;
  if (!isSpeaking) {
    return weights.map(() => 0.22);
  }
  const floor = 0.28;
  const effective = Math.max(0.18, clamped);
  return weights.map((w) => {
    const h = floor + effective * w * (1 - floor);
    return Number(Math.max(0.2, Math.min(1, h)).toFixed(3));
  });
}
