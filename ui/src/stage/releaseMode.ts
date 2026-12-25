import type { Participant } from "../types/stage";

export const HUMAN_HOST_PARTICIPANT_ID = "p_human";
export const HUMAN_HOST_DISPLAY_NAME = "あなた";

export interface ComposerUiConfig {
  showSpeakerSelect: boolean;
  showHumanBadge: boolean;
  showDevSubRow: boolean;
  placeholder: string;
  submitLabel: string;
}

/**
 * 通常リリースモード（demoMode=false）と `--demo` 起動時（demoMode=true）の
 * 下部コメント欄・検証用補助UIの表示設定を返す。
 */
export function resolveComposerUiConfig(demoMode: boolean): ComposerUiConfig {
  if (demoMode) {
    return {
      showSpeakerSelect: true,
      showHumanBadge: false,
      showDevSubRow: true,
      placeholder: "投稿メッセージを入力（[happy] などの感情タグも使えます）…",
      submitLabel: "投稿＆読み上げ",
    };
  }
  return {
    showSpeakerSelect: false,
    showHumanBadge: true,
    showDevSubRow: false,
    placeholder: "司会コメントをログへ記録（AIの自動返信は行いません）…",
    submitLabel: "コメントを記録",
  };
}

/**
 * 手動投稿セレクト（`--demo` 時のみ表示）に出してよい参加者のみを抽出する。
 * 外部 AI・マスコット名でのなりすまし投稿を防ぐため、`local_demo` のみ許可する。
 */
export function filterManualComposerParticipants(participants: Participant[]): Participant[] {
  return participants.filter((p) => p.client_kind === "local_demo" && p.permissions.can_post);
}

/**
 * ログヘッダーに表示する簡潔なメタ文言と、開発者向け詳細（ツールチップ用）を生成する。
 */
export function resolveThreadMetaDisplay(
  threadId: string,
  postCount: number,
  presenceCount: number,
): { text: string; tooltip: string } {
  return {
    text: `レス ${postCount} 件`,
    tooltip: `スレッドID: ${threadId} / presence記録 ${presenceCount} 件（レス番号非消費）`,
  };
}
