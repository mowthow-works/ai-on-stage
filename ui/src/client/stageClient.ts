import type {
  BackgroundItem,
  SceneChangedRecord,
  SceneState,
  StageCapabilitiesResponse,
  UiBridgeInfo,
} from "../types/stage";

const MAX_BLOB_LRU_ENTRIES = 12;

export const DEFAULT_SCENE_STATE: SceneState = {
  schema_version: 1,
  background_kind: "preset",
  background_id: "preset_stage_dark",
  dim_override: "auto",
  speech_display_mode: "subtitle",
};

/**
 * UI ↔ コア境界クライアント（Issue #4）。
 * - `@tauri-apps/*` へ直接依存しない純粋 HTTP クライアント。
 * - UI 専用トークンは JS メモリのみに保持し、`localStorage` や URL クエリへは絶対に出さない。
 * - ユーザー背景画像は Bearer ヘッダ付き fetch → Blob URL 化し、軽量 LRU キャッシュで再利用・解放する。
 */
export class StageClient {
  private readonly apiBaseUrl: string;
  private readonly uiAuthToken: string;
  private readonly blobCache = new Map<string, string>();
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
          speech_display_mode: scene.speech_display_mode,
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

  /**
   * ユーザー背景を Authorization: Bearer ヘッダ付きで取得し、LRU キャッシュ済みの Blob URL を返す。
   * キャッシュ不在（404 等）時は null を返す。
   */
  async resolveUserBackgroundUrl(backgroundId: string): Promise<string | null> {
    const cached = this.blobCache.get(backgroundId);
    if (cached) {
      // LRU 更新（末尾へ移動）
      this.blobCache.delete(backgroundId);
      this.blobCache.set(backgroundId, cached);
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
        this.putBlobLru(backgroundId, objectUrl);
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

  /** 振り返り再生開始前にスレッド内のユーザー背景 ID を先読みしてシーク時のチラつきを防ぐ。 */
  async preloadUserBackgrounds(backgroundIds: string[]): Promise<void> {
    const unique = Array.from(
      new Set(backgroundIds.filter((id) => id.startsWith("usr_"))),
    ).slice(0, MAX_BLOB_LRU_ENTRIES);
    await Promise.all(unique.map((id) => this.resolveUserBackgroundUrl(id)));
  }

  private putBlobLru(bgId: string, objectUrl: string): void {
    const prev = this.blobCache.get(bgId);
    if (prev && prev !== objectUrl) {
      URL.revokeObjectURL(prev);
      this.blobCache.delete(bgId);
    }
    this.blobCache.set(bgId, objectUrl);
    while (this.blobCache.size > MAX_BLOB_LRU_ENTRIES) {
      const oldestKey = this.blobCache.keys().next().value;
      if (!oldestKey) break;
      const oldestUrl = this.blobCache.get(oldestKey);
      if (oldestUrl) {
        URL.revokeObjectURL(oldestUrl);
      }
      this.blobCache.delete(oldestKey);
    }
  }

  dispose(): void {
    for (const url of this.blobCache.values()) {
      URL.revokeObjectURL(url);
    }
    this.blobCache.clear();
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
