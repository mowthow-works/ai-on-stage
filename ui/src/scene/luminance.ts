import type { DimOverride } from "../types/stage";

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

/**
 * 輝度メトリクスと手動上書き指定から暗転オーバーレイ濃度とぼかし量を決定する。
 * `metrics === null`（Canvas 解析失敗時）は落とさず安全側の軽暗転へフォールバックする。
 */
export function evaluateBackdropTreatment(
  metrics: LuminanceMetrics | null,
  override: DimOverride,
): BackdropTreatment {
  let autoLevel: BackdropTreatment["autoLevel"];
  let autoOpacity: number;
  let autoBlur: number;

  if (!metrics) {
    autoLevel = "fallback";
    autoOpacity = 0.34;
    autoBlur = 2;
  } else if (metrics.meanL >= 0.52 || metrics.top10L >= 0.72) {
    autoLevel = "bright";
    autoOpacity = 0.56;
    autoBlur = 5;
  } else if (metrics.meanL >= 0.36 || metrics.top10L >= 0.56) {
    autoLevel = "medium";
    autoOpacity = 0.30;
    autoBlur = 2;
  } else {
    autoLevel = "dark";
    autoOpacity = 0.12;
    autoBlur = 0;
  }

  switch (override) {
    case "off":
      return { overlayOpacity: 0, blurPx: 0, autoLevel };
    case "light":
      return { overlayOpacity: 0.22, blurPx: 1.5, autoLevel };
    case "strong":
      return { overlayOpacity: 0.62, blurPx: 6, autoLevel };
    case "auto":
    default:
      return { overlayOpacity: autoOpacity, blurPx: autoBlur, autoLevel };
  }
}

/**
 * 描画済み `<img>` 要素を小さなオフスクリーン Canvas（最大 96x54）へ縮小サンプリングして輝度解析する。
 * 将来の別オリジン配信等で `SecurityError` 等が発生しても例外で落とさず `null` を返す。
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
