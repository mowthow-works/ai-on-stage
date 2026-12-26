import type {
  CapabilityApprovalRequestEvent,
  DeclaredCapabilitiesRecord,
  Participant,
} from "../types/stage";

export const RETRACTED_POST_PLACEHOLDER = "（この投稿は本人により取り消されました）";

export function formatOwnerLabelChip(ownerLabel?: string | null): string | null {
  const trimmed = ownerLabel?.trim();
  if (!trimmed) return null;
  return `自己申告: ${trimmed}`;
}

export function summarizeDeclaredCapabilities(
  decl?: DeclaredCapabilitiesRecord | null,
): string | null {
  if (!decl) return null;
  const caps: string[] = [];
  if (decl.voice_mode === "real") caps.push("実声");
  if (decl.avatar_mode === "parts") caps.push("口パク立ち絵");
  else if (decl.avatar_mode === "png") caps.push("静止画");
  if (decl.lease_supported) caps.push("単体非表示リース");

  const capLabel = caps.length > 0 ? caps.join("・") : "基本機能";
  switch (decl.status) {
    case "pending_approval":
      return `⏳ 能力承認待ち (${capLabel})`;
    case "approved":
      return `✓ 拡張承認済 (${capLabel})`;
    case "fallback":
      return `⚠ chibi-ttsへフォールバック`;
    case "rejected":
      return `chibi-tts (拡張却下)`;
    default:
      return null;
  }
}

export function formatCapabilityApprovalSummary(
  req: CapabilityApprovalRequestEvent,
): string {
  const ownerNote = req.owner_label?.trim()
    ? ` / 持ち主（自己申告）: ${req.owner_label.trim()}`
    : "";
  const caps: string[] = [];
  if (req.voice_mode === "real") caps.push("実声(render_speech)");
  if (req.avatar_mode === "parts") caps.push("立ち絵パーツ(get_stage_profile)");
  if (req.lease_supported) caps.push("舞台参加リース(stage_participation)");
  const capsStr = caps.length > 0 ? caps.join("・") : "マスコット拡張";
  const toolsNote =
    req.tools.length > 0 ? ` / 申告ツール: ${req.tools.join(", ")}` : "";
  return (
    `🔐 拡張能力の自己申告：「${req.display_name}」(${req.participant_id}${ownerNote}) が ` +
    `接続先 ${req.endpoint_url} で [${capsStr}] の利用を申告しました${toolsNote}。` +
    `（自動接続していません。接続先ホスト・ポートを確認し、承認する場合のみマスコット側 Bearer トークンを入力してください）`
  );
}

export interface ExternalJoinSummary {
  connectedCount: number;
  pendingPostCount: number;
  pendingCapCount: number;
}

export function computeExternalJoinSummary(
  participants: Participant[],
): ExternalJoinSummary {
  let connectedCount = 0;
  let pendingPostCount = 0;
  let pendingCapCount = 0;
  for (const p of participants) {
    if (p.client_kind === "local_demo") continue;
    connectedCount += 1;
    if (!p.permissions.can_post) {
      pendingPostCount += 1;
    }
    if (p.declared_capabilities?.status === "pending_approval") {
      pendingCapCount += 1;
    }
  }
  return { connectedCount, pendingPostCount, pendingCapCount };
}

/**
 * 退出→即時再参加（新 participant_id）による承認バナー連打を抑止するため、
 * display_name を正規化したクールダウンキーを生成する（重複サフィックス ` #2` 等は剥がす）。
 */
export function normalizeApprovalNameKey(displayName: string): string {
  const base = displayName
    .trim()
    .replace(/\s+#\d+$/u, "")
    .replace(/\s+/gu, " ")
    .toLowerCase();
  return `name:${base}`;
}

export function recordApprovalDismissal(
  dismissedMap: Map<string, number>,
  participantId: string,
  displayName: string,
  nowMs: number,
  cooldownMs: number,
): void {
  const until = nowMs + cooldownMs;
  if (participantId.trim()) {
    dismissedMap.set(participantId.trim(), until);
  }
  const nameKey = normalizeApprovalNameKey(displayName);
  if (nameKey !== "name:") {
    dismissedMap.set(nameKey, until);
  }
}

export function isApprovalDismissed(
  dismissedMap: Map<string, number>,
  participantId: string,
  displayName: string,
  nowMs: number,
): boolean {
  const byId = dismissedMap.get(participantId.trim()) ?? 0;
  if (nowMs < byId) return true;
  const nameKey = normalizeApprovalNameKey(displayName);
  if (nameKey !== "name:") {
    const byName = dismissedMap.get(nameKey) ?? 0;
    if (nowMs < byName) return true;
  }
  return false;
}
