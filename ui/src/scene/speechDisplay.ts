import type { LogDrawerPlacement, SpeechDisplayMode } from "../types/stage";

export interface SpeechDisplayResolution {
  mode: SpeechDisplayMode;
  overflowedToSubtitle: boolean;
}

const BUBBLE_MAX_LINES = 3;
const ESTIMATED_FULLWIDTH_CHARS_PER_LINE = 17;

/**
 * 吹き出しテキストの推定表示行数を算出する（日本語全角=1.0、ASCII=0.55 幅換算）。
 * 実ブラウザで実測行数が取れない環境や単体テストのフォールバックとして使用。
 */
export function estimateBubbleDisplayLines(text: string): number {
  const normalized = text.replace(/\r\n/g, "\n").trim();
  if (!normalized) return 0;
  const paragraphs = normalized.split("\n");
  let totalLines = 0;
  for (const para of paragraphs) {
    if (para.length === 0) {
      totalLines += 1;
      continue;
    }
    let units = 0;
    for (const ch of para) {
      const code = ch.codePointAt(0) ?? 0;
      units += code <= 0x7f ? 0.55 : 1.0;
    }
    totalLines += Math.max(1, Math.ceil(units / ESTIMATED_FULLWIDTH_CHARS_PER_LINE));
  }
  return totalLines;
}

/**
 * 1 レス単位で「吹き出し」か「下部字幕」かを決定する。
 * `bubble` 選択中でも表示が 3 行を超える長文は自動で下部字幕へ逃がす（発話途中でジャンプしないよう 1 レス開始時に確定）。
 */
export function resolveEffectiveSpeechMode(
  preferred: SpeechDisplayMode,
  text: string,
  measuredLines?: number | null,
): SpeechDisplayResolution {
  if (preferred === "subtitle") {
    return { mode: "subtitle", overflowedToSubtitle: false };
  }
  const lines =
    typeof measuredLines === "number" && Number.isFinite(measuredLines) && measuredLines > 0
      ? measuredLines
      : estimateBubbleDisplayLines(text);

  if (lines > BUBBLE_MAX_LINES) {
    return { mode: "subtitle", overflowedToSubtitle: true };
  }
  return { mode: "bubble", overflowedToSubtitle: false };
}

/**
 * ウィンドウ寸法からログドロワーの配置（既定: 右、幅 <= 960px または縦長: 下）を決定する。
 */
export function resolveLogDrawerPlacement(width: number, height: number): LogDrawerPlacement {
  if (width <= 960 || height > width) {
    return "bottom";
  }
  return "right";
}

export interface ImmersiveSyncInput {
  immersiveMode: boolean;
  immersiveAutoEntered: boolean;
  dismissedForSession: boolean;
  sessionStarted: boolean;
  speechStillActive: boolean;
  hasDraftOrFocus: boolean;
  recordingActive?: boolean;
}

export interface ImmersiveSyncDecision {
  nextImmersiveMode: boolean;
  nextAutoEntered: boolean;
  nextDismissedForSession: boolean;
  changed: boolean;
}

/**
 * 会話／振り返りセッションの状態更新に対する自動没入モードの遷移を決定する。
 * 同一セッション中にユーザーが手動でメニューへ戻した（`dismissedForSession === true`）場合は、
 * セッションおよび発話キューが完全に終了するまで自動没入を再発動しない。
 */
export function computeAutoImmersiveTransition(
  input: ImmersiveSyncInput,
): ImmersiveSyncDecision {
  const {
    immersiveMode,
    immersiveAutoEntered,
    dismissedForSession,
    sessionStarted,
    speechStillActive,
    hasDraftOrFocus,
    recordingActive = false,
  } = input;

  if (sessionStarted) {
    if (!immersiveMode && !dismissedForSession && !hasDraftOrFocus) {
      return {
        nextImmersiveMode: true,
        nextAutoEntered: true,
        nextDismissedForSession: false,
        changed: true,
      };
    }
    return {
      nextImmersiveMode: immersiveMode,
      nextAutoEntered: immersiveAutoEntered,
      nextDismissedForSession: dismissedForSession,
      changed: false,
    };
  }

  if (!speechStillActive) {
    // 没入モードで録画している間は、最後の声の直後に通常画面が末尾へ映り込まないよう自動解除を保留する（Issue #53）
    if (recordingActive && immersiveMode) {
      return {
        nextImmersiveMode: immersiveMode,
        nextAutoEntered: immersiveAutoEntered,
        nextDismissedForSession: dismissedForSession,
        changed: false,
      };
    }
    const shouldAutoExit = immersiveMode && immersiveAutoEntered;
    return {
      nextImmersiveMode: shouldAutoExit ? false : immersiveMode,
      nextAutoEntered: shouldAutoExit ? false : immersiveAutoEntered,
      nextDismissedForSession: false,
      changed: shouldAutoExit,
    };
  }

  return {
    nextImmersiveMode: immersiveMode,
    nextAutoEntered: immersiveAutoEntered,
    nextDismissedForSession: dismissedForSession,
    changed: false,
  };
}
