import { describe, expect, it } from "vitest";
import { computeLipSyncEnvelope } from "../../ui/src/audio/envelope";

describe("computeLipSyncEnvelope", () => {
  it("returns empty array for empty audio", () => {
    expect(computeLipSyncEnvelope(new Float32Array(0), 24000)).toEqual([]);
  });

  it("computes low values for silence and high values for voiced frames", () => {
    const sampleRate = 24000;
    const frameSamples = Math.round((sampleRate * 20) / 1000); // 480 samples
    const pcm = new Float32Array(frameSamples * 4);

    // 0〜1フレーム: 無音
    // 2〜3フレーム: 強めのサイン波
    for (let i = frameSamples * 2; i < frameSamples * 4; i++) {
      pcm[i] = Math.sin((2 * Math.PI * 440 * i) / sampleRate) * 0.6;
    }

    const env = computeLipSyncEnvelope(pcm, sampleRate, 20);
    expect(env.length).toBe(4);
    expect(env[0]).toBe(0);
    expect(env[1]).toBe(0);
    expect(env[2]).toBeGreaterThan(0.5);
    expect(env[3]).toBeGreaterThan(0.7);
    for (const v of env) {
      expect(v).toBeGreaterThanOrEqual(0);
      expect(v).toBeLessThanOrEqual(1);
    }
  });
});
