import type { Participant, ParticipantPermissions } from "../types/stage";

export const DEFAULT_RELAY_MAX_ROUNDS = 20;
export const MIN_RELAY_MAX_ROUNDS = 1;
export const MAX_RELAY_MAX_ROUNDS = 50;

export type AvatarVisualState =
  | "speaking"
  | "waiting_reply"
  | "online"
  | "spectating"
  | "offline";

export interface ResolveVisualStateInput {
  isSpeaking: boolean;
  isWaitingReply: boolean;
  presence: string;
  clientKind: string;
  canPost: boolean;
  leaseReleased: boolean;
}

/**
 * 舞台カード上のアバター視覚状態（攻殻＋マクロス通信HUD風の5段階）を判定する。
 */
export function resolveParticipantVisualState(
  input: ResolveVisualStateInput,
): AvatarVisualState {
  if (input.isSpeaking) return "speaking";
  if (input.isWaitingReply) return "waiting_reply";
  if (input.presence === "offline") return "offline";
  if (input.leaseReleased) return "spectating";
  if (input.clientKind !== "local_demo" && !input.canPost) return "spectating";
  return "online";
}

export interface CreateThreadActionState {
  canStartRelay: boolean;
  relayReadyCount: number;
  missingCount: number;
  primaryLabel: string;
  hint: string | null;
}

/**
 * リレー可能参加者数に応じて、左サイドバーのスレッド作成主ボタンの文言と挙動を決める。
 */
export function resolveCreateThreadActionState(
  participants: Participant[],
): CreateThreadActionState {
  const relayReadyCount = participants.filter(
    (p) =>
      p.permissions.can_relay &&
      p.permissions.can_post &&
      p.presence !== "offline",
  ).length;

  if (relayReadyCount >= 2) {
    return {
      canStartRelay: true,
      relayReadyCount,
      missingCount: 0,
      primaryLabel: "▶ 会話を始める",
      hint: null,
    };
  }

  const missingCount = Math.max(0, 2 - relayReadyCount);
  return {
    canStartRelay: false,
    relayReadyCount,
    missingCount,
    primaryLabel: "＋ スレッド作成（参加待ち）",
    hint: `あと ${missingCount} 名が投稿・リレー許可で参加すると自動でリレー開始できます`,
  };
}

export function clampRelayMaxRounds(rawValue: unknown): number {
  const parsed = Number(rawValue);
  if (!Number.isFinite(parsed) || parsed <= 0) {
    return DEFAULT_RELAY_MAX_ROUNDS;
  }
  return Math.max(
    MIN_RELAY_MAX_ROUNDS,
    Math.min(MAX_RELAY_MAX_ROUNDS, Math.floor(parsed)),
  );
}

export function buildJoinPresetPermissions(
  preset: "full" | "observer",
): ParticipantPermissions {
  if (preset === "full") {
    return {
      can_read: true,
      can_post: true,
      can_relay: true,
      tts_enabled: true,
    };
  }
  return {
    can_read: true,
    can_post: false,
    can_relay: false,
    tts_enabled: true,
  };
}
