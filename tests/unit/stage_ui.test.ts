import { describe, expect, it } from "vitest";
import { computeLipSyncEnvelope } from "../../ui/src/audio/envelope";
import {
  findActiveCueIndex,
  findSeekTargetCueIndex,
  formatReplayTime,
  mouthStateFromLevel,
  resolveAvatarSpriteUrl,
  resolveSceneAtMs,
  sampleLipSyncLevel,
} from "../../ui/src/replay/helpers";
import {
  computeLuminanceMetrics,
  evaluateBackdropTreatment,
} from "../../ui/src/scene/luminance";
import {
  computeAutoImmersiveTransition,
  estimateBubbleDisplayLines,
  resolveEffectiveSpeechMode,
  resolveLogDrawerPlacement,
} from "../../ui/src/scene/speechDisplay";
import type {
  AvatarSpriteDataUrl,
  SceneState,
  TimelineCue,
  TimelineSceneEvent,
} from "../../ui/src/types/stage";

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

describe("replay helpers", () => {
  const sampleCues: TimelineCue[] = [
    {
      cue_index: 0,
      post_id: "post_1",
      res_no: 1,
      speaker: "p_mio",
      speaker_name: "ミオ",
      accent_color: "#fb923c",
      voice_id: "mio",
      is_demo: true,
      emotion_tags: ["happy"],
      subtitle_text: "こんにちは",
      body: "[happy] こんにちは",
      start_ms: 0,
      duration_ms: 2000,
      lip_sync_step_ms: 60,
      lip_sync_track: [2, 8, 10, 0],
      background_theme: "warm_talk",
      created_at: "2026-01-01T00:00:00Z",
    },
    {
      cue_index: 1,
      post_id: "post_2",
      res_no: 2,
      speaker: "p_yamato",
      speaker_name: "ヤマト",
      accent_color: "#38bdf8",
      voice_id: "yamato",
      is_demo: false,
      emotion_tags: ["serious"],
      subtitle_text: "了解",
      body: "[serious] 了解",
      start_ms: 2450,
      duration_ms: 1500,
      lip_sync_step_ms: 60,
      lip_sync_track: [5, 9, 0],
      background_theme: "serious_focus",
      created_at: "2026-01-01T00:00:03Z",
    },
  ];

  it("formats replay time as MM:SS", () => {
    expect(formatReplayTime(0)).toBe("00:00");
    expect(formatReplayTime(65_900)).toBe("01:05");
  });

  it("finds active cue and seek target cue across gaps", () => {
    expect(findActiveCueIndex(sampleCues, 500)).toBe(0);
    expect(findActiveCueIndex(sampleCues, 2200)).toBeNull();
    expect(findActiveCueIndex(sampleCues, 2600)).toBe(1);

    expect(findSeekTargetCueIndex(sampleCues, 2200)).toBe(1);
    expect(findSeekTargetCueIndex(sampleCues, 99_000)).toBe(1);
  });

  it("samples normalized deterministic lip sync level", () => {
    expect(sampleLipSyncLevel(sampleCues[0], 0)).toBeCloseTo(0.2);
    expect(sampleLipSyncLevel(sampleCues[0], 65)).toBeCloseTo(0.8);
    expect(sampleLipSyncLevel(sampleCues[0], 130)).toBeCloseTo(1.0);
  });

  it("maps lip sync level to 3-stage mouth state and resolves avatar sprite with fallbacks", () => {
    expect(mouthStateFromLevel(0.05)).toBe("closed");
    expect(mouthStateFromLevel(0.25)).toBe("half");
    expect(mouthStateFromLevel(0.7)).toBe("open");

    const sprites: AvatarSpriteDataUrl[] = [
      { emotion: "neutral", mouth: "closed", data_url: "data:image/png;base64,NC", width: 64, height: 64 },
      { emotion: "neutral", mouth: "open", data_url: "data:image/png;base64,NO", width: 64, height: 64 },
      { emotion: "happy", mouth: "closed", data_url: "data:image/png;base64,HC", width: 64, height: 64 },
      { emotion: "happy", mouth: "open", data_url: "data:image/png;base64,HO", width: 64, height: 64 },
    ];

    expect(resolveAvatarSpriteUrl(sprites, "happy", 0.0)).toBe("data:image/png;base64,HC");
    expect(resolveAvatarSpriteUrl(sprites, "happy", 0.8)).toBe("data:image/png;base64,HO");
    // half 未定義時は open へフォールバック
    expect(resolveAvatarSpriteUrl(sprites, "happy", 0.3)).toBe("data:image/png;base64,HO");
    // 未知感情は neutral へフォールバック
    expect(resolveAvatarSpriteUrl(sprites, "surprised", 0.9)).toBe("data:image/png;base64,NO");
    expect(resolveAvatarSpriteUrl([], "neutral", 0)).toBeNull();
  });
});

describe("Issue #4 scene helpers (luminance, speech display, drawer, replay scene)", () => {
  it("triggers strong dim/blur for bright backgrounds and dark scenes with bright top10% spots, and falls back safely on null", () => {
    const brightRgba = new Uint8ClampedArray(100 * 4);
    for (let i = 0; i < 100; i++) {
      brightRgba[i * 4] = 186;
      brightRgba[i * 4 + 1] = 230;
      brightRgba[i * 4 + 2] = 253;
      brightRgba[i * 4 + 3] = 255;
    }
    const brightMetrics = computeLuminanceMetrics(brightRgba);
    expect(brightMetrics.meanL).toBeGreaterThan(0.8);
    const brightAuto = evaluateBackdropTreatment(brightMetrics, "auto");
    expect(brightAuto.autoLevel).toBe("bright");
    expect(brightAuto.overlayOpacity).toBeGreaterThanOrEqual(0.5);
    expect(brightAuto.blurPx).toBeGreaterThanOrEqual(4);

    // 全体は暗い夜景（90% が暗部）だが上位 10% が真っ白 → top10L が効いて強暗転
    const mixedRgba = new Uint8ClampedArray(100 * 4);
    for (let i = 0; i < 100; i++) {
      const v = i < 90 ? 15 : 250;
      mixedRgba[i * 4] = v;
      mixedRgba[i * 4 + 1] = v;
      mixedRgba[i * 4 + 2] = v;
      mixedRgba[i * 4 + 3] = 255;
    }
    const mixedMetrics = computeLuminanceMetrics(mixedRgba);
    expect(mixedMetrics.meanL).toBeLessThan(0.2);
    expect(mixedMetrics.top10L).toBeGreaterThan(0.9);
    const mixedAuto = evaluateBackdropTreatment(mixedMetrics, "auto");
    expect(mixedAuto.autoLevel).toBe("bright");
    expect(mixedAuto.overlayOpacity).toBeGreaterThanOrEqual(0.5);

    // Canvas 解析失敗（null）時は落とさず安全側の軽暗転へフォールバック
    const fallbackAuto = evaluateBackdropTreatment(null, "auto");
    expect(fallbackAuto.autoLevel).toBe("fallback");
    expect(fallbackAuto.overlayOpacity).toBeGreaterThan(0.25);

    // 手動上書き
    expect(evaluateBackdropTreatment(brightMetrics, "off").overlayOpacity).toBe(0);
    expect(evaluateBackdropTreatment(brightMetrics, "light").overlayOpacity).toBeCloseTo(0.22);
    expect(evaluateBackdropTreatment(brightMetrics, "strong").overlayOpacity).toBeCloseTo(0.62);
  });

  it("overflows long Japanese text (>3 lines) from bubble to subtitle and switches drawer placement on narrow/portrait windows", () => {
    expect(resolveEffectiveSpeechMode("bubble", "こんにちは！いい天気だね。")).toEqual({
      mode: "bubble",
      overflowedToSubtitle: false,
    });
    const fourLines = "1行目\n2行目\n3行目\n4行目";
    expect(estimateBubbleDisplayLines(fourLines)).toBeGreaterThan(3);
    expect(resolveEffectiveSpeechMode("bubble", fourLines)).toEqual({
      mode: "subtitle",
      overflowedToSubtitle: true,
    });
    expect(resolveEffectiveSpeechMode("bubble", "短文", 3.6)).toEqual({
      mode: "subtitle",
      overflowedToSubtitle: true,
    });
    expect(resolveEffectiveSpeechMode("subtitle", "こんにちは")).toEqual({
      mode: "subtitle",
      overflowedToSubtitle: false,
    });

    expect(resolveLogDrawerPlacement(1280, 820)).toBe("right");
    expect(resolveLogDrawerPlacement(960, 820)).toBe("bottom");
    expect(resolveLogDrawerPlacement(1000, 1200)).toBe("bottom");
  });

  it("resolves scene state deterministically across forward play and rewind seek", () => {
    const initial: SceneState = {
      schema_version: 1,
      background_kind: "preset",
      background_id: "preset_warm_lounge",
      dim_override: "auto",
      speech_display_mode: "bubble",
    };
    const mid: SceneState = {
      schema_version: 1,
      background_kind: "preset",
      background_id: "preset_daylight_sky",
      dim_override: "strong",
      speech_display_mode: "subtitle",
    };
    const events: TimelineSceneEvent[] = [
      { seq: 2, at_ms: 0, state: initial },
      { seq: 5, at_ms: 2500, state: mid },
    ];

    expect(resolveSceneAtMs(initial, events, 0)).toEqual(initial);
    expect(resolveSceneAtMs(initial, events, 2499)).toEqual(initial);
    expect(resolveSceneAtMs(initial, events, 2500)).toEqual(mid);
    expect(resolveSceneAtMs(initial, events, 9000)).toEqual(mid);
    expect(resolveSceneAtMs(initial, events, 500)).toEqual(initial);
  });

  it("does not re-enter immersive mode during the same active relay/replay session after user opens menu", () => {
    // セッション開始時に自動で没入へ入る
    const enter = computeAutoImmersiveTransition({
      immersiveMode: false,
      immersiveAutoEntered: false,
      dismissedForSession: false,
      sessionStarted: true,
      speechStillActive: false,
      hasDraftOrFocus: false,
    });
    expect(enter).toEqual({
      nextImmersiveMode: true,
      nextAutoEntered: true,
      nextDismissedForSession: false,
      changed: true,
    });

    // ユーザーがメニューへ戻した（dismissedForSession=true）直後のリレー経過イベントでは没入へ戻さない
    const stayMenu = computeAutoImmersiveTransition({
      immersiveMode: false,
      immersiveAutoEntered: false,
      dismissedForSession: true,
      sessionStarted: true,
      speechStillActive: true,
      hasDraftOrFocus: false,
    });
    expect(stayMenu).toEqual({
      nextImmersiveMode: false,
      nextAutoEntered: false,
      nextDismissedForSession: true,
      changed: false,
    });

    // セッションおよび発話キューが完全終了したら抑制フラグをリセットする
    const resetAfterEnd = computeAutoImmersiveTransition({
      immersiveMode: false,
      immersiveAutoEntered: false,
      dismissedForSession: true,
      sessionStarted: false,
      speechStillActive: false,
      hasDraftOrFocus: false,
    });
    expect(resetAfterEnd).toEqual({
      nextImmersiveMode: false,
      nextAutoEntered: false,
      nextDismissedForSession: false,
      changed: false,
    });
  });
});
