import type { Participant, ParticipantPermissions, ThreadSummary } from "../types/stage";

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

export type LobbyThreadStatusKind = "running" | "stopped" | "open" | "closed";

export interface LobbyThreadStatusBadge {
  kind: LobbyThreadStatusKind;
  label: string;
  priority: number;
}

/**
 * Issue #57: ロビーおよびスレッド一覧で表示する進行状態バッジを判定する。
 */
export function resolveLobbyThreadStatus(
  thread: Pick<ThreadSummary, "thread_id" | "running" | "stop_reason">,
  activeRelayThreadId: string | null,
  relayRunning: boolean,
): LobbyThreadStatusBadge {
  const isRunning =
    Boolean(thread.running) ||
    (relayRunning && Boolean(activeRelayThreadId) && activeRelayThreadId === thread.thread_id);
  if (isRunning) {
    return { kind: "running", label: "🟢 進行中", priority: 0 };
  }
  if (thread.stop_reason === "moderator_closed") {
    return { kind: "closed", label: "🏁 閉会済", priority: 3 };
  }
  if (thread.stop_reason) {
    return { kind: "stopped", label: "⏸ 停止中", priority: 1 };
  }
  return { kind: "open", label: "💬 待機中", priority: 2 };
}

/**
 * Issue #57: ロビーの状況カード用に、進行中→停止中→待機中→閉会済の順（同順位は新しい順）で並べる。
 */
export function sortThreadsForLobby(
  threads: ThreadSummary[],
  activeRelayThreadId: string | null,
  relayRunning: boolean,
): ThreadSummary[] {
  return [...threads].sort((a, b) => {
    const pa = resolveLobbyThreadStatus(a, activeRelayThreadId, relayRunning).priority;
    const pb = resolveLobbyThreadStatus(b, activeRelayThreadId, relayRunning).priority;
    if (pa !== pb) return pa - pb;
    return b.created_at.localeCompare(a.created_at);
  });
}

export interface ArrivalFxTriggerCheck {
  isPendingPushDnd: boolean;
  clientKind: string;
  isOnCurrentStage: boolean;
  alreadyPlayed: boolean;
  isNewlyJoined: boolean;
  canPost: boolean;
  hasActiveDropSummon: boolean;
}

/**
 * Issue #57: 登場シーケンス（竜巻＋実体化）の空振りを防ぐため、
 * 現在表示中の舞台（ロビーまたは登壇中スレッド）に実際に表示される参加者のみ発火許可する。
 */
export function shouldTriggerArrivalFxOnCurrentStage(
  input: ArrivalFxTriggerCheck,
): boolean {
  if (input.isPendingPushDnd) return false;
  if (input.clientKind === "local_demo") return false;
  if (!input.isOnCurrentStage) return false;
  if (input.alreadyPlayed) return false;
  if (input.hasActiveDropSummon) return false;
  return input.isNewlyJoined || (input.clientKind === "mascot" && input.canPost);
}
