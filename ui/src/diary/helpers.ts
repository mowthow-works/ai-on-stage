import type {
  DiaryParticipantSummary,
  DiaryPostItem,
  DiarySearchResponse,
} from "../types/stage";

export type DiaryViewMode = "mine" | "all" | "threads";
export type DiaryDatePreset = "all" | "today" | "7d" | "30d" | "custom";

export interface GroupedDiaryParticipant {
  display_name: string;
  active_count: number;
  retracted_count: number;
  total_count: number;
}

/**
 * Issue #57: 観察日記の閲覧用「参加者」フィルタ向けに表示名単位でセッション別件数を合算する。
 * （撤回操作の権限判定には使用せず、表示・閲覧絞り込みのみに使用する）
 */
export function groupDiaryParticipantsByName(
  summaries: DiaryParticipantSummary[],
): GroupedDiaryParticipant[] {
  const map = new Map<string, GroupedDiaryParticipant>();
  for (const s of summaries) {
    const name = (s.display_name || s.participant_id || "").trim();
    if (!name) continue;
    const prev = map.get(name);
    if (prev) {
      prev.active_count += s.active_post_count;
      prev.retracted_count += s.retracted_post_count;
      prev.total_count += s.active_post_count + s.retracted_post_count;
    } else {
      map.set(name, {
        display_name: name,
        active_count: s.active_post_count,
        retracted_count: s.retracted_post_count,
        total_count: s.active_post_count + s.retracted_post_count,
      });
    }
  }
  return [...map.values()].sort(
    (a, b) => b.total_count - a.total_count || a.display_name.localeCompare(b.display_name, "ja"),
  );
}

function formatLocalYmd(date: Date): string {
  const y = date.getFullYear();
  const m = String(date.getMonth() + 1).padStart(2, "0");
  const d = String(date.getDate()).padStart(2, "0");
  return `${y}-${m}-${d}`;
}

/**
 * 観察日記の期間プリセットからローカル日付範囲（`YYYY-MM-DD`）を算出する。
 */
export function computeDiaryDateRange(
  preset: DiaryDatePreset,
  now: Date = new Date(),
): { dateFrom: string; dateTo: string } {
  if (preset === "all" || preset === "custom") {
    return { dateFrom: "", dateTo: "" };
  }
  const todayStr = formatLocalYmd(now);
  if (preset === "today") {
    return { dateFrom: todayStr, dateTo: todayStr };
  }
  const daysBack = preset === "7d" ? 6 : 29;
  const from = new Date(now.getFullYear(), now.getMonth(), now.getDate() - daysBack);
  return { dateFrom: formatLocalYmd(from), dateTo: todayStr };
}

/**
 * 観察日記 UI 上でその投稿に「🗑 撤回…」ボタンを表示してよいか判定する。
 * - 「自分の投稿（管理）」モードでのみ表示
 * - 未撤回かつローカル主体の投稿（`can_retract_from_ui === true`）のみ許可
 * - 現在の操作主体（`activeActorId`）と投稿者（`item.speaker`）が完全一致する場合のみ許可
 */
export function canRetractDiaryItem(
  item: Pick<DiaryPostItem, "speaker" | "retracted" | "can_retract_from_ui">,
  mode: DiaryViewMode,
  activeActorId: string | null,
): boolean {
  if (mode !== "mine") return false;
  if (!activeActorId || !activeActorId.trim()) return false;
  if (item.retracted || !item.can_retract_from_ui) return false;
  return item.speaker === activeActorId;
}

export function formatDiarySummaryText(
  res: Pick<
    DiarySearchResponse,
    "total_matched" | "total_active" | "total_retracted" | "scanned_threads"
  >,
  includeRetracted: boolean,
): string {
  const retractedSuffix = includeRetracted
    ? `（うち撤回済 ${res.total_retracted}件表示中）`
    : res.total_retracted > 0
      ? `（撤回済 ${res.total_retracted}件は非表示）`
      : "";
  return `該当 ${res.total_matched}件 / 有効 ${res.total_active}件${retractedSuffix} ・ 対象 ${res.scanned_threads}スレッド`;
}

export function formatDiaryDateTime(iso: string): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) {
    return iso.slice(0, 16).replace("T", " ");
  }
  const y = d.getFullYear();
  const mo = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${y}/${mo}/${day} ${hh}:${mm}`;
}

export function formatDiarySourceLabel(sourceKind: string, isDemo: boolean): string {
  if (isDemo || sourceKind === "local_demo") return "ローカルデモ";
  switch ((sourceKind || "").trim().toLowerCase()) {
    case "":
    case "direct":
      return "ローカル投稿";
    case "mascot_mcp":
      return "マスコットMCP";
    case "mcp_board":
    case "mcp_pull":
      return "外部AI MCP";
    default:
      return sourceKind;
  }
}
