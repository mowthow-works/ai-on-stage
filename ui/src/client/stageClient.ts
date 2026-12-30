import { DEFAULT_LOG_PANEL_LAYOUT } from "../scene/layout";
import type {
  BackgroundItem,
  BackgroundKind,
  DiaryQueryParams,
  DiaryRetractResponse,
  DiarySearchResponse,
  SavedSceneLayout,
  SceneChangedRecord,
  SceneState,
  StageCapabilitiesResponse,
  UiBridgeInfo,
} from "../types/stage";

const MAX_IMAGE_BLOB_LRU_ENTRIES = 12;
const MAX_VIDEO_BLOB_LRU_ENTRIES = 3;
export const MAX_VIDEO_BYTES = 25 * 1024 * 1024;
export const MAX_VIDEO_WIDTH = 1920;
export const MAX_VIDEO_HEIGHT = 1080;
export const MAX_VIDEO_DURATION_SECS = 60;

export const DEFAULT_SCENE_STATE: SceneState = {
  schema_version: 2,
  background_kind: "preset",
  background_id: "preset_cyberspace_video",
  dim_override: "auto",
  blur_override: "off",
  speech_display_mode: "subtitle",
  layout_preset: "auto_even",
  cast_placements: [],
  log_layout: { ...DEFAULT_LOG_PANEL_LAYOUT },
};

export interface ProbedVideoMeta {
  width: number;
  height: number;
  durationMs: number;
}

/**
 * 選択された動画ファイルをアップロード前に一時 `<video>` で検証する（Issue #6 / Muse 指摘対応）。
 * - WebView2 で再生できないコーデック（HEVC 等）や上限（25MB / Full HD 1920x1080 / 60秒）超過を事前拒否する。
 * - 一時 ObjectURL は検証終了時に必ず `URL.revokeObjectURL` で解放する。
 */
export async function probeVideoPlayability(file: File): Promise<ProbedVideoMeta> {
  if (file.size <= 0) {
    throw new Error("動画ファイルが空です");
  }
  if (file.size > MAX_VIDEO_BYTES) {
    throw new Error("背景動画サイズが上限（25 MB）を超過しています");
  }
  const lowerName = file.name.toLowerCase();
  const isMp4 = file.type === "video/mp4" || lowerName.endsWith(".mp4");
  const isWebm = file.type === "video/webm" || lowerName.endsWith(".webm");
  if (!isMp4 && !isWebm) {
    throw new Error("背景動画は MP4 または WebM 形式のみ対応しています");
  }

  const probeUrl = URL.createObjectURL(file);
  const video = document.createElement("video");
  video.muted = true;
  video.playsInline = true;
  video.preload = "metadata";

  try {
    const meta = await new Promise<ProbedVideoMeta>((resolve, reject) => {
      const timer = window.setTimeout(() => {
        reject(
          new Error(
            "背景動画のメタデータ読み込みがタイムアウトしました（非対応コーデックまたは破損ファイル）",
          ),
        );
      }, 8000);

      const cleanup = () => {
        window.clearTimeout(timer);
        video.onloadeddata = null;
        video.onloadedmetadata = null;
        video.onerror = null;
      };

      const verifyAndResolve = () => {
        const w = video.videoWidth || 0;
        const h = video.videoHeight || 0;
        const durSec = Number.isFinite(video.duration) ? video.duration : 0;
        if (w <= 0 || h <= 0) {
          cleanup();
          reject(
            new Error(
              "このブラウザ（WebView2）では再生できない動画コーデックです（H.264 MP4 または VP8/VP9 WebM を使用してください）",
            ),
          );
          return;
        }
        if (w > MAX_VIDEO_WIDTH || h > MAX_VIDEO_HEIGHT) {
          cleanup();
          reject(
            new Error(
              `背景動画の解像度（${w}x${h}）が上限（1920x1080 / Full HD）を超過しています`,
            ),
          );
          return;
        }
        if (durSec > MAX_VIDEO_DURATION_SECS + 0.5) {
          cleanup();
          reject(
            new Error(
              `背景動画の長さ（${Math.ceil(durSec)}秒）が上限（${MAX_VIDEO_DURATION_SECS}秒）を超過しています`,
            ),
          );
          return;
        }
        cleanup();
        resolve({
          width: w,
          height: h,
          durationMs: Math.max(0, Math.round(durSec * 1000)),
        });
      };

      video.onloadeddata = verifyAndResolve;
      video.onloadedmetadata = () => {
        if (video.videoWidth > 0 && video.videoHeight > 0) {
          verifyAndResolve();
        }
      };
      video.onerror = () => {
        cleanup();
        reject(
          new Error(
            "この環境では再生できない動画形式・コーデックです（H.264 MP4 または VP8/VP9 WebM を選択してください）",
          ),
        );
      };
      video.src = probeUrl;
      video.load();
    });
    return meta;
  } finally {
    video.pause();
    video.removeAttribute("src");
    video.load();
    URL.revokeObjectURL(probeUrl);
  }
}

/**
 * UI ↔ コア境界クライアント（Issue #4 / #6）。
 * - `@tauri-apps/*` へ直接依存しない純粋 HTTP クライアント。
 * - UI 専用トークンは JS メモリのみに保持し、`localStorage` や URL クエリへは絶対に出さない。
 * - ユーザー画像・動画は Bearer ヘッダ付き fetch → Blob URL 化し、種別別 LRU キャッシュで再利用・確実解放する。
 */
export class StageClient {
  private readonly apiBaseUrl: string;
  private readonly uiAuthToken: string;
  private readonly imageBlobCache = new Map<string, string>();
  private readonly videoBlobCache = new Map<string, string>();
  private readonly pendingBlobFetches = new Map<string, Promise<string | null>>();

  constructor(info: UiBridgeInfo) {
    this.apiBaseUrl = info.api_base_url.replace(/\/+$/, "");
    this.uiAuthToken = info.ui_auth_token;
  }

  private authHeaders(extra?: Record<string, string>): Record<string, string> {
    return {
      Authorization: `Bearer ${this.uiAuthToken}`,
      ...(extra ?? {}),
    };
  }

  async getCapabilities(): Promise<StageCapabilitiesResponse> {
    const res = await fetch(`${this.apiBaseUrl}/api/v1/capabilities`, {
      method: "GET",
      headers: this.authHeaders(),
    });
    if (!res.ok) {
      throw new Error(`capabilities 取得失敗 (HTTP ${res.status})`);
    }
    return (await res.json()) as StageCapabilitiesResponse;
  }

  async listBackgrounds(): Promise<BackgroundItem[]> {
    const res = await fetch(`${this.apiBaseUrl}/api/v1/backgrounds`, {
      method: "GET",
      headers: this.authHeaders(),
    });
    if (!res.ok) {
      throw new Error(`背景一覧取得失敗 (HTTP ${res.status})`);
    }
    const data = (await res.json()) as { items?: BackgroundItem[] };
    return Array.isArray(data.items) ? data.items : [];
  }

  async uploadBackground(file: File): Promise<BackgroundItem> {
    const dataBase64 = await readFileAsBase64(file);
    const res = await fetch(`${this.apiBaseUrl}/api/v1/backgrounds`, {
      method: "POST",
      headers: this.authHeaders({ "Content-Type": "application/json" }),
      body: JSON.stringify({
        label: file.name || "ユーザー背景",
        data_base64: dataBase64,
      }),
    });
    const data = (await res.json().catch(() => ({}))) as {
      item?: BackgroundItem;
      error?: string;
    };
    if (!res.ok || !data.item) {
      throw new Error(data.error ?? `背景アップロード失敗 (HTTP ${res.status})`);
    }
    return data.item;
  }

  async uploadVideoBackground(file: File, meta: ProbedVideoMeta): Promise<BackgroundItem> {
    const contentType =
      file.type === "video/webm" || file.name.toLowerCase().endsWith(".webm")
        ? "video/webm"
        : "video/mp4";
    const buf = await file.arrayBuffer();
    const res = await fetch(`${this.apiBaseUrl}/api/v1/backgrounds/video`, {
      method: "POST",
      headers: this.authHeaders({
        "Content-Type": contentType,
        "X-Background-Label": encodeURIComponent(file.name || "背景動画"),
        "X-Video-Width": String(meta.width),
        "X-Video-Height": String(meta.height),
        "X-Video-Duration-Ms": String(meta.durationMs),
      }),
      body: buf,
    });
    const data = (await res.json().catch(() => ({}))) as {
      item?: BackgroundItem;
      error?: string;
    };
    if (!res.ok || !data.item) {
      throw new Error(data.error ?? `背景動画アップロード失敗 (HTTP ${res.status})`);
    }
    return data.item;
  }

  async setThreadScene(
    threadId: string,
    scene: SceneState,
    actor = "human",
  ): Promise<{ record: SceneChangedRecord; written: boolean }> {
    const res = await fetch(
      `${this.apiBaseUrl}/api/v1/threads/${encodeURIComponent(threadId)}/scene`,
      {
        method: "POST",
        headers: this.authHeaders({ "Content-Type": "application/json" }),
        body: JSON.stringify({
          background_kind: scene.background_kind,
          background_id: scene.background_id,
          dim_override: scene.dim_override,
          blur_override: scene.blur_override,
          speech_display_mode: scene.speech_display_mode,
          layout_preset: scene.layout_preset,
          cast_placements: scene.cast_placements,
          log_layout: scene.log_layout,
          actor,
        }),
      },
    );
    const data = (await res.json().catch(() => ({}))) as {
      record?: SceneChangedRecord;
      written?: boolean;
      error?: string;
    };
    if (!res.ok || !data.record) {
      throw new Error(data.error ?? `場面保存失敗 (HTTP ${res.status})`);
    }
    return { record: data.record, written: Boolean(data.written) };
  }

  async listSceneLayouts(): Promise<Record<string, SavedSceneLayout>> {
    const res = await fetch(`${this.apiBaseUrl}/api/v1/scene-layouts`, {
      method: "GET",
      headers: this.authHeaders(),
    });
    if (!res.ok) {
      throw new Error(`場面別レイアウト取得失敗 (HTTP ${res.status})`);
    }
    const data = (await res.json()) as { layouts?: Record<string, SavedSceneLayout> };
    return data.layouts ?? {};
  }

  async saveSceneLayout(sceneKey: string, scene: SceneState): Promise<SavedSceneLayout> {
    const res = await fetch(
      `${this.apiBaseUrl}/api/v1/scene-layouts/${encodeURIComponent(sceneKey)}`,
      {
        method: "PUT",
        headers: this.authHeaders({ "Content-Type": "application/json" }),
        body: JSON.stringify({
          dim_override: scene.dim_override,
          blur_override: scene.blur_override,
          speech_display_mode: scene.speech_display_mode,
          layout_preset: scene.layout_preset,
          cast_placements: scene.cast_placements,
          log_layout: scene.log_layout,
        }),
      },
    );
    const data = (await res.json().catch(() => ({}))) as {
      layout?: SavedSceneLayout;
      error?: string;
    };
    if (!res.ok || !data.layout) {
      throw new Error(data.error ?? `場面別レイアウト保存失敗 (HTTP ${res.status})`);
    }
    return data.layout;
  }

  async deleteSceneLayout(sceneKey: string): Promise<boolean> {
    const res = await fetch(
      `${this.apiBaseUrl}/api/v1/scene-layouts/${encodeURIComponent(sceneKey)}`,
      {
        method: "DELETE",
        headers: this.authHeaders(),
      },
    );
    const data = (await res.json().catch(() => ({}))) as {
      removed?: boolean;
      error?: string;
    };
    if (!res.ok) {
      throw new Error(data.error ?? `場面別レイアウト削除失敗 (HTTP ${res.status})`);
    }
    return Boolean(data.removed);
  }

  /**
   * ユーザー背景（画像 `usr_*` または動画 `vid_*`）を Authorization: Bearer 付きで取得し、LRU キャッシュ済み Blob URL を返す。
   */
  async resolveUserMediaUrl(
    backgroundId: string,
    kind: BackgroundKind = "user",
  ): Promise<string | null> {
    const isVideo = kind === "user_video" || backgroundId.startsWith("vid_");
    const cache = isVideo ? this.videoBlobCache : this.imageBlobCache;
    const maxEntries = isVideo ? MAX_VIDEO_BLOB_LRU_ENTRIES : MAX_IMAGE_BLOB_LRU_ENTRIES;

    const cached = cache.get(backgroundId);
    if (cached) {
      cache.delete(backgroundId);
      cache.set(backgroundId, cached);
      return cached;
    }

    const inflight = this.pendingBlobFetches.get(backgroundId);
    if (inflight) {
      return inflight;
    }

    const task = (async (): Promise<string | null> => {
      try {
        const res = await fetch(
          `${this.apiBaseUrl}/api/v1/backgrounds/${encodeURIComponent(backgroundId)}`,
          {
            method: "GET",
            headers: this.authHeaders(),
          },
        );
        if (!res.ok) {
          return null;
        }
        const blob = await res.blob();
        const objectUrl = URL.createObjectURL(blob);
        this.putBlobLru(cache, maxEntries, backgroundId, objectUrl);
        return objectUrl;
      } catch {
        return null;
      } finally {
        this.pendingBlobFetches.delete(backgroundId);
      }
    })();

    this.pendingBlobFetches.set(backgroundId, task);
    return task;
  }

  /** 後方互換エイリアス */
  async resolveUserBackgroundUrl(backgroundId: string): Promise<string | null> {
    return this.resolveUserMediaUrl(backgroundId, "user");
  }

  /** ユーザー登録背景（画像・動画）を削除し、ローカル Blob キャッシュも解放する。 */
  async deleteUserBackground(backgroundId: string): Promise<void> {
    const res = await fetch(
      `${this.apiBaseUrl}/api/v1/backgrounds/${encodeURIComponent(backgroundId)}`,
      {
        method: "DELETE",
        headers: this.authHeaders(),
      },
    );
    if (!res.ok) {
      let detail = `HTTP ${res.status}`;
      try {
        const j = (await res.json()) as { error?: string };
        if (j.error) detail = j.error;
      } catch {
        // ignore
      }
      throw new Error(detail);
    }
    for (const cache of [this.imageBlobCache, this.videoBlobCache]) {
      const existing = cache.get(backgroundId);
      if (existing) {
        URL.revokeObjectURL(existing);
        cache.delete(backgroundId);
      }
    }
  }

  /** 振り返り再生開始前にスレッド内のユーザー背景（画像／動画）を先読みしてシーク時のチラつきを防ぐ。 */
  async preloadUserBackgrounds(
    entries: Array<{ kind: BackgroundKind; id: string }>,
  ): Promise<void> {
    const seen = new Set<string>();
    const imgTargets: string[] = [];
    const vidTargets: string[] = [];
    for (const e of entries) {
      if (seen.has(e.id)) continue;
      seen.add(e.id);
      if (e.kind === "user_video" || e.id.startsWith("vid_")) {
        if (vidTargets.length < MAX_VIDEO_BLOB_LRU_ENTRIES) vidTargets.push(e.id);
      } else if (e.kind === "user" || e.id.startsWith("usr_")) {
        if (imgTargets.length < MAX_IMAGE_BLOB_LRU_ENTRIES) imgTargets.push(e.id);
      }
    }
    await Promise.all([
      ...imgTargets.map((id) => this.resolveUserMediaUrl(id, "user")),
      ...vidTargets.map((id) => this.resolveUserMediaUrl(id, "user_video")),
    ]);
  }

  private putBlobLru(
    cache: Map<string, string>,
    maxEntries: number,
    bgId: string,
    objectUrl: string,
  ): void {
    const prev = cache.get(bgId);
    if (prev && prev !== objectUrl) {
      URL.revokeObjectURL(prev);
      cache.delete(bgId);
    }
    cache.set(bgId, objectUrl);
    while (cache.size > maxEntries) {
      const oldestKey = cache.keys().next().value;
      if (!oldestKey) break;
      const oldestUrl = cache.get(oldestKey);
      if (oldestUrl) {
        URL.revokeObjectURL(oldestUrl);
      }
      cache.delete(oldestKey);
    }
  }

  async queryDiaryPosts(params: DiaryQueryParams): Promise<DiarySearchResponse> {
    const qs = new URLSearchParams();
    if (params.participant_id && params.participant_id !== "all") {
      qs.set("participant_id", params.participant_id);
    }
    if (params.speaker_name && params.speaker_name !== "all") {
      qs.set("speaker_name", params.speaker_name);
    }
    if (params.q && params.q.trim()) {
      qs.set("q", params.q.trim());
    }
    if (params.emotion && params.emotion !== "all") {
      qs.set("emotion", params.emotion);
    }
    if (params.date_from) {
      qs.set("date_from", params.date_from);
    }
    if (params.date_to) {
      qs.set("date_to", params.date_to);
    }
    if (params.include_retracted) {
      qs.set("include_retracted", "true");
    }
    if (typeof params.limit === "number" && params.limit > 0) {
      qs.set("limit", String(params.limit));
    }
    if (typeof params.offset === "number" && params.offset > 0) {
      qs.set("offset", String(params.offset));
    }
    const querySuffix = qs.toString() ? `?${qs.toString()}` : "";
    const res = await fetch(`${this.apiBaseUrl}/api/v1/diary/posts${querySuffix}`, {
      method: "GET",
      headers: this.authHeaders(),
    });
    const json = (await res.json().catch(() => ({}))) as DiarySearchResponse & {
      error?: string;
    };
    if (!res.ok) {
      throw new Error(json.error || `観察日記の取得に失敗しました (HTTP ${res.status})`);
    }
    return json;
  }

  async retractDiaryPost(
    threadId: string,
    postId: string,
    actorParticipantId: string,
    reason?: string,
  ): Promise<DiaryRetractResponse> {
    const res = await fetch(
      `${this.apiBaseUrl}/api/v1/threads/${encodeURIComponent(threadId)}/posts/${encodeURIComponent(postId)}/retract`,
      {
        method: "POST",
        headers: this.authHeaders({ "Content-Type": "application/json" }),
        body: JSON.stringify({
          actor_participant_id: actorParticipantId,
          reason: reason?.trim() ? reason.trim() : null,
        }),
      },
    );
    const json = (await res.json().catch(() => ({}))) as DiaryRetractResponse & {
      error?: string;
    };
    if (!res.ok) {
      throw new Error(json.error || `投稿の撤回に失敗しました (HTTP ${res.status})`);
    }
    return json;
  }

  dispose(): void {
    for (const url of this.imageBlobCache.values()) {
      URL.revokeObjectURL(url);
    }
    for (const url of this.videoBlobCache.values()) {
      URL.revokeObjectURL(url);
    }
    this.imageBlobCache.clear();
    this.videoBlobCache.clear();
  }
}

function readFileAsBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = typeof reader.result === "string" ? reader.result : "";
      if (!result) {
        reject(new Error("画像ファイルの読み込みに失敗しました"));
        return;
      }
      resolve(result);
    };
    reader.onerror = () => reject(new Error("画像ファイルの読み込みエラー"));
    reader.readAsDataURL(file);
  });
}
