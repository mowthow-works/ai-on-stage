import type { BackgroundItem, SceneState } from "../src/types/stage";
import { clampCastPlacement, clampLogPanelLayout } from "../src/scene/layout";

export interface SceneScope {
  venueId: string;
  eventId: string;
  participantId: string;
}

export interface StoredPersonalScene {
  scene: SceneState;
  base_revision: number;
  dismissed_revision?: number;
  updated_at: number;
}

export const ALLOWED_PRESET_BACKGROUND_IDS = new Set([
  "preset_cyberspace_video",
  "preset_pop_room_video",
  "preset_stage_dark",
  "preset_warm_lounge",
  "preset_daylight_sky",
  "preset_board_minimal",
]);

export const WEB_DEFAULT_SCENE: SceneState = {
  schema_version: 2,
  background_kind: "preset",
  background_id: "preset_stage_dark",
  dim_override: "auto",
  blur_override: "off",
  speech_display_mode: "bubble",
  layout_preset: "auto_even",
  cast_placements: [],
  log_layout: clampLogPanelLayout(undefined),
};

export const WEB_DEFAULT_LOBBY_SCENE: SceneState = {
  ...WEB_DEFAULT_SCENE,
  background_kind: "preset",
  background_id: "preset_pop_room_video",
  log_layout: clampLogPanelLayout({ open: false }),
};

const STORAGE_PREFIX = "ai_on_stage_web_scene_v2:";
const IDB_NAME = "ai_on_stage_web_media_v2";
const IDB_STORE = "backgrounds";
const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
const MAX_VIDEO_BYTES = 25 * 1024 * 1024;
// Allow landscape FHD (1920x1080) and portrait FHD (1080x1920).
const MAX_VIDEO_LONG_EDGE = 1920;
const MAX_VIDEO_SHORT_EDGE = 1080;
const MAX_VIDEO_DURATION_MS = 60_000;
const MAX_SCOPE_MEDIA_BYTES = 60 * 1024 * 1024;
const MAX_SCOPE_MEDIA_COUNT = 20;

const ALLOWED_IMAGE_MIMES = new Set(["image/png", "image/jpeg", "image/webp"]);
const ALLOWED_VIDEO_MIMES = new Set(["video/mp4", "video/webm"]);

function storageKey(scope: SceneScope, threadId: string): string {
  const target = threadId ? `thread:${encodeURIComponent(threadId)}` : "lobby";
  return `${STORAGE_PREFIX}${encodeURIComponent(scope.venueId)}:${encodeURIComponent(scope.eventId)}:${encodeURIComponent(scope.participantId)}:${target}`;
}

function mediaScopeKey(scope: SceneScope): string {
  return `${scope.venueId}:${scope.eventId}:${scope.participantId}`;
}

export function normalizeWebScene(
  raw: Partial<SceneState> | null | undefined,
  fallback: SceneState = WEB_DEFAULT_SCENE,
): SceneState {
  const kind =
    raw?.background_kind === "user" || raw?.background_kind === "user_video"
      ? raw.background_kind
      : "preset";
  const rawBgId =
    typeof raw?.background_id === "string" && raw.background_id.trim()
      ? raw.background_id.trim()
      : fallback.background_id;
  const bgId =
    kind === "preset" && !ALLOWED_PRESET_BACKGROUND_IDS.has(rawBgId)
      ? fallback.background_id
      : rawBgId;
  return {
    schema_version: 2,
    background_kind: kind,
    background_id: bgId,
    dim_override:
      raw?.dim_override === "light" ||
      raw?.dim_override === "strong" ||
      raw?.dim_override === "off"
        ? raw.dim_override
        : "auto",
    blur_override:
      raw?.blur_override === "light" || raw?.blur_override === "strong"
        ? raw.blur_override
        : "off",
    speech_display_mode:
      raw?.speech_display_mode === "subtitle"
        ? "subtitle"
        : raw?.speech_display_mode === "bubble"
          ? "bubble"
          : fallback.speech_display_mode,
    layout_preset:
      raw?.layout_preset === "auto_spotlight" || raw?.layout_preset === "custom"
        ? raw.layout_preset
        : "auto_even",
    cast_placements: Array.isArray(raw?.cast_placements)
      ? raw.cast_placements.map((p) => clampCastPlacement(p))
      : [],
    log_layout: clampLogPanelLayout(raw?.log_layout ?? fallback.log_layout),
  };
}

export function loadPersonalScene(scope: SceneScope, threadId: string): StoredPersonalScene | null {
  try {
    const raw = window.localStorage.getItem(storageKey(scope, threadId));
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<StoredPersonalScene> & { scene?: Partial<SceneState> };
    if (!parsed || typeof parsed !== "object" || !parsed.scene) return null;
    const fallback = threadId ? WEB_DEFAULT_SCENE : WEB_DEFAULT_LOBBY_SCENE;
    return {
      scene: normalizeWebScene(parsed.scene, fallback),
      base_revision: typeof parsed.base_revision === "number" ? parsed.base_revision : 0,
      dismissed_revision:
        typeof parsed.dismissed_revision === "number" ? parsed.dismissed_revision : undefined,
      updated_at: typeof parsed.updated_at === "number" ? parsed.updated_at : 0,
    };
  } catch {
    return null;
  }
}

export function savePersonalScene(
  scope: SceneScope,
  threadId: string,
  scene: SceneState,
  baseRevision: number,
  dismissedRevision?: number,
): boolean {
  try {
    const existing = loadPersonalScene(scope, threadId);
    const fallback = threadId ? WEB_DEFAULT_SCENE : WEB_DEFAULT_LOBBY_SCENE;
    const payload: StoredPersonalScene = {
      scene: normalizeWebScene(scene, fallback),
      base_revision: baseRevision,
      dismissed_revision: dismissedRevision ?? existing?.dismissed_revision,
      updated_at: Date.now(),
    };
    window.localStorage.setItem(storageKey(scope, threadId), JSON.stringify(payload));
    return true;
  } catch {
    return false;
  }
}

export function updatePersonalBaseRevision(
  scope: SceneScope,
  threadId: string,
  baseRevision: number,
): boolean {
  const existing = loadPersonalScene(scope, threadId);
  if (!existing) return false;
  return savePersonalScene(
    scope,
    threadId,
    existing.scene,
    Math.max(existing.base_revision, baseRevision),
    existing.dismissed_revision,
  );
}

export function dismissServerSceneRevision(
  scope: SceneScope,
  threadId: string,
  revision: number,
): void {
  const existing = loadPersonalScene(scope, threadId);
  if (!existing) return;
  savePersonalScene(scope, threadId, existing.scene, existing.base_revision, revision);
}

export function clearPersonalScene(scope: SceneScope, threadId: string): void {
  try {
    window.localStorage.removeItem(storageKey(scope, threadId));
  } catch {
    // Ignore storage failures.
  }
}

export function resolveEffectiveWebScene(params: {
  personal: StoredPersonalScene | null;
  serverScene?: Partial<SceneState> | null;
  isLobby: boolean;
  isCompactViewport: boolean;
  currentLogOpen?: boolean;
}): { scene: SceneState; source: "personal" | "creator" | "default" } {
  const { personal, serverScene, isLobby, isCompactViewport, currentLogOpen } = params;
  const openState =
    typeof currentLogOpen === "boolean"
      ? currentLogOpen
      : !isLobby && !isCompactViewport;

  if (personal) {
    return {
      scene: {
        ...personal.scene,
        log_layout: clampLogPanelLayout({
          ...personal.scene.log_layout,
          open: openState,
        }),
      },
      source: "personal",
    };
  }
  if (!isLobby && serverScene && typeof serverScene === "object") {
    const normalized = normalizeWebScene(serverScene, WEB_DEFAULT_SCENE);
    return {
      scene: {
        ...normalized,
        log_layout: clampLogPanelLayout({
          ...normalized.log_layout,
          open: openState,
        }),
      },
      source: "creator",
    };
  }
  const base = isLobby ? WEB_DEFAULT_LOBBY_SCENE : WEB_DEFAULT_SCENE;
  return {
    scene: normalizeWebScene(
      {
        ...base,
        log_layout: clampLogPanelLayout({
          ...base.log_layout,
          open: openState,
        }),
      },
      base,
    ),
    source: "default",
  };
}

export function hasNewerServerScene(
  personal: StoredPersonalScene | null,
  serverRevision: number | undefined,
): boolean {
  if (!personal || typeof serverRevision !== "number") return false;
  const acknowledged = Math.max(personal.base_revision, personal.dismissed_revision ?? 0);
  return serverRevision > acknowledged;
}

const SHARED_SCENE_KEYS: Array<keyof SceneState> = [
  "background_kind",
  "background_id",
  "dim_override",
  "blur_override",
  "speech_display_mode",
  "layout_preset",
  "cast_placements",
];

/**
 * Build a sanitized server-shared scene payload by applying ONLY the edited
 * shared fields in `patch` onto the current server baseline (`baseServerScene`).
 * Personal log_layout changes never leak into the shared thread initial scene.
 */
export function buildServerSceneFromPatch(
  baseServerScene: Partial<SceneState> | null | undefined,
  patch: Partial<SceneState>,
  fallbackPresetId = WEB_DEFAULT_SCENE.background_id,
): {
  hasSharedChanges: boolean;
  payload: Omit<SceneState, "log_layout">;
  usedPresetFallback: boolean;
} {
  const hasSharedChanges = SHARED_SCENE_KEYS.some((k) => patch[k] !== undefined);
  const base = normalizeWebScene(baseServerScene ?? WEB_DEFAULT_SCENE, WEB_DEFAULT_SCENE);
  const merged = normalizeWebScene(
    {
      ...base,
      ...(patch.background_kind !== undefined ? { background_kind: patch.background_kind } : {}),
      ...(patch.background_id !== undefined ? { background_id: patch.background_id } : {}),
      ...(patch.dim_override !== undefined ? { dim_override: patch.dim_override } : {}),
      ...(patch.blur_override !== undefined ? { blur_override: patch.blur_override } : {}),
      ...(patch.speech_display_mode !== undefined ? { speech_display_mode: patch.speech_display_mode } : {}),
      ...(patch.layout_preset !== undefined ? { layout_preset: patch.layout_preset } : {}),
      ...(patch.cast_placements !== undefined ? { cast_placements: patch.cast_placements } : {}),
    },
    WEB_DEFAULT_SCENE,
  );
  const safeFallback = ALLOWED_PRESET_BACKGROUND_IDS.has(fallbackPresetId)
    ? fallbackPresetId
    : WEB_DEFAULT_SCENE.background_id;
  let usedPresetFallback = false;
  let bgId = merged.background_id;
  if (merged.background_kind !== "preset" || !ALLOWED_PRESET_BACKGROUND_IDS.has(bgId)) {
    usedPresetFallback = merged.background_kind !== "preset";
    bgId = ALLOWED_PRESET_BACKGROUND_IDS.has(base.background_id) ? base.background_id : safeFallback;
  }
  return {
    hasSharedChanges,
    usedPresetFallback,
    payload: {
      schema_version: 2,
      background_kind: "preset",
      background_id: bgId,
      dim_override: merged.dim_override,
      blur_override: merged.blur_override,
      speech_display_mode: merged.speech_display_mode,
      layout_preset: merged.layout_preset,
      cast_placements: merged.cast_placements,
    },
  };
}

// --- IndexedDB store for device-local uploaded background images & videos ---

interface StoredMediaRecord {
  key: string;
  scope: string;
  background_id: string;
  background_kind: "user" | "user_video";
  label: string;
  mime: string;
  blob: Blob;
  size: number;
  width?: number;
  height?: number;
  duration_ms?: number;
  created_at: number;
}

const objectUrls = new Map<string, string>();
let dbPromise: Promise<IDBDatabase> | null = null;

function openMediaDb(): Promise<IDBDatabase> {
  if (dbPromise) return dbPromise;
  dbPromise = new Promise((resolve, reject) => {
    if (typeof indexedDB === "undefined") {
      reject(new Error("このブラウザは端末内背景の保存（IndexedDB）に対応していないため、再読込後は復元されません"));
      return;
    }
    const req = indexedDB.open(IDB_NAME, 1);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(IDB_STORE)) {
        const store = db.createObjectStore(IDB_STORE, { keyPath: "key" });
        store.createIndex("scope", "scope", { unique: false });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () =>
      reject(new Error("端末背景ストレージの初期化に失敗しました（再読込後は復元されません）"));
  });
  return dbPromise;
}

function recordKey(scope: SceneScope, backgroundId: string): string {
  return `${mediaScopeKey(scope)}:${backgroundId}`;
}

function toBackgroundItem(rec: StoredMediaRecord): BackgroundItem {
  return {
    background_id: rec.background_id,
    background_kind: rec.background_kind,
    label: rec.label,
    mime: rec.mime,
    width: rec.width,
    height: rec.height,
    duration_ms: rec.duration_ms,
  };
}

async function listRecordsForScope(scope: SceneScope): Promise<StoredMediaRecord[]> {
  const db = await openMediaDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(IDB_STORE, "readonly");
    const index = tx.objectStore(IDB_STORE).index("scope");
    const req = index.getAll(mediaScopeKey(scope));
    req.onsuccess = () => {
      const rows = (req.result as StoredMediaRecord[] | undefined) ?? [];
      rows.sort((a, b) => a.created_at - b.created_at);
      resolve(rows);
    };
    req.onerror = () => reject(req.error ?? new Error("端末背景の読み込みに失敗しました"));
  });
}

export async function listUserBackgrounds(scope: SceneScope): Promise<BackgroundItem[]> {
  try {
    const rows = await listRecordsForScope(scope);
    return rows.map(toBackgroundItem);
  } catch {
    return [];
  }
}

async function putRecord(scope: SceneScope, rec: StoredMediaRecord): Promise<void> {
  const existing = await listRecordsForScope(scope);
  if (existing.length >= MAX_SCOPE_MEDIA_COUNT) {
    throw new Error(
      `端末背景は最大 ${MAX_SCOPE_MEDIA_COUNT} 件までです。不要な背景を削除してください（保存できなかったため再読込後は復元されません）。`,
    );
  }
  const totalBytes = existing.reduce((sum, item) => sum + (item.size || item.blob?.size || 0), 0);
  if (totalBytes + rec.size > MAX_SCOPE_MEDIA_BYTES) {
    throw new Error(
      "端末背景の合計容量上限（60MB）を超えています。不要な背景を削除してください（保存できなかったため再読込後は復元されません）。",
    );
  }
  const db = await openMediaDb();
  await new Promise<void>((resolve, reject) => {
    const tx = db.transaction(IDB_STORE, "readwrite");
    tx.objectStore(IDB_STORE).put(rec);
    tx.oncomplete = () => resolve();
    tx.onerror = () =>
      reject(new Error("端末背景の保存に失敗しました（容量不足やプライベートモードでは再読込後に復元されません）"));
  });
}

function makeLabel(filename: string, fallback: string): string {
  const base = filename.replace(/\.[^.]+$/, "").trim();
  return (base || fallback).slice(0, 28);
}

export async function saveUserImage(scope: SceneScope, file: File): Promise<BackgroundItem> {
  if (!ALLOWED_IMAGE_MIMES.has(file.type)) {
    throw new Error("背景画像は PNG / JPEG / WebP のみ対応しています");
  }
  if (file.size <= 0 || file.size > MAX_IMAGE_BYTES) {
    throw new Error("背景画像は 5MB 以下にしてください");
  }
  const id = `web_img_${crypto.randomUUID().slice(0, 12)}`;
  const rec: StoredMediaRecord = {
    key: recordKey(scope, id),
    scope: mediaScopeKey(scope),
    background_id: id,
    background_kind: "user",
    label: makeLabel(file.name, "端末画像"),
    mime: file.type,
    blob: file,
    size: file.size,
    created_at: Date.now(),
  };
  await putRecord(scope, rec);
  return toBackgroundItem(rec);
}

export function validateVideoMeta(meta: { width?: number; height?: number; duration_ms?: number }): void {
  const { width, height, duration_ms } = meta;
  if (
    typeof width !== "number" || !Number.isFinite(width) || width <= 0 ||
    typeof height !== "number" || !Number.isFinite(height) || height <= 0 ||
    typeof duration_ms !== "number" || !Number.isFinite(duration_ms) || duration_ms <= 0
  ) {
    throw new Error("背景動画の解像度または再生時間を取得できませんでした（再生可能な MP4 / WebM を選んでください）");
  }
  const longEdge = Math.max(width, height);
  const shortEdge = Math.min(width, height);
  if (longEdge > MAX_VIDEO_LONG_EDGE || shortEdge > MAX_VIDEO_SHORT_EDGE) {
    throw new Error("背景動画の解像度は FHD（横 1920x1080 または縦 1080x1920）以下にしてください");
  }
  if (duration_ms > MAX_VIDEO_DURATION_MS) {
    throw new Error("背景動画の長さは 60 秒以下にしてください");
  }
}

export async function saveUserVideo(
  scope: SceneScope,
  file: File,
  meta: { width?: number; height?: number; duration_ms?: number },
): Promise<BackgroundItem> {
  if (!ALLOWED_VIDEO_MIMES.has(file.type)) {
    throw new Error("背景動画は MP4 / WebM のみ対応しています");
  }
  if (file.size <= 0 || file.size > MAX_VIDEO_BYTES) {
    throw new Error("背景動画は 25MB 以下にしてください");
  }
  validateVideoMeta(meta);
  const id = `web_vid_${crypto.randomUUID().slice(0, 12)}`;
  const rec: StoredMediaRecord = {
    key: recordKey(scope, id),
    scope: mediaScopeKey(scope),
    background_id: id,
    background_kind: "user_video",
    label: makeLabel(file.name, "端末動画"),
    mime: file.type,
    blob: file,
    size: file.size,
    width: meta.width,
    height: meta.height,
    duration_ms: meta.duration_ms,
    created_at: Date.now(),
  };
  await putRecord(scope, rec);
  return toBackgroundItem(rec);
}

export async function deleteUserBackground(scope: SceneScope, backgroundId: string): Promise<void> {
  const key = recordKey(scope, backgroundId);
  const existingUrl = objectUrls.get(key);
  if (existingUrl) {
    URL.revokeObjectURL(existingUrl);
    objectUrls.delete(key);
  }
  const db = await openMediaDb();
  await new Promise<void>((resolve, reject) => {
    const tx = db.transaction(IDB_STORE, "readwrite");
    tx.objectStore(IDB_STORE).delete(key);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error("端末背景の削除に失敗しました"));
  });
}

export async function resolveUserMediaUrl(
  scope: SceneScope,
  backgroundId: string,
  kind: "user" | "user_video",
): Promise<string | null> {
  const key = recordKey(scope, backgroundId);
  const cached = objectUrls.get(key);
  if (cached) return cached;
  try {
    const db = await openMediaDb();
    const rec = await new Promise<StoredMediaRecord | undefined>((resolve, reject) => {
      const tx = db.transaction(IDB_STORE, "readonly");
      const req = tx.objectStore(IDB_STORE).get(key);
      req.onsuccess = () => resolve(req.result as StoredMediaRecord | undefined);
      req.onerror = () => reject(req.error);
    });
    if (!rec || rec.background_kind !== kind || !rec.blob) return null;
    const url = URL.createObjectURL(rec.blob);
    objectUrls.set(key, url);
    return url;
  } catch {
    return null;
  }
}

export function revokeAllMediaUrls(): void {
  for (const url of objectUrls.values()) {
    URL.revokeObjectURL(url);
  }
  objectUrls.clear();
}
