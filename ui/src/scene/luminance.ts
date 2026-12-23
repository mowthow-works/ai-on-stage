import type { BlurOverride, DimOverride } from "../types/stage";

export interface LuminanceMetrics {
  /** 全ピクセルの相対輝度平均 (0..1) */
  meanL: number;
  /** 明るい側上位 10% ピクセルの相対輝度平均 (0..1) */
  top10L: number;
}

export interface BackdropTreatment {
  overlayOpacity: number;
  blurPx: number;
  autoLevel: "dark" | "medium" | "bright" | "fallback";
}

/**
 * RGBA ピクセル配列から全体平均輝度と明るい側上位 10% 平均輝度を算出する（純粋関数）。
 * 画面半分が白い空・字幕裏だけ高輝度といった偏った明るい背景も取りこぼさない。
 */
export function computeLuminanceMetrics(rgba: Uint8ClampedArray): LuminanceMetrics {
  const pixelCount = Math.floor(rgba.length / 4);
  if (pixelCount <= 0) {
    return { meanL: 0, top10L: 0 };
  }
  const lum = new Float32Array(pixelCount);
  let sum = 0;
  for (let i = 0; i < pixelCount; i++) {
    const o = i * 4;
    const l = (0.2126 * rgba[o] + 0.7152 * rgba[o + 1] + 0.0722 * rgba[o + 2]) / 255;
    lum[i] = l;
    sum += l;
  }
  lum.sort();
  const topCount = Math.max(1, Math.ceil(pixelCount * 0.1));
  let topSum = 0;
  for (let i = pixelCount - topCount; i < pixelCount; i++) {
    topSum += lum[i];
  }
  return {
    meanL: sum / pixelCount,
    top10L: topSum / topCount,
  };
}

export function resolveBlurPx(blurOverride: BlurOverride): number {
  switch (blurOverride) {
    case "light":
      return 2.5;
    case "strong":
      return 6;
    case "off":
    default:
      return 0;
  }
}

/**
 * 輝度メトリクスと手動上書き指定から暗転オーバーレイ濃度とぼかし量を決定する（Issue #6 磨き込み準拠）。
 * - 既定（`dimOverride="auto"`, `blurOverride="off"`）は **暗転のみ自動計算・ぼかし 0px（手動）**。
 * - 背景動画（`isVideo=true`）で暗転が `off` でない場合は、動きが発話より目立たないよう +0.08 下駄履きする。
 * - `metrics === null`（Canvas 解析失敗時）は落とさず安全側の軽暗転（0.34）へフォールバックする。
 */
export function evaluateBackdropTreatment(
  metrics: LuminanceMetrics | null,
  dimOverride: DimOverride,
  blurOverride: BlurOverride = "off",
  isVideo = false,
): BackdropTreatment {
  let autoLevel: BackdropTreatment["autoLevel"];
  let autoOpacity: number;

  if (!metrics) {
    autoLevel = "fallback";
    autoOpacity = 0.34;
  } else if (metrics.meanL >= 0.52 || metrics.top10L >= 0.72) {
    autoLevel = "bright";
    autoOpacity = 0.56;
  } else if (metrics.meanL >= 0.36 || metrics.top10L >= 0.56) {
    autoLevel = "medium";
    autoOpacity = 0.30;
  } else {
    autoLevel = "dark";
    autoOpacity = 0.12;
  }

  let baseOpacity: number;
  switch (dimOverride) {
    case "off":
      baseOpacity = 0;
      break;
    case "light":
      baseOpacity = 0.24;
      break;
    case "strong":
      baseOpacity = 0.62;
      break;
    case "auto":
    default:
      baseOpacity = autoOpacity;
      break;
  }

  const overlayOpacity =
    isVideo && dimOverride !== "off"
      ? Math.min(0.72, Math.round((baseOpacity + 0.08) * 100) / 100)
      : baseOpacity;

  return {
    overlayOpacity,
    blurPx: resolveBlurPx(blurOverride),
    autoLevel,
  };
}

/**
 * 描画済み `<img>` 要素を小さなオフスクリーン Canvas（最大 96x54）へ縮小サンプリングして輝度解析する。
 */
export function analyzeImageElementLuminance(img: HTMLImageElement): LuminanceMetrics | null {
  try {
    const w = Math.max(1, Math.min(96, img.naturalWidth || 96));
    const h = Math.max(1, Math.min(54, img.naturalHeight || 54));
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    if (!ctx) return null;
    ctx.drawImage(img, 0, 0, w, h);
    const data = ctx.getImageData(0, 0, w, h).data;
    return computeLuminanceMetrics(data);
  } catch {
    return null;
  }
}

/**
 * 描画準備が整った `<video>` 要素の初回フレームを 1 回だけオフスクリーン Canvas（最大 96x54）へサンプリングする。
 */
export function analyzeVideoElementLuminance(video: HTMLVideoElement): LuminanceMetrics | null {
  try {
    if (video.readyState < 2 || video.videoWidth <= 0 || video.videoHeight <= 0) {
      return null;
    }
    const w = Math.max(1, Math.min(96, video.videoWidth));
    const h = Math.max(1, Math.min(54, video.videoHeight));
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    if (!ctx) return null;
    ctx.drawImage(video, 0, 0, w, h);
    const data = ctx.getImageData(0, 0, w, h).data;
    return computeLuminanceMetrics(data);
  } catch {
    return null;
  }
}
