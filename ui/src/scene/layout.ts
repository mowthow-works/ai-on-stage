import type {
  CastDisplayMode,
  CastLayoutPreset,
  CastPlacement,
  LogPanelLayout,
  LogPanelMode,
  Participant,
  SceneState,
} from "../types/stage";

export const DEFAULT_LOG_PANEL_LAYOUT: LogPanelLayout = {
  mode: "dock_right",
  open: true,
  dock_size: 390,
  float_x_pct: 0.62,
  float_y_pct: 0.08,
  float_w_pct: 0.34,
  float_h_pct: 0.72,
};

export function round3(v: number): number {
  if (!Number.isFinite(v)) return 0;
  return Math.round(v * 1000) / 1000;
}

export function clamp(v: number, min: number, max: number): number {
  if (!Number.isFinite(v)) return min;
  return Math.min(max, Math.max(min, v));
}

export function sceneKeyFromState(
  scene: Pick<SceneState, "background_kind" | "background_id">,
): string {
  return `${scene.background_kind}:${scene.background_id}`;
}

export function normalizeCastDisplayMode(raw?: string | null): CastDisplayMode {
  const lower = (raw ?? "").trim().toLowerCase();
  if (lower === "bust") return "bust";
  if (lower === "circle") return "circle";
  return "auto";
}

/**
 * 実際の描画形式（住人表示 `bust` / 円形アイコン `circle`）を決定する。
 * - 立ち絵なし参加者は常に `circle`（デモ参加者等が崩れない）
 * - 切り抜き不適合（過剰透過・複雑写真背景など）の場合は安全フォールバックで `circle`
 * - 立ち絵あり＆切り抜き適合時は `auto` / `bust` → `bust`、`circle` → `circle`
 */
export function resolveEffectiveCastDisplayMode(
  requestedMode: CastDisplayMode | undefined,
  hasAvatarSprites: boolean,
  cutoutUnsuitable = false,
): "bust" | "circle" {
  if (!hasAvatarSprites) return "circle";
  const normalized = normalizeCastDisplayMode(requestedMode);
  if (normalized === "circle") return "circle";
  if (cutoutUnsuitable) return "circle";
  return "bust";
}

export function clampCastPlacement(p: CastPlacement): CastPlacement {
  return {
    participant_id: p.participant_id,
    display_name_hint: p.display_name_hint ?? null,
    x_pct: round3(clamp(p.x_pct, 0.08, 0.92)),
    y_pct: round3(clamp(p.y_pct, 0.24, 0.96)),
    scale: round3(clamp(p.scale, 0.65, 1.8)),
    z_index: Math.round(clamp(p.z_index, 1, 20)),
    display_mode: normalizeCastDisplayMode(p.display_mode),
  };
}

/**
 * 自動配置プリセット（等分・スポットライト）に基づく足元中央アンカー座標を算出する。
 * 参加者が何名に増えても最小幅と画面内余白を守って全員が画面内に収まる。
 */
export function computeAutoCastPlacements(
  participants: Array<Pick<Participant, "participant_id" | "display_name">>,
  preset: Exclude<CastLayoutPreset, "custom">,
): CastPlacement[] {
  const n = participants.length;
  if (n === 0) return [];

  const minX = n <= 2 ? 0.34 : n === 3 ? 0.22 : 0.14;
  const maxX = 1 - minX;
  const autoScale = n <= 3 ? 1.0 : n === 4 ? 0.9 : 0.8;

  return participants.map((p, idx) => {
    const t = n === 1 ? 0.5 : idx / (n - 1);
    const xPct = minX + (maxX - minX) * t;
    if (preset === "auto_spotlight") {
      // 中央のスポットライト円へやや手前＆わずかに大きく配置し、両脇を斜めに添える
      const distFromCenter = Math.abs(t - 0.5) * 2; // 0 (center) .. 1 (edge)
      const isCenter = n % 2 === 1 ? idx === Math.floor(n / 2) : idx === 0;
      const yPct = 0.92 - distFromCenter * 0.05;
      const scale = autoScale * (isCenter ? 1.12 : 0.96);
      const zIndex = isCenter ? 4 : 2;
      return clampCastPlacement({
        participant_id: p.participant_id,
        display_name_hint: p.display_name,
        x_pct: xPct,
        y_pct: yPct,
        scale,
        z_index: zIndex,
      });
    }
    return clampCastPlacement({
      participant_id: p.participant_id,
      display_name_hint: p.display_name,
      x_pct: xPct,
      y_pct: 0.92,
      scale: autoScale,
      z_index: idx + 1,
    });
  });
}

/**
 * 現在の参加者一覧と場面状態から、各参加者の実描画配置を決定する。
 * - `layout_preset !== "custom"` なら自動配置を計算。
 * - `custom` の場合: `participant_id` 完全一致 → `display_name_hint` フォールバック照合を行い、
 *   未登録の新規参加者が増えた場合は自動スロットへ補完配置して誰も画面外へ消えないようにする。
 */
export function resolveCastPlacements(
  participants: Array<Pick<Participant, "participant_id" | "display_name">>,
  scene: Pick<SceneState, "layout_preset" | "cast_placements">,
): CastPlacement[] {
  if (participants.length === 0) return [];
  const saved = scene.cast_placements ?? [];
  const usedSavedIndices = new Set<number>();

  const findSavedFor = (p: Pick<Participant, "participant_id" | "display_name">): CastPlacement | null => {
    let matchIdx = saved.findIndex(
      (s, si) => !usedSavedIndices.has(si) && s.participant_id === p.participant_id,
    );
    if (matchIdx < 0) {
      const targetName = p.display_name.trim().toLowerCase();
      matchIdx = saved.findIndex(
        (s, si) =>
          !usedSavedIndices.has(si) &&
          Boolean(s.display_name_hint) &&
          s.display_name_hint!.trim().toLowerCase() === targetName,
      );
    }
    if (matchIdx >= 0) {
      usedSavedIndices.add(matchIdx);
      return saved[matchIdx];
    }
    return null;
  };

  if (scene.layout_preset !== "custom") {
    const autoList = computeAutoCastPlacements(
      participants,
      scene.layout_preset === "auto_spotlight" ? "auto_spotlight" : "auto_even",
    );
    return autoList.map((base, idx) => {
      const matched = findSavedFor(participants[idx]);
      return clampCastPlacement({
        ...base,
        display_mode: matched ? matched.display_mode : "auto",
      });
    });
  }

  const autoFallback = computeAutoCastPlacements(participants, "auto_even");

  return participants.map((p, idx) => {
    const s = findSavedFor(p);
    if (s) {
      return clampCastPlacement({
        participant_id: p.participant_id,
        display_name_hint: p.display_name,
        x_pct: s.x_pct,
        y_pct: s.y_pct,
        scale: s.scale,
        z_index: s.z_index,
        display_mode: s.display_mode,
      });
    }
    return autoFallback[idx];
  });
}

export function snapPctToGrid(valuePct: number, stepPct = 0.05): number {
  if (stepPct <= 0) return round3(valuePct);
  return round3(Math.round(valuePct / stepPct) * stepPct);
}

export type CastAlignOperation = "horizontal" | "distribute" | "uniform_scale";

export function alignCastPlacements(
  placements: CastPlacement[],
  op: CastAlignOperation,
): CastPlacement[] {
  if (placements.length === 0) return [];
  if (op === "horizontal") {
    const avgY =
      placements.reduce((sum, p) => sum + p.y_pct, 0) / placements.length;
    return placements.map((p) => clampCastPlacement({ ...p, y_pct: avgY }));
  }
  if (op === "uniform_scale") {
    const avgScale =
      placements.reduce((sum, p) => sum + p.scale, 0) / placements.length;
    return placements.map((p) => clampCastPlacement({ ...p, scale: avgScale }));
  }
  // distribute: 現在の左右順を保ちつつ均等間隔で配置
  const sorted = [...placements].sort((a, b) => a.x_pct - b.x_pct);
  const n = sorted.length;
  const minX = n <= 2 ? 0.30 : n === 3 ? 0.20 : 0.14;
  const maxX = 1 - minX;
  const xByPid = new Map<string, number>();
  sorted.forEach((p, idx) => {
    const x = n === 1 ? 0.5 : minX + ((maxX - minX) * idx) / (n - 1);
    xByPid.set(p.participant_id, x);
  });
  return placements.map((p) =>
    clampCastPlacement({ ...p, x_pct: xByPid.get(p.participant_id) ?? p.x_pct }),
  );
}

export function clampLogPanelLayout(raw: Partial<LogPanelLayout> | undefined): LogPanelLayout {
  const modeRaw = raw?.mode ?? DEFAULT_LOG_PANEL_LAYOUT.mode;
  const mode: LogPanelMode =
    modeRaw === "dock_left" ||
    modeRaw === "dock_bottom" ||
    modeRaw === "floating" ||
    modeRaw === "dock_right"
      ? modeRaw
      : "dock_right";
  const open = raw?.open ?? DEFAULT_LOG_PANEL_LAYOUT.open;
  const rawDock = raw?.dock_size ?? DEFAULT_LOG_PANEL_LAYOUT.dock_size;
  const dock_size = Math.round(
    mode === "dock_bottom" ? clamp(rawDock, 170, 480) : clamp(rawDock, 260, 640),
  );
  const float_w_pct = round3(
    clamp(raw?.float_w_pct ?? DEFAULT_LOG_PANEL_LAYOUT.float_w_pct, 0.22, 0.7),
  );
  const float_h_pct = round3(
    clamp(raw?.float_h_pct ?? DEFAULT_LOG_PANEL_LAYOUT.float_h_pct, 0.24, 0.85),
  );
  const maxX = Math.max(0.02, 0.98 - float_w_pct);
  const maxY = Math.max(0.02, 0.98 - float_h_pct);
  const float_x_pct = round3(
    clamp(raw?.float_x_pct ?? DEFAULT_LOG_PANEL_LAYOUT.float_x_pct, 0.02, maxX),
  );
  const float_y_pct = round3(
    clamp(raw?.float_y_pct ?? DEFAULT_LOG_PANEL_LAYOUT.float_y_pct, 0.02, maxY),
  );
  return {
    mode,
    open,
    dock_size,
    float_x_pct,
    float_y_pct,
    float_w_pct,
    float_h_pct,
  };
}

/**
 * フローティングログのドラッグ座標がワークスペース端（既定 64px 以内）に入ったらドッキング候補を返す。
 */
export function detectLogDockZone(
  clientX: number,
  clientY: number,
  rect: { left: number; top: number; right: number; bottom: number },
  thresholdPx = 64,
): "dock_left" | "dock_right" | "dock_bottom" | null {
  if (clientX - rect.left <= thresholdPx) return "dock_left";
  if (rect.right - clientX <= thresholdPx) return "dock_right";
  if (rect.bottom - clientY <= thresholdPx) return "dock_bottom";
  return null;
}
