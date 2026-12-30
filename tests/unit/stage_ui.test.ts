import { describe, expect, it } from "vitest";
import { computeLipSyncEnvelope } from "../../ui/src/audio/envelope";
import { processAvatarRgbaCutout } from "../../ui/src/avatar/cutout";
import {
  canRetractDiaryItem,
  computeDiaryDateRange,
  formatDiarySummaryText,
  groupDiaryParticipantsByName,
} from "../../ui/src/diary/helpers";
import {
  computeVoiceWaveHeights,
  DEFAULT_AI_ACCENT,
  DEFAULT_AI_AVATAR_URL,
  DEFAULT_HUMAN_ACCENT,
  DEFAULT_HUMAN_AVATAR_URL,
  resolveDefaultAvatar,
  resolveDefaultAvatarEmotionEffect,
} from "../../ui/src/stage/defaultAvatar";
import {
  buildJoinPresetPermissions,
  clampRelayMaxRounds,
  DEFAULT_RELAY_MAX_ROUNDS,
  MAX_RELAY_MAX_ROUNDS,
  resolveCreateThreadActionState,
  resolveLobbyThreadStatus,
  resolveParticipantVisualState,
  shouldTriggerArrivalFxOnCurrentStage,
  sortThreadsForLobby,
} from "../../ui/src/stage/phase1Helpers";
import {
  filterManualComposerParticipants,
  HUMAN_HOST_DISPLAY_NAME,
  HUMAN_HOST_PARTICIPANT_ID,
  resolveComposerUiConfig,
  resolveThreadMetaDisplay,
} from "../../ui/src/stage/releaseMode";
import {
  formatPartialFallbackReason,
  normalizeDispatchSegments,
  runSentencePlaybackPipeline,
  summarizeSegmentError,
} from "../../ui/src/audio/sentencePipeline";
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
  alignCastPlacements,
  clampLogPanelLayout,
  computeAutoCastPlacements,
  DEFAULT_LOG_PANEL_LAYOUT,
  detectLogDockZone,
  normalizeCastDisplayMode,
  resolveCastPlacements,
  resolveEffectiveCastDisplayMode,
  snapPctToGrid,
} from "../../ui/src/scene/layout";
import {
  computeLuminanceMetrics,
  evaluateBackdropTreatment,
} from "../../ui/src/scene/luminance";
import {
  buildBridgeJoinPrompt,
  buildClaudeRegisterCommand,
  buildCodexLaunchCommand,
  buildCodexRegisterCommand,
} from "../../ui/src/mcp/bridgeSetup";
import {
  computeExternalJoinSummary,
  formatCapabilityApprovalSummary,
  formatOwnerLabelChip,
  isApprovalDismissed,
  normalizeApprovalNameKey,
  recordApprovalDismissal,
  summarizeDeclaredCapabilities,
} from "../../ui/src/mcp/joinHelpers";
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
    // Issue #6 磨き込み: 暗転のみ自動既定（ぼかしは手動 off=0px）
    expect(brightAuto.blurPx).toBe(0);
    expect(evaluateBackdropTreatment(brightMetrics, "auto", "light").blurPx).toBeCloseTo(2.5);
    expect(evaluateBackdropTreatment(brightMetrics, "auto", "strong").blurPx).toBe(6);
    // 動画は動き抑制のため +0.08 下駄履き（dim=off 時は 0 のまま）
    expect(evaluateBackdropTreatment(brightMetrics, "auto", "off", true).overlayOpacity).toBeCloseTo(0.64);
    expect(evaluateBackdropTreatment(brightMetrics, "off", "off", true).overlayOpacity).toBe(0);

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
    expect(evaluateBackdropTreatment(brightMetrics, "light").overlayOpacity).toBeCloseTo(0.24);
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
      schema_version: 2,
      background_kind: "preset",
      background_id: "preset_warm_lounge",
      dim_override: "auto",
      blur_override: "off",
      speech_display_mode: "bubble",
      layout_preset: "auto_even",
      cast_placements: [],
      log_layout: { ...DEFAULT_LOG_PANEL_LAYOUT },
    };
    const mid: SceneState = {
      schema_version: 2,
      background_kind: "preset",
      background_id: "preset_daylight_sky",
      dim_override: "strong",
      blur_override: "light",
      speech_display_mode: "subtitle",
      layout_preset: "custom",
      cast_placements: [
        { participant_id: "p_mio", display_name_hint: "ミオ", x_pct: 0.25, y_pct: 0.9, scale: 1.2, z_index: 3 },
      ],
      log_layout: { ...DEFAULT_LOG_PANEL_LAYOUT, mode: "floating" },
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

  it("holds auto-immersive exit while recording is active and exits once recording stops (Issue #53)", () => {
    // 最終発話が終わっても録画中は没入を維持し、通常画面の映り込みを防ぐ
    const heldWhileRecording = computeAutoImmersiveTransition({
      immersiveMode: true,
      immersiveAutoEntered: true,
      dismissedForSession: false,
      sessionStarted: false,
      speechStillActive: false,
      hasDraftOrFocus: false,
      recordingActive: true,
    });
    expect(heldWhileRecording).toEqual({
      nextImmersiveMode: true,
      nextAutoEntered: true,
      nextDismissedForSession: false,
      changed: false,
    });

    // 録画停止完了後に syncAutoImmersiveState が走ると通常画面へ戻る
    const exitedAfterStop = computeAutoImmersiveTransition({
      immersiveMode: true,
      immersiveAutoEntered: true,
      dismissedForSession: false,
      sessionStarted: false,
      speechStillActive: false,
      hasDraftOrFocus: false,
      recordingActive: false,
    });
    expect(exitedAfterStop).toEqual({
      nextImmersiveMode: false,
      nextAutoEntered: false,
      nextDismissedForSession: false,
      changed: true,
    });

    // 通常画面で録画を続けている利用者はそのまま通常画面を維持する
    const stayNormalWhileRecording = computeAutoImmersiveTransition({
      immersiveMode: false,
      immersiveAutoEntered: false,
      dismissedForSession: true,
      sessionStarted: false,
      speechStillActive: false,
      hasDraftOrFocus: false,
      recordingActive: true,
    });
    expect(stayNormalWhileRecording).toEqual({
      nextImmersiveMode: false,
      nextAutoEntered: false,
      nextDismissedForSession: false,
      changed: false,
    });
  });

  it("resolves cast free placement with name fallback, clamps off-screen coords, snaps, aligns, and detects log dock zones", () => {
    const trio = [
      { participant_id: "p_mio", display_name: "ミオ" },
      { participant_id: "p_yamato", display_name: "ヤマト" },
      { participant_id: "p_lucky_new", display_name: "ラッキー" },
    ];

    const autoEven = computeAutoCastPlacements(trio, "auto_even");
    expect(autoEven).toHaveLength(3);
    expect(autoEven[0].x_pct).toBeLessThan(autoEven[1].x_pct);
    expect(autoEven[1].x_pct).toBeLessThan(autoEven[2].x_pct);

    const autoSpot = computeAutoCastPlacements(trio, "auto_spotlight");
    expect(autoSpot[1].scale).toBeGreaterThan(autoSpot[0].scale);

    // participant_id が変わっても display_name_hint で照合でき、新規参加者は自動補完されて誰も消えない
    const resolved = resolveCastPlacements(trio, {
      layout_preset: "custom",
      cast_placements: [
        { participant_id: "p_mio", display_name_hint: "ミオ", x_pct: -2, y_pct: 2, scale: 9, z_index: 99 },
        { participant_id: "old_lucky_id", display_name_hint: "ラッキー", x_pct: 0.75, y_pct: 0.85, scale: 1.25, z_index: 5 },
      ],
    });
    expect(resolved).toHaveLength(3);
    expect(resolved[0].x_pct).toBe(0.08);
    expect(resolved[0].y_pct).toBe(0.96);
    expect(resolved[0].scale).toBe(1.8);
    expect(resolved[0].z_index).toBe(20);
    // ヤマトは未登録でも自動スロットへ補完
    expect(resolved[1].participant_id).toBe("p_yamato");
    // ラッキーは名前フォールバックで配置を引き継ぐ
    expect(resolved[2].x_pct).toBe(0.75);
    expect(resolved[2].scale).toBe(1.25);

    // 5% スナップ & 整列
    expect(snapPctToGrid(0.334, 0.05)).toBe(0.35);
    const alignedH = alignCastPlacements(resolved, "horizontal");
    expect(alignedH[0].y_pct).toBeCloseTo(alignedH[2].y_pct);
    const alignedScale = alignCastPlacements(resolved, "uniform_scale");
    expect(alignedScale[0].scale).toBeCloseTo(alignedScale[2].scale);

    // ログドッキング端スナップ検出と画面内クランプ
    const wsRect = { left: 0, top: 0, right: 1000, bottom: 700 };
    expect(detectLogDockZone(30, 300, wsRect, 64)).toBe("dock_left");
    expect(detectLogDockZone(960, 300, wsRect, 64)).toBe("dock_right");
    expect(detectLogDockZone(500, 660, wsRect, 64)).toBe("dock_bottom");
    expect(detectLogDockZone(500, 300, wsRect, 64)).toBeNull();

    const clampedLog = clampLogPanelLayout({
      mode: "floating",
      open: true,
      dock_size: 50,
      float_x_pct: 0.99,
      float_y_pct: 0.99,
      float_w_pct: 0.4,
      float_h_pct: 0.4,
    });
    expect(clampedLog.float_x_pct + clampedLog.float_w_pct).toBeLessThanOrEqual(0.981);
    expect(clampedLog.float_y_pct + clampedLog.float_h_pct).toBeLessThanOrEqual(0.981);
  });
});

describe("Issue #7 unified MCP join & capability helpers", () => {
  it("labels owner_label explicitly as self-declared and formats capability approval banner with exact endpoint", () => {
    expect(formatOwnerLabelChip("kusak の個人AI")).toBe("自己申告: kusak の個人AI");
    expect(formatOwnerLabelChip("   ")).toBeNull();
    expect(formatOwnerLabelChip(null)).toBeNull();

    const summary = formatCapabilityApprovalSummary({
      participant_id: "p_abc123",
      display_name: "ラッキー",
      owner_label: "kusak",
      endpoint_url: "http://127.0.0.1:18765/mcp",
      tool_prefix: "muse",
      tools: ["muse_get_stage_profile", "muse_render_speech", "muse_stage_participation"],
      voice_mode: "real",
      avatar_mode: "parts",
      lease_supported: true,
      declared_at: "2026-12-24T00:00:00Z",
    });
    expect(summary).toContain("自己申告");
    expect(summary).toContain("http://127.0.0.1:18765/mcp");
    expect(summary).toContain("実声(render_speech)");
    expect(summary).toContain("自動接続していません");

    expect(
      summarizeDeclaredCapabilities({
        status: "pending_approval",
        extension_version: "personal_ai_stage/0.1",
        voice_mode: "real",
        voice_fallback: "chibi",
        avatar_mode: "parts",
        lease_supported: true,
        approved_tools: [],
        declared_at: "2026-12-24T00:00:00Z",
      }),
    ).toContain("能力承認待ち");

    const joinSummary = computeExternalJoinSummary([
      {
        participant_id: "p_mio",
        display_name: "ミオ",
        client_kind: "local_demo",
        permissions: { can_read: true, can_post: true, can_relay: true, tts_enabled: true },
        presence: "online",
        manifest: {
          avatar_label: "M",
          accent_color: "#15803d",
          voice_id: "mio",
          voice_engine: "chibi-tts",
          role_tagline: "",
          emotions: [],
        },
        last_seen_at: "",
      },
      {
        participant_id: "p_alice",
        display_name: "アリス",
        client_kind: "agent" as const,
        permissions: { can_read: true, can_post: false, can_relay: false, tts_enabled: false },
        presence: "online",
        manifest: {
          avatar_label: "A",
          accent_color: "#2563eb",
          voice_id: "mio",
          voice_engine: "chibi-tts",
          role_tagline: "",
          emotions: [],
        },
        declared_capabilities: {
          status: "pending_approval",
          extension_version: "personal_ai_stage/0.1",
          voice_mode: "real",
          voice_fallback: "chibi",
          avatar_mode: "parts",
          lease_supported: true,
          approved_tools: [],
          declared_at: "",
        },
        last_seen_at: "",
      },
    ]);
    expect(joinSummary).toEqual({
      connectedCount: 1,
      pendingPostCount: 1,
      pendingCapCount: 1,
    });
  });
});

describe("Issue #9 sentence playback pipeline (TTFA prefetch, partial fallback, emotion sync, immediate cancel)", () => {
  const sampleSegments = [
    { index: 0, emotion: "neutral", text: "1文目は普通に話すよ。" },
    { index: 1, emotion: "happy", text: "2文目は嬉しい気分だけど途中で失敗するよ！" },
    { index: 2, emotion: "serious", text: "3文目はまた実声に戻って締めくくるよ。" },
  ];

  it("starts playing 1st sentence immediately while prefetching 2nd, falls back ONLY failed 2nd sentence to chibi-tts, and switches emotions in order", async () => {
    const timeline: string[] = [];
    const emotionsPlayed: string[] = [];
    const mascotCalls: number[] = [];
    const chibiCalls: number[] = [];

    let releaseSeg2Synth!: () => void;
    const seg2SynthGate = new Promise<void>((r) => {
      releaseSeg2Synth = r;
    });

    const result = await runSentencePlaybackPipeline<string>({
      segments: sampleSegments,
      preferMascot: true,
      isCancelled: () => false,
      synthesizeMascot: async (seg) => {
        mascotCalls.push(seg.index);
        timeline.push(`mascot_start_${seg.index}`);
        if (seg.index === 1) {
          await seg2SynthGate;
          throw new Error("MCP request timeout (9s)");
        }
        return { buffer: `mascot_${seg.index}`, envelope: [0.5], durationMs: 300 };
      },
      synthesizeChibi: async (seg) => {
        chibiCalls.push(seg.index);
        timeline.push(`chibi_synth_${seg.index}`);
        return { buffer: `chibi_${seg.index}`, envelope: [0.4], durationMs: 250 };
      },
      onSegmentStart: (seg) => {
        emotionsPlayed.push(seg.emotion);
        timeline.push(`emotion_${seg.index}_${seg.emotion}`);
      },
      playSegment: async (prepared, isFirstAudio) => {
        timeline.push(`play_${prepared.segment.index}_${prepared.buffer}_first=${isFirstAudio}`);
        if (prepared.segment.index === 0) {
          // 1文目の再生開始時点で2文目の先読み合成が既に走っていること（TTFA短縮＋深さ1先読み）
          expect(mascotCalls).toContain(1);
          releaseSeg2Synth();
        }
      },
    });

    expect(result.cancelled).toBe(false);
    expect(result.allFailedError).toBeNull();
    expect(result.playedCount).toBe(3);
    expect(result.totalDurationMs).toBe(850);
    // 1文目・3文目は実声、2文目だけ chibi-tts へ部分フォールバック
    expect(mascotCalls).toEqual([0, 1, 2]);
    expect(chibiCalls).toEqual([1]);
    expect(emotionsPlayed).toEqual(["neutral", "happy", "serious"]);
    expect(timeline[0]).toBe("mascot_start_0");
    expect(timeline[1]).toBe("mascot_start_1");
    expect(timeline[2]).toBe("emotion_0_neutral");
    expect(timeline[3]).toBe("play_0_mascot_0_first=true");

    const reason = formatPartialFallbackReason(sampleSegments.length, result.fallbackNotes);
    expect(reason).toContain("全3文中 1文をchibi-tts代替");
    expect(reason).toContain("#2 代替:タイムアウト");
  });

  it("cancels immediately during 1st sentence playback and never plays remaining prefetched sentences", async () => {
    let cancelled = false;
    const played: number[] = [];

    const result = await runSentencePlaybackPipeline<string>({
      segments: sampleSegments,
      preferMascot: false,
      isCancelled: () => cancelled,
      synthesizeChibi: async (seg) => ({
        buffer: `chibi_${seg.index}`,
        envelope: [0.3],
        durationMs: 200,
      }),
      playSegment: async (prepared) => {
        played.push(prepared.segment.index);
        if (prepared.segment.index === 0) {
          cancelled = true;
        }
      },
    });

    expect(result.cancelled).toBe(true);
    expect(played).toEqual([0]);
  });

  it("classifies segment failure reasons accurately without mislabeling non-timeout errors", () => {
    expect(summarizeSegmentError(new Error("MCP request timeout (9s)"))).toBe("タイムアウト");
    expect(summarizeSegmentError(new Error("operation timed out"))).toBe("タイムアウト");
    expect(summarizeSegmentError(new Error("tcp connect refused"))).toBe("接続断");
    expect(summarizeSegmentError(new Error("HTTP 401 Unauthorized"))).toBe("認証エラー");
    expect(summarizeSegmentError(new Error("render_speech レート上限超過"))).toBe("レート上限");
    expect(summarizeSegmentError(new Error("VOICEVOX engine synthesis failed"))).toBe(
      "VOICEVOX engine synthesis failed",
    );
  });
});

describe("Issue #10 resident bust display & safe background cutout", () => {
  function makeSolidRgba(w: number, h: number, r: number, g: number, b: number, a = 255): Uint8ClampedArray {
    const buf = new Uint8ClampedArray(w * h * 4);
    for (let i = 0; i < w * h; i += 1) {
      buf[i * 4] = r;
      buf[i * 4 + 1] = g;
      buf[i * 4 + 2] = b;
      buf[i * 4 + 3] = a;
    }
    return buf;
  }

  function fillRect(
    buf: Uint8ClampedArray,
    w: number,
    x0: number,
    y0: number,
    x1: number,
    y1: number,
    r: number,
    g: number,
    b: number,
    a = 255,
  ): void {
    for (let y = y0; y < y1; y += 1) {
      for (let x = x0; x < x1; x += 1) {
        const off = (y * w + x) * 4;
        buf[off] = r;
        buf[off + 1] = g;
        buf[off + 2] = b;
        buf[off + 3] = a;
      }
    }
  }

  it("keeps native transparent PNGs untouched without mutating pixels", () => {
    const w = 32;
    const h = 32;
    const buf = makeSolidRgba(w, h, 0, 0, 0, 0);
    fillRect(buf, w, 8, 6, 24, 32, 80, 120, 200, 255);
    const snapshot = new Uint8ClampedArray(buf);

    const res = processAvatarRgbaCutout(buf, w, h);
    expect(res.status).toBe("native_transparent");
    expect(buf).toEqual(snapshot);
  });

  it("cuts out uniform white exterior while preserving enclosed white shirt/eyes inside dark outline", () => {
    const w = 40;
    const h = 40;
    // 白背景のキャラ（外周白、濃い輪郭で囲まれた体、その内側に白いシャツ領域）
    const buf = makeSolidRgba(w, h, 255, 255, 255, 255);
    fillRect(buf, w, 10, 8, 30, 40, 30, 42, 70, 255); // 紺ジャケット＆濃い輪郭
    fillRect(buf, w, 16, 22, 24, 36, 255, 255, 255, 255); // 内側の白いシャツ襟

    const res = processAvatarRgbaCutout(buf, w, h);
    expect(res.status).toBe("cutout_applied");
    // 外周の白背景は透過化されている
    expect(buf[3]).toBe(0); // (0, 0)
    expect(buf[(5 * w + 38) * 4 + 3]).toBe(0);
    // 輪郭内の紺色と内側の白いシャツは不透明のまま保護される
    expect(buf[(12 * w + 20) * 4 + 3]).toBe(255);
    expect(buf[(28 * w + 20) * 4 + 3]).toBe(255);
  });

  it("rejects over-transparent flood fill (>85%, e.g. silver hair/white outfit leak) and complex photos safely", () => {
    const w = 40;
    const h = 40;
    // ほぼ全体が白に溶けてしまう極端ケース（透過率 > 85%）
    const leaky = makeSolidRgba(w, h, 255, 255, 255, 255);
    fillRect(leaky, w, 18, 18, 22, 22, 40, 40, 40, 255);
    const leakyBefore = new Uint8ClampedArray(leaky);
    const resLeaky = processAvatarRgbaCutout(leaky, w, h);
    expect(resLeaky.status).toBe("unsuitable_opaque");
    expect(leaky).toEqual(leakyBefore);

    // 外周がランダムな複雑写真背景
    const photo = new Uint8ClampedArray(w * h * 4);
    for (let i = 0; i < w * h; i += 1) {
      photo[i * 4] = (i * 53) % 256;
      photo[i * 4 + 1] = (i * 97) % 256;
      photo[i * 4 + 2] = (i * 131) % 256;
      photo[i * 4 + 3] = 255;
    }
    const resPhoto = processAvatarRgbaCutout(photo, w, h);
    expect(resPhoto.status).toBe("unsuitable_opaque");
  });

  it("preserves per-participant display_mode across auto presets and falls back safely for non-sprite/unsuitable casts", () => {
    const duo = [
      { participant_id: "p_mio", display_name: "ミオ" },
      { participant_id: "p_lucky", display_name: "ラッキー" },
    ];
    // 自動配置プリセット（auto_even）のままでも保存済み display_mode は引き継がれる
    const resolved = resolveCastPlacements(duo, {
      layout_preset: "auto_even",
      cast_placements: [
        {
          participant_id: "old_lucky_id",
          display_name_hint: "ラッキー",
          x_pct: 0.7,
          y_pct: 0.9,
          scale: 1.0,
          z_index: 2,
          display_mode: "circle",
        },
      ],
    });
    expect(resolved[0].display_mode).toBe("auto");
    expect(resolved[1].display_mode).toBe("circle");

    expect(normalizeCastDisplayMode("BUST")).toBe("bust");
    expect(normalizeCastDisplayMode("unknown")).toBe("auto");
    // 立ち絵あり→auto/bustでbust、circleでcircle、切り抜き不適合時は安全にcircle
    expect(resolveEffectiveCastDisplayMode("auto", true, false)).toBe("bust");
    expect(resolveEffectiveCastDisplayMode("bust", true, false)).toBe("bust");
    expect(resolveEffectiveCastDisplayMode("circle", true, false)).toBe("circle");
    expect(resolveEffectiveCastDisplayMode("auto", true, true)).toBe("circle");
    // 立ち絵なし（デモ等）は常にcircle
    expect(resolveEffectiveCastDisplayMode("bust", false, false)).toBe("circle");
    expect(resolveEffectiveCastDisplayMode("auto", false, false)).toBe("circle");
  });
});

describe("Issue #8 observation diary helpers (date presets, retract guard, summary)", () => {
  it("computes local date ranges for all/today/7d/30d presets accurately", () => {
    const fixedNow = new Date(2026, 11, 25, 12, 0, 0); // 2026-12-25
    expect(computeDiaryDateRange("all", fixedNow)).toEqual({ dateFrom: "", dateTo: "" });
    expect(computeDiaryDateRange("today", fixedNow)).toEqual({
      dateFrom: "2026-12-25",
      dateTo: "2026-12-25",
    });
    expect(computeDiaryDateRange("7d", fixedNow)).toEqual({
      dateFrom: "2026-12-19",
      dateTo: "2026-12-25",
    });
    expect(computeDiaryDateRange("30d", fixedNow)).toEqual({
      dateFrom: "2026-11-26",
      dateTo: "2026-12-25",
    });
  });

  it("allows retract button ONLY for own un-retracted local posts in mine mode", () => {
    const ownLocal = { speaker: "p_mio", retracted: false, can_retract_from_ui: true };
    const ownRetracted = { speaker: "p_mio", retracted: true, can_retract_from_ui: false };
    const otherLocal = { speaker: "p_yamato", retracted: false, can_retract_from_ui: true };
    const externalMascot = { speaker: "m_lucky", retracted: false, can_retract_from_ui: false };

    expect(canRetractDiaryItem(ownLocal, "mine", "p_mio")).toBe(true);
    expect(canRetractDiaryItem(ownLocal, "all", "p_mio")).toBe(false);
    expect(canRetractDiaryItem(ownRetracted, "mine", "p_mio")).toBe(false);
    expect(canRetractDiaryItem(otherLocal, "mine", "p_mio")).toBe(false);
    expect(canRetractDiaryItem(externalMascot, "mine", "m_lucky")).toBe(false);
  });

  it("formats diary summary accurately with retracted visibility state", () => {
    const hidden = formatDiarySummaryText(
      { total_matched: 5, total_active: 5, total_retracted: 2, scanned_threads: 3 },
      false,
    );
    expect(hidden).toContain("該当 5件");
    expect(hidden).toContain("撤回済 2件は非表示");

    const shown = formatDiarySummaryText(
      { total_matched: 7, total_active: 5, total_retracted: 2, scanned_threads: 3 },
      true,
    );
    expect(shown).toContain("うち撤回済 2件表示中");
  });
});

describe("Issue #12 release mode cleanup (--demo toggle, human host composer, thread meta)", () => {
  it("hides demo/dev controls in normal mode and enables them only when demoMode=true", () => {
    const normal = resolveComposerUiConfig(false);
    expect(normal.showSpeakerSelect).toBe(false);
    expect(normal.showHumanBadge).toBe(true);
    expect(normal.showDevSubRow).toBe(false);
    expect(normal.placeholder).toContain("AIの自動返信は行いません");
    expect(normal.submitLabel).toBe("コメントを記録");

    const demo = resolveComposerUiConfig(true);
    expect(demo.showSpeakerSelect).toBe(true);
    expect(demo.showHumanBadge).toBe(false);
    expect(demo.showDevSubRow).toBe(true);
    expect(demo.submitLabel).toBe("投稿＆読み上げ");
  });

  it("excludes external AI/mascot participants from manual composer to prevent impersonation", () => {
    const participants: any[] = [
      { participant_id: "p_mio", client_kind: "local_demo", permissions: { can_post: true } },
      { participant_id: "m_lucky", client_kind: "mascot", permissions: { can_post: true } },
      { participant_id: "p_agent", client_kind: "agent", permissions: { can_post: true } },
    ];
    const allowed = filterManualComposerParticipants(participants);
    expect(allowed.map((p) => p.participant_id)).toEqual(["p_mio"]);
    expect(HUMAN_HOST_PARTICIPANT_ID).toBe("p_human");
    expect(HUMAN_HOST_DISPLAY_NAME).toBe("あなた");
  });

  it("formats thread meta concisely and moves internal IDs to tooltip", () => {
    const meta = resolveThreadMetaDisplay("conv_20261225_001", 12, 4);
    expect(meta.text).toBe("レス 12 件");
    expect(meta.text).not.toContain("conv_20261225_001");
    expect(meta.tooltip).toContain("conv_20261225_001");
    expect(meta.tooltip).toContain("presence記録 4 件");
  });
});

describe("Issue #14 local auto-discovery MCP bridge setup snippets (token-free)", () => {
  it("builds Codex / Claude Code registration, launch, and join snippets without any auth token", () => {
    const bridgePath = "E:\\Project\\DesktopGadgets\\AIonStage\\target\\debug\\ai-on-stage-bridge.exe";
    const codexReg = buildCodexRegisterCommand(bridgePath);
    const codexLaunch = buildCodexLaunchCommand();
    const claudeReg = buildClaudeRegisterCommand(bridgePath);
    const joinPrompt = buildBridgeJoinPrompt("Codex");

    expect(codexReg).toContain("codex mcp add ai-on-stage -- ");
    expect(codexReg).toContain("ai-on-stage-bridge.exe");
    expect(codexLaunch).toBe("codex -c mcp_servers.ai-on-stage.enabled=true");
    expect(claudeReg).toContain("claude mcp add --transport stdio ai-on-stage -- ");
    expect(joinPrompt).toContain("board_join");
    expect(joinPrompt).toContain('display_name: "Codex"');

    // トークンや認証ヘッダが一切混入しないこと
    for (const text of [codexReg, codexLaunch, claudeReg, joinPrompt]) {
      expect(text).not.toContain("Bearer");
      expect(text).not.toContain("AI_ON_STAGE_TOKEN");
      expect(text).not.toContain("Authorization");
    }
  });
});

describe("Issue #15 board_leave rejoin approval banner cooldown", () => {
  it("suppresses approval banner spam across leave->rejoin (new participant_id, same display_name) for 60s", () => {
    const map = new Map<string, number>();
    const t0 = 1_000_000;
    recordApprovalDismissal(map, "p_old_1", "Codex", t0, 60_000);

    // 同一 participant_id は 60 秒間抑止
    expect(isApprovalDismissed(map, "p_old_1", "Codex", t0 + 10_000)).toBe(true);
    // 退出→再 board_join で別 participant_id になっても、同名（大文字小文字・#2 差異含む）なら 60 秒間抑止
    expect(isApprovalDismissed(map, "p_new_2", "codex #2", t0 + 30_000)).toBe(true);
    expect(normalizeApprovalNameKey("  Codex #2 ")).toBe("name:codex");
    // 別名の参加者は抑止されない
    expect(isApprovalDismissed(map, "p_other", "Claude", t0 + 10_000)).toBe(false);
    // 60 秒経過後は解除
    expect(isApprovalDismissed(map, "p_new_2", "Codex", t0 + 60_001)).toBe(false);
  });
});

describe("Issue #16 Phase 1 helpers (5-state avatar visuals, 1-action thread start, max rounds 20/50, join presets)", () => {
  it("resolves all 5 avatar visual states with proper precedence", () => {
    expect(
      resolveParticipantVisualState({
        isSpeaking: true,
        isWaitingReply: true,
        presence: "offline",
        clientKind: "agent",
        canPost: false,
        leaseReleased: true,
      }),
    ).toBe("speaking");

    expect(
      resolveParticipantVisualState({
        isSpeaking: false,
        isWaitingReply: true,
        presence: "online",
        clientKind: "agent",
        canPost: true,
        leaseReleased: false,
      }),
    ).toBe("waiting_reply");

    expect(
      resolveParticipantVisualState({
        isSpeaking: false,
        isWaitingReply: false,
        presence: "offline",
        clientKind: "agent",
        canPost: true,
        leaseReleased: false,
      }),
    ).toBe("offline");

    // 承認待ち（参照のみ）と単体復帰中は spectating
    expect(
      resolveParticipantVisualState({
        isSpeaking: false,
        isWaitingReply: false,
        presence: "online",
        clientKind: "agent",
        canPost: false,
        leaseReleased: false,
      }),
    ).toBe("spectating");

    expect(
      resolveParticipantVisualState({
        isSpeaking: false,
        isWaitingReply: false,
        presence: "online",
        clientKind: "mascot",
        canPost: true,
        leaseReleased: true,
      }),
    ).toBe("spectating");

    // オンライン待機中
    expect(
      resolveParticipantVisualState({
        isSpeaking: false,
        isWaitingReply: false,
        presence: "online",
        clientKind: "agent",
        canPost: true,
        leaseReleased: false,
      }),
    ).toBe("online");
  });

  it("switches create-thread primary button between start-immediately and wait-for-participants", () => {
    const mk = (id: string, canPost: boolean, canRelay: boolean, presence: "online" | "offline") => ({
      participant_id: id,
      display_name: id,
      client_kind: "agent" as const,
      permissions: { can_read: true, can_post: canPost, can_relay: canRelay, tts_enabled: true },
      presence,
      manifest: {
        avatar_label: id,
        accent_color: "#38bdf8",
        voice_id: "mio",
        voice_engine: "chibi-tts",
        role_tagline: "",
        emotions: [],
      },
      last_seen_at: "",
    });

    const empty = resolveCreateThreadActionState([]);
    expect(empty.canStartRelay).toBe(false);
    expect(empty.primaryLabel).toBe("＋ スレッド作成（参加待ち）");
    expect(empty.missingCount).toBe(2);

    // 1名はオンライン・1名はオフライン → まだ1名不足
    const oneReady = resolveCreateThreadActionState([
      mk("p1", true, true, "online"),
      mk("p2", true, true, "offline"),
      mk("p3", false, false, "online"),
    ]);
    expect(oneReady.canStartRelay).toBe(false);
    expect(oneReady.missingCount).toBe(1);
    expect(oneReady.hint).toContain("あと 1 名");

    // 2名オンライン・投稿＆リレー許可 → 即開始モード
    const ready = resolveCreateThreadActionState([
      mk("p1", true, true, "online"),
      mk("p2", true, true, "online"),
    ]);
    expect(ready.canStartRelay).toBe(true);
    expect(ready.primaryLabel).toBe("▶ 会話を始める");
    expect(ready.hint).toBeNull();
  });

  it("clamps relay max rounds to 1..50 with default 20 and builds full/observer join presets", () => {
    expect(DEFAULT_RELAY_MAX_ROUNDS).toBe(20);
    expect(MAX_RELAY_MAX_ROUNDS).toBe(50);
    expect(clampRelayMaxRounds("")).toBe(20);
    expect(clampRelayMaxRounds(NaN)).toBe(20);
    expect(clampRelayMaxRounds(0)).toBe(20);
    expect(clampRelayMaxRounds(1)).toBe(1);
    expect(clampRelayMaxRounds(35)).toBe(35);
    expect(clampRelayMaxRounds(999)).toBe(50);

    expect(buildJoinPresetPermissions("full")).toEqual({
      can_read: true,
      can_post: true,
      can_relay: true,
      tts_enabled: true,
    });
    expect(buildJoinPresetPermissions("observer")).toEqual({
      can_read: true,
      can_post: false,
      can_relay: false,
      tts_enabled: true,
    });
  });
});

describe("Issue #21 default avatars A/B & voice wave", () => {
  it("resolves human to A (cyan), AI without image to B (purple), and never overrides custom sprites", () => {
    const human = resolveDefaultAvatar({ participant_id: "p_human", client_kind: "human" }, null);
    expect(human).toEqual({
      kind: "human",
      src: DEFAULT_HUMAN_AVATAR_URL,
      accentColor: DEFAULT_HUMAN_ACCENT,
      waveColor: "#38bdf8",
    });

    const ai = resolveDefaultAvatar({ participant_id: "p_codex", client_kind: "agent" }, null);
    expect(ai).toEqual({
      kind: "ai",
      src: DEFAULT_AI_AVATAR_URL,
      accentColor: DEFAULT_AI_ACCENT,
      waveColor: "#a78bfa",
    });

    // 自分の絵を持っている参加者は既定アバターで上書きしない
    expect(
      resolveDefaultAvatar(
        { participant_id: "p_muse", client_kind: "mascot" },
        "data:image/png;base64,AAAA",
      ),
    ).toBeNull();
  });

  it("computes quiet wave heights when idle and dynamic center-peaked heights when speaking", () => {
    const idle = computeVoiceWaveHeights(0.8, false);
    expect(idle).toHaveLength(7);
    expect(idle.every((v) => v === 0.22)).toBe(true);

    const speaking = computeVoiceWaveHeights(0.9, true);
    expect(speaking).toHaveLength(7);
    expect(speaking[3]).toBeGreaterThan(speaking[0]);
    expect(speaking[3]).toBeGreaterThan(0.85);
  });

  it("maps 6 emotions to color, orbit speed, and transient badge symbol while keeping base A/B neutral colors", () => {
    const humanNeutral = resolveDefaultAvatarEmotionEffect("human", "neutral");
    expect(humanNeutral.accentColor).toBe(DEFAULT_HUMAN_ACCENT);
    expect(humanNeutral.badgeSymbol).toBeNull();

    const aiNeutral = resolveDefaultAvatarEmotionEffect("ai", "unknown_tag");
    expect(aiNeutral.emotion).toBe("neutral");
    expect(aiNeutral.accentColor).toBe(DEFAULT_AI_ACCENT);
    expect(aiNeutral.badgeSymbol).toBeNull();

    const happy = resolveDefaultAvatarEmotionEffect("ai", "happy");
    expect(happy.badgeSymbol).toBe("♪");
    expect(happy.orbitDurationSec).toBeLessThan(aiNeutral.orbitDurationSec);

    const surprised = resolveDefaultAvatarEmotionEffect("human", "surprised");
    expect(surprised.badgeSymbol).toBe("!!");
    expect(surprised.orbitDurationSec).toBeLessThan(happy.orbitDurationSec);

    const sad = resolveDefaultAvatarEmotionEffect("ai", "sad");
    expect(sad.badgeSymbol).toBe("💧");
    expect(sad.orbitDurationSec).toBeGreaterThan(aiNeutral.orbitDurationSec);

    expect(resolveDefaultAvatarEmotionEffect("human", "gentle").badgeSymbol).toBe("✦");
    expect(resolveDefaultAvatarEmotionEffect("ai", "serious").badgeSymbol).toBe("…");
  });
});

describe("normalizeDispatchSegments (pushed_audio)", () => {
  it("preserves audio_base64 on pushed_audio segments", () => {
    const normalized = normalizeDispatchSegments({
      speech_id: "sp_1",
      thread_id: "t_1",
      post_id: "p_1",
      res_no: 1,
      speaker: "p_mascot",
      speaker_name: "ラッキー",
      engine: "pushed_audio",
      voice_id: "mio",
      emotion: "happy",
      text: "やっほー！",
      segments: [
        {
          index: 0,
          emotion: "happy",
          text: " やっほー！ ",
          audio_base64: "UklGRiQAAABXQVZFZm10IBAAAAABAAEA",
        },
        {
          index: 1,
          emotion: "gentle",
          text: "よろしくね",
        },
      ],
      synth_start_timeout_secs: 15,
      first_audio_timeout_secs: 30,
      playback_stall_timeout_secs: 12,
      overall_max_secs: 60,
    });
    expect(normalized).toHaveLength(2);
    expect(normalized[0].text).toBe("やっほー！");
    expect(normalized[0].audio_base64).toBe("UklGRiQAAABXQVZFZm10IBAAAAABAAEA");
    expect(normalized[1].audio_base64).toBeUndefined();
  });
});

describe("Issue #57 Venue Lobby helpers and arrival FX guard", () => {
  it("classifies and sorts threads for lobby cards: running -> stopped -> open -> closed", () => {
    const base = {
      mode: "moderated",
      topic: "t",
      max_rounds: 20,
      post_count: 2,
      completed_rounds: 1,
      running: false,
      member_count: 2,
    };
    const closed = {
      ...base,
      thread_id: "t_closed",
      title: "閉会済",
      stop_reason: "moderator_closed",
      created_at: "2026-12-30T16:50:00+09:00",
    };
    const open = {
      ...base,
      thread_id: "t_open",
      title: "待機中",
      stop_reason: null,
      created_at: "2026-12-30T16:40:00+09:00",
    };
    const stopped = {
      ...base,
      thread_id: "t_stopped",
      title: "停止中",
      stop_reason: "human_stop",
      created_at: "2026-12-30T16:30:00+09:00",
    };
    const running = {
      ...base,
      thread_id: "t_running",
      title: "進行中",
      stop_reason: null,
      created_at: "2026-12-30T16:20:00+09:00",
    };

    expect(resolveLobbyThreadStatus(running, "t_running", true).kind).toBe("running");
    expect(resolveLobbyThreadStatus(stopped, "t_running", true).kind).toBe("stopped");
    expect(resolveLobbyThreadStatus(open, "t_running", true).kind).toBe("open");
    expect(resolveLobbyThreadStatus(closed, "t_running", true).kind).toBe("closed");

    const sorted = sortThreadsForLobby([closed, open, stopped, running], "t_running", true);
    expect(sorted.map((t) => t.thread_id)).toEqual([
      "t_running",
      "t_stopped",
      "t_open",
      "t_closed",
    ]);
  });

  it("blocks arrival FX when participant is not visible on the current stage (prevents empty-fire on closed threads)", () => {
    // 閉会済み過去スレッド閲覧中の入室は舞台非表示のため演出を発火しない
    expect(
      shouldTriggerArrivalFxOnCurrentStage({
        isPendingPushDnd: false,
        clientKind: "mascot",
        isOnCurrentStage: false,
        alreadyPlayed: false,
        isNewlyJoined: true,
        canPost: true,
        hasActiveDropSummon: false,
      }),
    ).toBe(false);

    // ロビーまたは登壇中スレッドに表示される場合は発火する
    expect(
      shouldTriggerArrivalFxOnCurrentStage({
        isPendingPushDnd: false,
        clientKind: "mascot",
        isOnCurrentStage: true,
        alreadyPlayed: false,
        isNewlyJoined: false,
        canPost: true,
        hasActiveDropSummon: false,
      }),
    ).toBe(true);

    // 既に再生済みまたは D&D 召喚中は二重発火しない
    expect(
      shouldTriggerArrivalFxOnCurrentStage({
        isPendingPushDnd: false,
        clientKind: "agent",
        isOnCurrentStage: true,
        alreadyPlayed: true,
        isNewlyJoined: true,
        canPost: true,
        hasActiveDropSummon: false,
      }),
    ).toBe(false);
    expect(
      shouldTriggerArrivalFxOnCurrentStage({
        isPendingPushDnd: false,
        clientKind: "mascot",
        isOnCurrentStage: true,
        alreadyPlayed: false,
        isNewlyJoined: true,
        canPost: true,
        hasActiveDropSummon: true,
      }),
    ).toBe(false);
  });

  it("groups duplicate session participant_ids by display_name for diary viewer filter", () => {
    const grouped = groupDiaryParticipantsByName([
      {
        participant_id: "p_lucky_1",
        display_name: "ラッキー",
        active_post_count: 11,
        retracted_post_count: 1,
        can_retract_from_ui: false,
      },
      {
        participant_id: "p_lucky_2",
        display_name: "ラッキー",
        active_post_count: 10,
        retracted_post_count: 0,
        can_retract_from_ui: false,
      },
      {
        participant_id: "p_human",
        display_name: "あなた",
        active_post_count: 18,
        retracted_post_count: 0,
        can_retract_from_ui: true,
      },
      {
        participant_id: "p_megane_1",
        display_name: "メガネ秘書",
        active_post_count: 9,
        retracted_post_count: 0,
        can_retract_from_ui: false,
      },
    ]);
    expect(grouped).toEqual([
      { display_name: "ラッキー", active_count: 21, retracted_count: 1, total_count: 22 },
      { display_name: "あなた", active_count: 18, retracted_count: 0, total_count: 18 },
      { display_name: "メガネ秘書", active_count: 9, retracted_count: 0, total_count: 9 },
    ]);
  });
});
