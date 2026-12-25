import type {
  AvatarSpriteDataUrl,
  SceneState,
  TimelineCue,
  TimelineSceneEvent,
} from "../types/stage";

/** ミリ秒を `MM:SS` 表記に整形する。 */
export function formatReplayTime(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const m = String(Math.floor(totalSec / 60)).padStart(2, "0");
  const s = String(totalSec % 60).padStart(2, "0");
  return `${m}:${s}`;
}

/** 発話レベル（0..=1）を 3 段階の口パク状態へ変換する。 */
export function mouthStateFromLevel(level: number): "closed" | "half" | "open" {
  if (level >= 0.5) return "open";
  if (level >= 0.15) return "half";
  return "closed";
}

/** 感情名と発話レベルに最も合うキャッシュ済み立ち絵エントリをフォールバック付きで解決する。 */
export function resolveAvatarSpriteEntry(
  sprites: AvatarSpriteDataUrl[],
  emotion: string,
  level: number,
): AvatarSpriteDataUrl | null {
  if (!sprites || sprites.length === 0) return null;
  const emo = (emotion || "neutral").trim().toLowerCase() || "neutral";
  const mouth = mouthStateFromLevel(level);

  const find = (e: string, m: string) =>
    sprites.find((s) => s.emotion === e && s.mouth === m) ?? null;

  return (
    find(emo, mouth) ??
    (mouth === "half" ? find(emo, "open") : null) ??
    find(emo, "closed") ??
    find("neutral", mouth) ??
    (mouth === "half" ? find("neutral", "open") : null) ??
    find("neutral", "closed") ??
    sprites[0] ??
    null
  );
}

/** 感情名と発話レベルに最も合うキャッシュ済み立ち絵 data URL をフォールバック付きで解決する。 */
export function resolveAvatarSpriteUrl(
  sprites: AvatarSpriteDataUrl[],
  emotion: string,
  level: number,
): string | null {
  return resolveAvatarSpriteEntry(sprites, emotion, level)?.data_url ?? null;
}

/** 指定時刻 `ms` に該当するキューインデックスを返す（ギャップ中は null）。 */
export function findActiveCueIndex(cues: TimelineCue[], ms: number): number | null {
  for (let i = 0; i < cues.length; i += 1) {
    const c = cues[i];
    if (ms >= c.start_ms && ms <= c.start_ms + c.duration_ms) {
      return i;
    }
  }
  return null;
}

/** シーク操作時に、対象時刻または直後のキューインデックスを返す。 */
export function findSeekTargetCueIndex(cues: TimelineCue[], ms: number): number {
  if (cues.length === 0) return -1;
  for (let i = 0; i < cues.length; i += 1) {
    const c = cues[i];
    if (ms <= c.start_ms + c.duration_ms) {
      return i;
    }
  }
  return cues.length - 1;
}

/** 決定論的口パク配列（0..=10）から現在時刻の正規化レベル（0..=1）をサンプリングする。 */
export function sampleLipSyncLevel(cue: TimelineCue, currentMs: number): number {
  if (!cue.lip_sync_track || cue.lip_sync_track.length === 0) {
    return 0;
  }
  const step = Math.max(20, cue.lip_sync_step_ms || 60);
  const elapsed = Math.max(0, currentMs - cue.start_ms);
  const idx = Math.min(cue.lip_sync_track.length - 1, Math.floor(elapsed / step));
  return Math.max(0, Math.min(1, (cue.lip_sync_track[idx] ?? 0) / 10));
}

/** 再生時刻 `currentMs` 時点で有効な場面状態（`at_ms <= currentMs` の最後のイベント、無ければ `initialScene`）を返す。 */
export function resolveSceneAtMs(
  initialScene: SceneState,
  sceneEvents: TimelineSceneEvent[] | undefined,
  currentMs: number,
): SceneState {
  if (!sceneEvents || sceneEvents.length === 0) {
    return initialScene;
  }
  let resolved = initialScene;
  for (const ev of sceneEvents) {
    if (ev.at_ms <= currentMs) {
      resolved = ev.state;
    } else {
      break;
    }
  }
  return resolved;
}
