export type ChibiVoiceId = "mio" | "yamato";

export const CHIBI_VOICE_OPTIONS: ReadonlyArray<{ id: ChibiVoiceId; label: string }> = [
  { id: "mio", label: "みお (女性)" },
  { id: "yamato", label: "やまと (男性)" },
];

export interface ParticipantPrefScope {
  venueId: string;
  eventId: string;
  viewerId: string;
}

export interface ParticipantAudioPref {
  muted: boolean;
  chibiVoiceId: ChibiVoiceId;
}

export const MAX_CUSTOM_AVATAR_BYTES = 4 * 1024 * 1024;
export const MAX_CUSTOM_AVATAR_DIM = 8192;
export const MAX_CUSTOM_AVATAR_PIXELS = 16_000_000;

const STORAGE_PREFIX = "aionstage_web_pprefs_v1";
const AVATAR_DB_NAME = "aionstage_web_avatars_v1";
const AVATAR_STORE_NAME = "avatars";

function scopeKey(scope: ParticipantPrefScope): string {
  return `${STORAGE_PREFIX}:${scope.venueId || "_"}:${scope.eventId}:${scope.viewerId}`;
}

function avatarDbKey(scope: ParticipantPrefScope, targetId: string): string {
  return `${scope.venueId || "_"}:${scope.eventId}:${scope.viewerId}:${targetId}`;
}

function isChibiVoiceId(v: unknown): v is ChibiVoiceId {
  return v === "mio" || v === "yamato";
}

export function defaultAudioPref(): ParticipantAudioPref {
  return { muted: false, chibiVoiceId: "mio" };
}

export function loadAllParticipantAudioPrefs(
  scope: ParticipantPrefScope,
): Record<string, ParticipantAudioPref> {
  try {
    const raw = window.localStorage.getItem(scopeKey(scope));
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const out: Record<string, ParticipantAudioPref> = {};
    for (const [pid, val] of Object.entries(parsed as Record<string, unknown>)) {
      if (!val || typeof val !== "object" || Array.isArray(val)) continue;
      const obj = val as Record<string, unknown>;
      out[pid] = {
        muted: obj.muted === true,
        chibiVoiceId: isChibiVoiceId(obj.chibiVoiceId) ? obj.chibiVoiceId : "mio",
      };
    }
    return out;
  } catch {
    return {};
  }
}

export function getParticipantAudioPref(
  scope: ParticipantPrefScope | null,
  targetId: string,
): ParticipantAudioPref {
  if (!scope) return defaultAudioPref();
  const all = loadAllParticipantAudioPrefs(scope);
  return all[targetId] ?? defaultAudioPref();
}

export function saveParticipantAudioPref(
  scope: ParticipantPrefScope,
  targetId: string,
  patch: Partial<ParticipantAudioPref>,
): { ok: boolean; pref: ParticipantAudioPref; error?: string } {
  const all = loadAllParticipantAudioPrefs(scope);
  const prev = all[targetId] ?? defaultAudioPref();
  const next: ParticipantAudioPref = {
    muted: typeof patch.muted === "boolean" ? patch.muted : prev.muted,
    chibiVoiceId: isChibiVoiceId(patch.chibiVoiceId) ? patch.chibiVoiceId : prev.chibiVoiceId,
  };
  if (!next.muted && next.chibiVoiceId === "mio") {
    delete all[targetId];
  } else {
    all[targetId] = next;
  }
  try {
    if (Object.keys(all).length === 0) {
      window.localStorage.removeItem(scopeKey(scope));
    } else {
      window.localStorage.setItem(scopeKey(scope), JSON.stringify(all));
    }
    return { ok: true, pref: next };
  } catch {
    return {
      ok: false,
      pref: prev,
      error: "ブラウザの保存領域が不足しているため、音声設定を保存できませんでした。",
    };
  }
}

/**
 * Inspect actual magic bytes (do not trust file.type alone).
 */
export function detectAvatarImageMime(bytes: Uint8Array): "image/png" | "image/jpeg" | "image/webp" | null {
  if (bytes.length >= 8) {
    // PNG: 89 50 4E 47 0D 0A 1A 0A
    if (
      bytes[0] === 0x89 &&
      bytes[1] === 0x50 &&
      bytes[2] === 0x4e &&
      bytes[3] === 0x47 &&
      bytes[4] === 0x0d &&
      bytes[5] === 0x0a &&
      bytes[6] === 0x1a &&
      bytes[7] === 0x0a
    ) {
      return "image/png";
    }
  }
  if (bytes.length >= 3) {
    // JPEG: FF D8 FF
    if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
      return "image/jpeg";
    }
  }
  if (bytes.length >= 12) {
    // WebP: RIFF....WEBP
    if (
      bytes[0] === 0x52 &&
      bytes[1] === 0x49 &&
      bytes[2] === 0x46 &&
      bytes[3] === 0x46 &&
      bytes[8] === 0x57 &&
      bytes[9] === 0x45 &&
      bytes[10] === 0x42 &&
      bytes[11] === 0x50
    ) {
      return "image/webp";
    }
  }
  return null;
}

/**
 * Parse image dimensions directly from binary headers BEFORE invoking browser decoding,
 * preventing compressed decompression bombs from allocating huge bitmaps on mobile devices.
 */
export function parseAvatarImageDimensions(
  bytes: Uint8Array,
  mime: "image/png" | "image/jpeg" | "image/webp",
): { width: number; height: number } | null {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (mime === "image/png") {
    // IHDR chunk starts at offset 8 (length 4 + "IHDR" 4 + width 4 + height 4)
    if (bytes.length < 24) return null;
    if (
      bytes[12] !== 0x49 ||
      bytes[13] !== 0x48 ||
      bytes[14] !== 0x44 ||
      bytes[15] !== 0x52
    ) {
      return null;
    }
    return {
      width: view.getUint32(16, false),
      height: view.getUint32(20, false),
    };
  }
  if (mime === "image/jpeg") {
    let offset = 2;
    while (offset + 4 <= bytes.length) {
      if (bytes[offset] !== 0xff) break;
      while (offset < bytes.length && bytes[offset] === 0xff) offset++;
      if (offset >= bytes.length) break;
      const marker = bytes[offset++];
      if (marker === 0xd8 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) continue;
      if (marker === 0xd9 || marker === 0xda) break;
      if (offset + 2 > bytes.length) break;
      const segLen = view.getUint16(offset, false);
      if (segLen < 2 || offset + segLen > bytes.length) break;
      const isSof =
        marker >= 0xc0 &&
        marker <= 0xcf &&
        marker !== 0xc4 &&
        marker !== 0xc8 &&
        marker !== 0xcc;
      if (isSof) {
        if (offset + 7 > bytes.length) return null;
        return {
          height: view.getUint16(offset + 3, false),
          width: view.getUint16(offset + 5, false),
        };
      }
      offset += segLen;
    }
    return null;
  }
  if (mime === "image/webp") {
    if (bytes.length < 30) return null;
    const tag = String.fromCharCode(bytes[12], bytes[13], bytes[14], bytes[15]);
    if (tag === "VP8X") {
      const width = 1 + (bytes[24] | (bytes[25] << 8) | (bytes[26] << 16));
      const height = 1 + (bytes[27] | (bytes[28] << 8) | (bytes[29] << 16));
      return { width, height };
    }
    if (tag === "VP8L" && bytes[20] === 0x2f) {
      const bits = view.getUint32(21, true);
      const width = 1 + (bits & 0x3fff);
      const height = 1 + ((bits >> 14) & 0x3fff);
      return { width, height };
    }
    if (tag === "VP8 " && bytes[23] === 0x9d && bytes[24] === 0x01 && bytes[25] === 0x2a) {
      const width = view.getUint16(26, true) & 0x3fff;
      const height = view.getUint16(28, true) & 0x3fff;
      return { width, height };
    }
    return null;
  }
  return null;
}

function assertAvatarDimensionsInRange(width: number, height: number): void {
  if (
    !Number.isFinite(width) ||
    !Number.isFinite(height) ||
    width <= 0 ||
    height <= 0 ||
    width > MAX_CUSTOM_AVATAR_DIM ||
    height > MAX_CUSTOM_AVATAR_DIM ||
    width * height > MAX_CUSTOM_AVATAR_PIXELS
  ) {
    throw new Error("画像サイズが大きすぎます（最大 8192px・1600万画素以下にしてください）。");
  }
}

export async function validateAvatarFile(file: Blob): Promise<{ blob: Blob; mime: string }> {
  if (file.size <= 0) {
    throw new Error("空のファイルは設定できません。");
  }
  if (file.size > MAX_CUSTOM_AVATAR_BYTES) {
    throw new Error("画像サイズが上限（4MB）を超えています。");
  }
  const buf = await file.arrayBuffer();
  const bytes = new Uint8Array(buf);
  const mime = detectAvatarImageMime(bytes);
  if (!mime) {
    throw new Error("対応していない画像形式です（PNG / WebP / JPEG のみ対応）。");
  }
  const headerDims = parseAvatarImageDimensions(bytes, mime);
  if (!headerDims) {
    throw new Error("画像のヘッダ情報を読み取れませんでした（破損している可能性があります）。");
  }
  assertAvatarDimensionsInRange(headerDims.width, headerDims.height);
  const normalizedBlob = new Blob([buf], { type: mime });
  const { width, height } = await decodeImageDimensions(normalizedBlob);
  assertAvatarDimensionsInRange(width, height);
  return { blob: normalizedBlob, mime };
}

async function decodeImageDimensions(blob: Blob): Promise<{ width: number; height: number }> {
  if (typeof createImageBitmap === "function") {
    const bmp = await createImageBitmap(blob).catch(() => {
      throw new Error("画像を読み込めませんでした（破損している可能性があります）。");
    });
    const dims = { width: bmp.width, height: bmp.height };
    bmp.close();
    return dims;
  }
  const url = URL.createObjectURL(blob);
  try {
    return await new Promise<{ width: number; height: number }>((resolve, reject) => {
      const img = new Image();
      img.onload = () => resolve({ width: img.naturalWidth, height: img.naturalHeight });
      img.onerror = () =>
        reject(new Error("画像を読み込めませんでした（破損している可能性があります）。"));
      img.src = url;
    });
  } finally {
    URL.revokeObjectURL(url);
  }
}

interface StoredAvatarRecord {
  key: string;
  scopePrefix: string;
  targetId: string;
  mime: string;
  blob: Blob;
  updatedAt: number;
}

function openAvatarDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    if (typeof indexedDB === "undefined") {
      reject(new Error("このブラウザでは端末ローカル保存（IndexedDB）を利用できません。"));
      return;
    }
    const req = indexedDB.open(AVATAR_DB_NAME, 1);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(AVATAR_STORE_NAME)) {
        const store = db.createObjectStore(AVATAR_STORE_NAME, { keyPath: "key" });
        store.createIndex("scopePrefix", "scopePrefix", { unique: false });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () =>
      reject(new Error("端末ローカル保存の初期化に失敗しました。"));
  });
}

function scopePrefix(scope: ParticipantPrefScope): string {
  return `${scope.venueId || "_"}:${scope.eventId}:${scope.viewerId}:`;
}

// Centralized Object URL ownership with generation guards so stale async reads/writes never overwrite newer state.
const activeAvatarUrls = new Map<string, string>();
const targetOpGen = new Map<string, number>();
const scopeClearGen = new Map<string, number>();
const scopeWriteChain = new Map<string, Promise<void>>();
let activeScopeKey = "";
let scopeGen = 0;

function getClearGen(prefix: string): number {
  return scopeClearGen.get(prefix) ?? 0;
}

function enqueueScopeWrite<T>(prefix: string, task: () => Promise<T>): Promise<T> {
  const prev = scopeWriteChain.get(prefix) ?? Promise.resolve();
  const next = prev.catch(() => {}).then(task);
  scopeWriteChain.set(
    prefix,
    next.then(
      () => {},
      () => {},
    ),
  );
  return next;
}

function bumpTargetGen(targetId: string): number {
  const next = (targetOpGen.get(targetId) ?? 0) + 1;
  targetOpGen.set(targetId, next);
  return next;
}

export function getCustomAvatarUrl(targetId: string): string | undefined {
  return activeAvatarUrls.get(targetId);
}

export function hasCustomAvatar(targetId: string): boolean {
  return activeAvatarUrls.has(targetId);
}

export function revokeAllCustomAvatarUrls(): void {
  scopeGen++;
  activeScopeKey = "";
  for (const url of activeAvatarUrls.values()) {
    URL.revokeObjectURL(url);
  }
  activeAvatarUrls.clear();
  targetOpGen.clear();
}

export async function syncCustomAvatarsForScope(scope: ParticipantPrefScope): Promise<boolean> {
  const prefix = scopePrefix(scope);
  if (prefix === activeScopeKey) return false;
  const myScopeGen = ++scopeGen;
  activeScopeKey = prefix;

  // Clear previous scope's URLs before loading the new scope.
  for (const url of activeAvatarUrls.values()) {
    URL.revokeObjectURL(url);
  }
  activeAvatarUrls.clear();
  targetOpGen.clear();

  let records: StoredAvatarRecord[];
  try {
    const db = await openAvatarDb();
    records = await new Promise<StoredAvatarRecord[]>((resolve, reject) => {
      const tx = db.transaction(AVATAR_STORE_NAME, "readonly");
      const idx = tx.objectStore(AVATAR_STORE_NAME).index("scopePrefix");
      const req = idx.getAll(IDBKeyRange.only(prefix));
      req.onsuccess = () => resolve((req.result as StoredAvatarRecord[]) ?? []);
      req.onerror = () => reject(req.error);
      tx.oncomplete = () => db.close();
      tx.onerror = () => db.close();
    });
  } catch {
    return false;
  }

  if (myScopeGen !== scopeGen || activeScopeKey !== prefix) {
    return false;
  }

  let changed = false;
  for (const rec of records) {
    if (!rec.blob || activeAvatarUrls.has(rec.targetId)) continue;
    const url = URL.createObjectURL(rec.blob);
    activeAvatarUrls.set(rec.targetId, url);
    changed = true;
  }
  return changed;
}

export async function saveCustomAvatar(
  scope: ParticipantPrefScope,
  targetId: string,
  file: Blob,
): Promise<{ ok: true; url: string } | { ok: false; error: string }> {
  const prefix = scopePrefix(scope);
  if (activeScopeKey !== prefix) {
    activeScopeKey = prefix;
  }
  const myScopeGen = scopeGen;
  const myClearGen = getClearGen(prefix);
  const myTargetGen = bumpTargetGen(targetId);

  let validated: { blob: Blob; mime: string };
  try {
    validated = await validateAvatarFile(file);
  } catch (err) {
    return {
      ok: false,
      error: err instanceof Error ? err.message : "画像の検証に失敗しました。",
    };
  }

  return enqueueScopeWrite(prefix, async () => {
    if (
      myScopeGen !== scopeGen ||
      getClearGen(prefix) !== myClearGen ||
      targetOpGen.get(targetId) !== myTargetGen
    ) {
      return { ok: false as const, error: "別の操作が先に反映されたためキャンセルしました。" };
    }

    try {
      const db = await openAvatarDb();
      const record: StoredAvatarRecord = {
        key: avatarDbKey(scope, targetId),
        scopePrefix: prefix,
        targetId,
        mime: validated.mime,
        blob: validated.blob,
        updatedAt: Date.now(),
      };
      await new Promise<void>((resolve, reject) => {
        if (
          myScopeGen !== scopeGen ||
          getClearGen(prefix) !== myClearGen ||
          targetOpGen.get(targetId) !== myTargetGen
        ) {
          db.close();
          reject(new Error("SUPERSEDED"));
          return;
        }
        const tx = db.transaction(AVATAR_STORE_NAME, "readwrite");
        tx.objectStore(AVATAR_STORE_NAME).put(record);
        tx.oncomplete = () => {
          db.close();
          resolve();
        };
        tx.onerror = () => {
          const err = tx.error;
          db.close();
          reject(err ?? new Error("IndexedDB write error"));
        };
        tx.onabort = () => {
          const err = tx.error;
          db.close();
          reject(err ?? new Error("IndexedDB write aborted"));
        };
      });
    } catch (err) {
      if (err instanceof Error && err.message === "SUPERSEDED") {
        return { ok: false as const, error: "別の操作が先に反映されたためキャンセルしました。" };
      }
      return {
        ok: false as const,
        error: "端末の保存容量不足またはエラーにより保存できませんでした（元の表示を維持します）。",
      };
    }

    if (
      myScopeGen !== scopeGen ||
      getClearGen(prefix) !== myClearGen ||
      targetOpGen.get(targetId) !== myTargetGen
    ) {
      return { ok: false as const, error: "別の操作が先に反映されたためキャンセルしました。" };
    }

    const nextUrl = URL.createObjectURL(validated.blob);
    const prevUrl = activeAvatarUrls.get(targetId);
    activeAvatarUrls.set(targetId, nextUrl);
    if (prevUrl) URL.revokeObjectURL(prevUrl);
    return { ok: true as const, url: nextUrl };
  });
}

export async function clearCustomAvatar(
  scope: ParticipantPrefScope,
  targetId: string,
): Promise<{ ok: true } | { ok: false; error: string }> {
  const prefix = scopePrefix(scope);
  const myScopeGen = scopeGen;
  const myTargetGen = bumpTargetGen(targetId);

  return enqueueScopeWrite(prefix, async () => {
    try {
      const db = await openAvatarDb();
      await new Promise<void>((resolve, reject) => {
        const tx = db.transaction(AVATAR_STORE_NAME, "readwrite");
        tx.objectStore(AVATAR_STORE_NAME).delete(avatarDbKey(scope, targetId));
        tx.oncomplete = () => {
          db.close();
          resolve();
        };
        tx.onerror = () => {
          const err = tx.error;
          db.close();
          reject(err ?? new Error("IndexedDB delete error"));
        };
        tx.onabort = () => {
          const err = tx.error;
          db.close();
          reject(err ?? new Error("IndexedDB delete aborted"));
        };
      });
    } catch {
      return {
        ok: false as const,
        error: "カスタム画像の解除に失敗しました（再試行してください）。",
      };
    }

    if (myScopeGen !== scopeGen || targetOpGen.get(targetId) !== myTargetGen) {
      return { ok: true as const };
    }

    const prevUrl = activeAvatarUrls.get(targetId);
    activeAvatarUrls.delete(targetId);
    if (prevUrl) URL.revokeObjectURL(prevUrl);
    return { ok: true as const };
  });
}

export interface ClearAllPrefsResult {
  ok: boolean;
  audioCleared: boolean;
  avatarsCleared: boolean;
  error?: string;
}

export async function clearAllParticipantPrefsForScope(
  scope: ParticipantPrefScope,
): Promise<ClearAllPrefsResult> {
  const prefix = scopePrefix(scope);
  // Immediately invalidate any in-flight avatar saves for this scope BEFORE enqueueing IDB deletion.
  scopeClearGen.set(prefix, getClearGen(prefix) + 1);
  targetOpGen.clear();

  let audioCleared = true;
  try {
    window.localStorage.removeItem(scopeKey(scope));
  } catch {
    audioCleared = false;
  }

  let avatarsCleared = true;
  await enqueueScopeWrite(prefix, async () => {
    try {
      const db = await openAvatarDb();
      await new Promise<void>((resolve, reject) => {
        const tx = db.transaction(AVATAR_STORE_NAME, "readwrite");
        const store = tx.objectStore(AVATAR_STORE_NAME);
        const req = store.index("scopePrefix").getAllKeys(IDBKeyRange.only(prefix));
        req.onsuccess = () => {
          for (const key of req.result) store.delete(key);
        };
        req.onerror = () => reject(req.error);
        tx.oncomplete = () => {
          db.close();
          resolve();
        };
        tx.onerror = () => {
          const err = tx.error;
          db.close();
          reject(err ?? new Error("IndexedDB clear error"));
        };
        tx.onabort = () => {
          const err = tx.error;
          db.close();
          reject(err ?? new Error("IndexedDB clear aborted"));
        };
      });
      if (activeScopeKey === prefix) {
        for (const url of activeAvatarUrls.values()) URL.revokeObjectURL(url);
        activeAvatarUrls.clear();
      }
    } catch {
      avatarsCleared = false;
    }
  });

  if (audioCleared && avatarsCleared) {
    return { ok: true, audioCleared: true, avatarsCleared: true };
  }
  const error =
    !audioCleared && !avatarsCleared
      ? "端末の個人音声・画像設定の消去に失敗しました。"
      : !audioCleared
        ? "カスタム画像は消去しましたが、音声設定の消去に失敗しました。"
        : "音声設定は消去しましたが、カスタム画像の消去に失敗しました。";
  return { ok: false, audioCleared, avatarsCleared, error };
}
