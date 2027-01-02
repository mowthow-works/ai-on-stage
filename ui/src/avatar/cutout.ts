import type { AvatarSpriteDataUrl } from "../types/stage";

export type CutoutStatus =
  | "native_transparent"
  | "cutout_applied"
  | "unsuitable_opaque";

export interface CutoutAnalysisResult {
  status: CutoutStatus;
  transparentRatio: number;
  backgroundRgb?: [number, number, number];
}

export interface CutoutCacheEntry {
  url: string;
  status: CutoutStatus;
  transparentRatio: number;
}

const NATIVE_ALPHA_THRESHOLD = 250;
const NATIVE_TRANSPARENT_EDGE_RATIO = 0.05;
const UNIFORM_EDGE_DIST = 24;
const UNIFORM_EDGE_MIN_RATIO = 0.65;
const FLOOD_DIRECT_DIST = 28;
const FLOOD_STEP_MAX_DIST = 36;
const FLOOD_NEIGHBOR_DELTA = 16;
const OVER_TRANSPARENT_MAX_RATIO = 0.85;
const UNDER_TRANSPARENT_MIN_RATIO = 0.03;
const EDGE_FEATHER_MAX_DIST = 72;

function clampByte(v: number): number {
  return v <= 0 ? 0 : v >= 255 ? 255 : Math.round(v);
}

function rgbDistSq(
  r1: number,
  g1: number,
  b1: number,
  r2: number,
  g2: number,
  b2: number,
): number {
  const dr = r1 - r2;
  const dg = g1 - g2;
  const db = b1 - b2;
  return dr * dr + dg * dg + db * db;
}

function medianOf(values: number[]): number {
  if (values.length === 0) return 255;
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.floor(sorted.length / 2)];
}

/**
 * 立ち絵 RGBA ピクセルバッファを解析し、必要に応じて外周連結フラッドフィルで単色背景のみ透過化する純粋関数。
 *
 * - 外周に既に透過ピクセルがある「本物の透過 PNG」は一切加工せず `native_transparent` を返す。
 * - 不透明 PNG で上辺・上部左右が均一単色背景（白等）の場合のみ、外周起点の 4 連結 BFS で背景を抜く。
 *   輪郭線で閉じた内側の白い襟や白目は絶対に抜けない。
 * - フラッドフィル後の透過率が異常に高い（>85%、銀髪・白服への漏れ）またはほぼ変化なし（<3%）の場合は
 *   元バッファを書き換えずに `unsuitable_opaque` を返し、安全に円形フォールバックさせる。
 */
export function processAvatarRgbaCutout(
  rgba: Uint8ClampedArray,
  width: number,
  height: number,
): CutoutAnalysisResult {
  const totalPixels = width * height;
  if (width < 4 || height < 4 || rgba.length < totalPixels * 4) {
    return { status: "unsuitable_opaque", transparentRatio: 0 };
  }

  // 1. 外周サンプリングで「本物の透過 PNG」かを判定
  const stepX = Math.max(1, Math.floor(width / 48));
  const stepY = Math.max(1, Math.floor(height / 48));
  let edgeSampleCount = 0;
  let edgeTransparentCount = 0;

  const inspectEdgeAlpha = (x: number, y: number) => {
    const off = (y * width + x) * 4;
    edgeSampleCount += 1;
    if (rgba[off + 3] < NATIVE_ALPHA_THRESHOLD) {
      edgeTransparentCount += 1;
    }
  };

  for (let x = 0; x < width; x += stepX) {
    inspectEdgeAlpha(x, 0);
    inspectEdgeAlpha(x, height - 1);
  }
  for (let y = 0; y < height; y += stepY) {
    inspectEdgeAlpha(0, y);
    inspectEdgeAlpha(width - 1, y);
  }

  if (
    edgeSampleCount > 0 &&
    edgeTransparentCount / edgeSampleCount >= NATIVE_TRANSPARENT_EDGE_RATIO
  ) {
    let transparentAll = 0;
    for (let i = 0; i < totalPixels; i += 1) {
      if (rgba[i * 4 + 3] < NATIVE_ALPHA_THRESHOLD) {
        transparentAll += 1;
      }
    }
    return {
      status: "native_transparent",
      transparentRatio: transparentAll / totalPixels,
    };
  }

  // 2. 上辺・上部左右（上半身立ち絵で肩が下辺に触れるケースを考慮）の均一背景色を推定
  const upperLimitY = Math.max(2, Math.floor(height * 0.45));
  const sampleRs: number[] = [];
  const sampleGs: number[] = [];
  const sampleBs: number[] = [];

  const pushSample = (x: number, y: number) => {
    const off = (y * width + x) * 4;
    sampleRs.push(rgba[off]);
    sampleGs.push(rgba[off + 1]);
    sampleBs.push(rgba[off + 2]);
  };

  // 左右上隅は重要なので確実に含める
  pushSample(0, 0);
  pushSample(width - 1, 0);
  for (let x = 0; x < width; x += stepX) {
    pushSample(x, 0);
  }
  for (let y = 0; y < upperLimitY; y += stepY) {
    pushSample(0, y);
    pushSample(width - 1, y);
  }

  const bgR = medianOf(sampleRs);
  const bgG = medianOf(sampleGs);
  const bgB = medianOf(sampleBs);

  const uniformDistSq = UNIFORM_EDGE_DIST * UNIFORM_EDGE_DIST;
  let matchingUpperCount = 0;
  for (let i = 0; i < sampleRs.length; i += 1) {
    if (rgbDistSq(sampleRs[i], sampleGs[i], sampleBs[i], bgR, bgG, bgB) <= uniformDistSq) {
      matchingUpperCount += 1;
    }
  }
  if (
    sampleRs.length === 0 ||
    matchingUpperCount / sampleRs.length < UNIFORM_EDGE_MIN_RATIO
  ) {
    return {
      status: "unsuitable_opaque",
      transparentRatio: 0,
      backgroundRgb: [bgR, bgG, bgB],
    };
  }

  // 3. 外周ピクセル起点の 4 連結 BFS フラッドフィル（背景領域マスクのみ先に構築し元バッファは未変更）
  const bgMask = new Uint8Array(totalPixels);
  const queue = new Int32Array(totalPixels);
  let qHead = 0;
  let qTail = 0;

  const directDistSq = FLOOD_DIRECT_DIST * FLOOD_DIRECT_DIST;
  const maxStepDistSq = FLOOD_STEP_MAX_DIST * FLOOD_STEP_MAX_DIST;
  const neighborDeltaSq = FLOOD_NEIGHBOR_DELTA * FLOOD_NEIGHBOR_DELTA;

  const trySeed = (x: number, y: number) => {
    const idx = y * width + x;
    if (bgMask[idx] !== 0) return;
    const off = idx * 4;
    if (rgbDistSq(rgba[off], rgba[off + 1], rgba[off + 2], bgR, bgG, bgB) <= directDistSq) {
      bgMask[idx] = 1;
      queue[qTail++] = idx;
    }
  };

  for (let x = 0; x < width; x += 1) {
    trySeed(x, 0);
    trySeed(x, height - 1);
  }
  for (let y = 1; y < height - 1; y += 1) {
    trySeed(0, y);
    trySeed(width - 1, y);
  }

  while (qHead < qTail) {
    const cur = queue[qHead++];
    const cx = cur % width;
    const cy = (cur - cx) / width;
    const cOff = cur * 4;
    const cr = rgba[cOff];
    const cg = rgba[cOff + 1];
    const cb = rgba[cOff + 2];

    const checkNeighbor = (nx: number, ny: number) => {
      const nIdx = ny * width + nx;
      if (bgMask[nIdx] !== 0) return;
      const nOff = nIdx * 4;
      const nr = rgba[nOff];
      const ng = rgba[nOff + 1];
      const nb = rgba[nOff + 2];
      const dBgSq = rgbDistSq(nr, ng, nb, bgR, bgG, bgB);
      if (
        dBgSq <= directDistSq ||
        (dBgSq <= maxStepDistSq && rgbDistSq(nr, ng, nb, cr, cg, cb) <= neighborDeltaSq)
      ) {
        bgMask[nIdx] = 1;
        queue[qTail++] = nIdx;
      }
    };

    if (cx > 0) checkNeighbor(cx - 1, cy);
    if (cx + 1 < width) checkNeighbor(cx + 1, cy);
    if (cy > 0) checkNeighbor(cx, cy - 1);
    if (cy + 1 < height) checkNeighbor(cx, cy + 1);
  }

  // 4. 過剰透過・変化なしガード（銀髪/白服への漏れや不適画像を安全に弾く）
  const transparentRatio = qTail / totalPixels;
  if (
    transparentRatio > OVER_TRANSPARENT_MAX_RATIO ||
    transparentRatio < UNDER_TRANSPARENT_MIN_RATIO
  ) {
    return {
      status: "unsuitable_opaque",
      transparentRatio,
      backgroundRgb: [bgR, bgG, bgB],
    };
  }

  // 5. 背景透過適用＋境界 1px のソフトエッジ＆白フリンジ緩和
  for (let i = 0; i < totalPixels; i += 1) {
    if (bgMask[i] === 1) {
      rgba[i * 4 + 3] = 0;
    }
  }

  const featherMaxSq = EDGE_FEATHER_MAX_DIST * EDGE_FEATHER_MAX_DIST;
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const idx = y * width + x;
      if (bgMask[idx] === 1) continue;
      const touchesBg =
        (x > 0 && bgMask[idx - 1] === 1) ||
        (x + 1 < width && bgMask[idx + 1] === 1) ||
        (y > 0 && bgMask[idx - width] === 1) ||
        (y + 1 < height && bgMask[idx + width] === 1);
      if (!touchesBg) continue;

      const off = idx * 4;
      const r = rgba[off];
      const g = rgba[off + 1];
      const b = rgba[off + 2];
      const dSq = rgbDistSq(r, g, b, bgR, bgG, bgB);
      if (dSq >= featherMaxSq) continue;

      const dist = Math.sqrt(dSq);
      const alpha = Math.max(0.12, Math.min(1, (dist - 22) / (EDGE_FEATHER_MAX_DIST - 22)));
      rgba[off] = clampByte((r - bgR * (1 - alpha)) / alpha);
      rgba[off + 1] = clampByte((g - bgG * (1 - alpha)) / alpha);
      rgba[off + 2] = clampByte((b - bgB * (1 - alpha)) / alpha);
      rgba[off + 3] = clampByte(rgba[off + 3] * alpha);
    }
  }

  return {
    status: "cutout_applied",
    transparentRatio,
    backgroundRgb: [bgR, bgG, bgB],
  };
}

function makeCacheKey(
  participantId: string,
  revision: string,
  emotion: string,
  mouth: string,
): string {
  return `${participantId}::${revision}::${emotion}::${mouth}`;
}

function decodeImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("failed to load sprite image for cutout"));
    img.src = url;
  });
}

async function renderCutoutCanvas(rawDataUrl: string): Promise<{
  canvas: HTMLCanvasElement | null;
  status: CutoutStatus;
  transparentRatio: number;
}> {
  if (typeof document === "undefined") {
    return { canvas: null, status: "native_transparent", transparentRatio: 0 };
  }
  const img = await decodeImage(rawDataUrl);
  const w = img.naturalWidth || img.width;
  const h = img.naturalHeight || img.height;
  if (w < 4 || h < 4) {
    return { canvas: null, status: "unsuitable_opaque", transparentRatio: 0 };
  }
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  if (!ctx) {
    return { canvas: null, status: "unsuitable_opaque", transparentRatio: 0 };
  }
  ctx.drawImage(img, 0, 0, w, h);
  const imageData = ctx.getImageData(0, 0, w, h);
  const analysis = processAvatarRgbaCutout(imageData.data, w, h);

  if (analysis.status === "native_transparent" || analysis.status === "unsuitable_opaque") {
    return {
      canvas: null,
      status: analysis.status,
      transparentRatio: analysis.transparentRatio,
    };
  }
  ctx.putImageData(imageData, 0, 0);
  return {
    canvas,
    status: "cutout_applied",
    transparentRatio: analysis.transparentRatio,
  };
}

export async function convertDataUrlToCutout(rawDataUrl: string): Promise<CutoutCacheEntry> {
  const rendered = await renderCutoutCanvas(rawDataUrl);
  if (!rendered.canvas) {
    return {
      url: rawDataUrl,
      status: rendered.status,
      transparentRatio: rendered.transparentRatio,
    };
  }
  const outUrl = rendered.canvas.toDataURL("image/png");
  return {
    url: outUrl,
    status: "cutout_applied",
    transparentRatio: rendered.transparentRatio,
  };
}

/**
 * CSP (`img-src 'self' blob:`) 下でも安全に表示できるよう、切り抜き結果を PNG Blob として返す。
 */
export async function convertImageToCutoutBlob(rawUrl: string): Promise<{
  blob: Blob | null;
  status: CutoutStatus;
  transparentRatio: number;
}> {
  const rendered = await renderCutoutCanvas(rawUrl);
  if (!rendered.canvas) {
    return {
      blob: null,
      status: rendered.status,
      transparentRatio: rendered.transparentRatio,
    };
  }
  const blob = await new Promise<Blob | null>((resolve) => {
    rendered.canvas!.toBlob((b) => resolve(b), "image/png");
  });
  if (!blob) {
    return {
      blob: null,
      status: "unsuitable_opaque",
      transparentRatio: 0,
    };
  }
  return {
    blob,
    status: "cutout_applied",
    transparentRatio: rendered.transparentRatio,
  };
}

/**
 * 表示中の 1 枚を最優先で切り抜き、残りの感情・口パクフレームをバックグラウンドで
 * 1 枚ずつ温めるメモリキャッシュマネージャ（元キャッシュ PNG は一切変更しない）。
 */
export class AvatarCutoutManager {
  private readonly cache = new Map<string, CutoutCacheEntry>();
  private readonly inflight = new Map<string, Promise<CutoutCacheEntry>>();
  private readonly warmupVersions = new Map<string, number>();

  public getCached(
    participantId: string,
    revision: string,
    emotion: string,
    mouth: string,
  ): CutoutCacheEntry | null {
    return this.cache.get(makeCacheKey(participantId, revision, emotion, mouth)) ?? null;
  }

  public isMarkedUnsuitable(
    participantId: string,
    revision: string,
    emotion: string,
    mouth: string,
  ): boolean {
    const exact = this.getCached(participantId, revision, emotion, mouth);
    if (exact) return exact.status === "unsuitable_opaque";
    const fallback = this.getCached(participantId, revision, "neutral", "closed");
    return fallback?.status === "unsuitable_opaque";
  }

  public clearParticipant(participantId: string): void {
    this.warmupVersions.set(
      participantId,
      (this.warmupVersions.get(participantId) ?? 0) + 1,
    );
    const prefix = `${participantId}::`;
    for (const k of this.cache.keys()) {
      if (k.startsWith(prefix)) {
        this.cache.delete(k);
      }
    }
  }

  public ensureCutout(
    participantId: string,
    revision: string,
    emotion: string,
    mouth: string,
    rawDataUrl: string,
    onReady?: (participantId: string, entry: CutoutCacheEntry) => void,
  ): CutoutCacheEntry | null {
    const key = makeCacheKey(participantId, revision, emotion, mouth);
    const cached = this.cache.get(key);
    if (cached) return cached;

    if (!this.inflight.has(key)) {
      const promise = convertDataUrlToCutout(rawDataUrl)
        .then((entry) => {
          this.cache.set(key, entry);
          this.inflight.delete(key);
          onReady?.(participantId, entry);
          return entry;
        })
        .catch(() => {
          const fallback: CutoutCacheEntry = {
            url: rawDataUrl,
            status: "unsuitable_opaque",
            transparentRatio: 0,
          };
          this.cache.set(key, fallback);
          this.inflight.delete(key);
          onReady?.(participantId, fallback);
          return fallback;
        });
      this.inflight.set(key, promise);
    }
    return null;
  }

  /**
   * 残りの感情×口パクフレームをバックグラウンドで 1 枚ずつ遅延温めする。
   * 優先順: priorityEmotion → neutral → その他感情。
   */
  public scheduleBackgroundWarmup(
    participantId: string,
    revision: string,
    sprites: AvatarSpriteDataUrl[],
    priorityEmotion: string,
    onReady?: (participantId: string, entry: CutoutCacheEntry) => void,
  ): void {
    if (sprites.length === 0) return;
    const version = (this.warmupVersions.get(participantId) ?? 0) + 1;
    this.warmupVersions.set(participantId, version);

    const priorityEmo = (priorityEmotion || "neutral").trim().toLowerCase() || "neutral";
    const mouthRank = (m: string) => (m === "closed" ? 0 : m === "open" ? 1 : 2);
    const emoRank = (e: string) => (e === priorityEmo ? 0 : e === "neutral" ? 1 : 2);

    const ordered = [...sprites].sort((a, b) => {
      const er = emoRank(a.emotion) - emoRank(b.emotion);
      if (er !== 0) return er;
      return mouthRank(a.mouth) - mouthRank(b.mouth);
    });

    let cursor = 0;
    const step = () => {
      if (this.warmupVersions.get(participantId) !== version) return;
      while (cursor < ordered.length) {
        const sp = ordered[cursor++];
        const key = makeCacheKey(participantId, revision, sp.emotion, sp.mouth);
        if (this.cache.has(key) || this.inflight.has(key)) {
          continue;
        }
        const promise = convertDataUrlToCutout(sp.data_url)
          .then((entry) => {
            this.cache.set(key, entry);
            this.inflight.delete(key);
            if (this.warmupVersions.get(participantId) === version) {
              onReady?.(participantId, entry);
              scheduleNext();
            }
            return entry;
          })
          .catch(() => {
            const fallback: CutoutCacheEntry = {
              url: sp.data_url,
              status: "unsuitable_opaque",
              transparentRatio: 0,
            };
            this.cache.set(key, fallback);
            this.inflight.delete(key);
            if (this.warmupVersions.get(participantId) === version) {
              scheduleNext();
            }
            return fallback;
          });
        this.inflight.set(key, promise);
        return;
      }
    };

    const scheduleNext = () => {
      if (typeof window !== "undefined" && "requestIdleCallback" in window) {
        (window as Window & { requestIdleCallback: (cb: () => void, opts?: { timeout: number }) => number })
          .requestIdleCallback(() => step(), { timeout: 250 });
      } else {
        setTimeout(step, 24);
      }
    };

    scheduleNext();
  }
}
