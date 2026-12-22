/**
 * 24kHz PCM 波形から口パク用の振幅包絡（0.0〜1.0、既定 20ms = 50fps 刻み）を事前計算する。
 */
export function computeLipSyncEnvelope(
  pcm: Float32Array,
  sampleRate: number,
  frameMs = 20,
): number[] {
  if (pcm.length === 0 || sampleRate <= 0 || frameMs <= 0) {
    return [];
  }
  const samplesPerFrame = Math.max(1, Math.round((sampleRate * frameMs) / 1000));
  const frameCount = Math.ceil(pcm.length / samplesPerFrame);
  const rawRms: number[] = new Array(frameCount);
  let peakRms = 0;

  for (let f = 0; f < frameCount; f++) {
    const start = f * samplesPerFrame;
    const end = Math.min(pcm.length, start + samplesPerFrame);
    let sumSq = 0;
    for (let i = start; i < end; i++) {
      const s = pcm[i];
      sumSq += s * s;
    }
    const rms = Math.sqrt(sumSq / Math.max(1, end - start));
    rawRms[f] = rms;
    if (rms > peakRms) {
      peakRms = rms;
    }
  }

  const floor = 0.012;
  const normBase = Math.max(peakRms, 0.12);
  const envelope: number[] = new Array(frameCount);
  let prev = 0;

  for (let f = 0; f < frameCount; f++) {
    const gated = Math.max(0, rawRms[f] - floor) / Math.max(0.001, normBase - floor);
    const clamped = Math.min(1, Math.pow(gated, 0.72));
    // 軽いスムージングで自然な口パクにする
    const smoothed = prev * 0.35 + clamped * 0.65;
    envelope[f] = Number(smoothed.toFixed(3));
    prev = smoothed;
  }

  return envelope;
}
