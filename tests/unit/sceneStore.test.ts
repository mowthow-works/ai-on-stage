import { beforeEach, describe, expect, it } from "vitest";
import {
  buildServerSceneFromPatch,
  clearPersonalScene,
  dismissServerSceneRevision,
  hasNewerServerScene,
  loadPersonalScene,
  resolveEffectiveWebScene,
  savePersonalScene,
  validateVideoMeta,
  WEB_DEFAULT_LOBBY_SCENE,
  WEB_DEFAULT_SCENE,
} from "../../ui/web/sceneStore";

function createMemoryStorage() {
  const map = new Map<string, string>();
  return {
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => { map.set(k, v); },
    removeItem: (k: string) => { map.delete(k); },
    clear: () => { map.clear(); },
  };
}

describe("web sceneStore", () => {
  beforeEach(() => {
    (globalThis as unknown as { window: { localStorage: ReturnType<typeof createMemoryStorage> } }).window = {
      localStorage: createMemoryStorage(),
    };
  });

  it("isolates personal scenes across venues, events, participants, lobby, and threads", () => {
    const scopeA = { venueId: "v1", eventId: "ev1", participantId: "p1" };
    const scopeOtherVenue = { venueId: "v2", eventId: "ev1", participantId: "p1" };
    const scopeOtherUser = { venueId: "v1", eventId: "ev1", participantId: "p2" };
    const scopeOtherEvent = { venueId: "v1", eventId: "ev2", participantId: "p1" };

    savePersonalScene(
      scopeA,
      "t1",
      { ...WEB_DEFAULT_SCENE, background_id: "preset_warm_lounge", blur_override: "strong" },
      1,
    );
    savePersonalScene(
      scopeA,
      "",
      { ...WEB_DEFAULT_LOBBY_SCENE, dim_override: "light" },
      0,
    );

    const t1 = loadPersonalScene(scopeA, "t1");
    expect(t1?.scene.background_id).toBe("preset_warm_lounge");
    expect(t1?.scene.blur_override).toBe("strong");
    expect(loadPersonalScene(scopeA, "t2")).toBeNull();
    expect(loadPersonalScene(scopeA, "")?.scene.dim_override).toBe("light");
    expect(loadPersonalScene(scopeOtherVenue, "t1")).toBeNull();
    expect(loadPersonalScene(scopeOtherUser, "t1")).toBeNull();
    expect(loadPersonalScene(scopeOtherEvent, "t1")).toBeNull();

    clearPersonalScene(scopeA, "t1");
    expect(loadPersonalScene(scopeA, "t1")).toBeNull();
    expect(loadPersonalScene(scopeA, "")?.scene.dim_override).toBe("light");
  });

  it("persists dismissed_revision so dismissed notifications do not reappear until a newer revision", () => {
    const scope = { venueId: "v1", eventId: "ev1", participantId: "p1" };
    savePersonalScene(scope, "t1", { ...WEB_DEFAULT_SCENE, blur_override: "light" }, 1);
    expect(hasNewerServerScene(loadPersonalScene(scope, "t1"), 2)).toBe(true);

    dismissServerSceneRevision(scope, "t1", 2);
    expect(hasNewerServerScene(loadPersonalScene(scope, "t1"), 2)).toBe(false);
    expect(hasNewerServerScene(loadPersonalScene(scope, "t1"), 3)).toBe(true);
  });

  it("prioritizes personal override > creator initial scene > default, and keeps log open state ephemeral", () => {
    const serverScene = {
      background_kind: "preset" as const,
      background_id: "preset_daylight_sky",
      blur_override: "light" as const,
    };

    const fromCreatorDesktop = resolveEffectiveWebScene({
      personal: null,
      serverScene,
      isLobby: false,
      isCompactViewport: false,
    });
    expect(fromCreatorDesktop.source).toBe("creator");
    expect(fromCreatorDesktop.scene.background_id).toBe("preset_daylight_sky");
    expect(fromCreatorDesktop.scene.log_layout.open).toBe(true);

    const fromCreatorCompact = resolveEffectiveWebScene({
      personal: null,
      serverScene,
      isLobby: false,
      isCompactViewport: true,
    });
    expect(fromCreatorCompact.scene.log_layout.open).toBe(false);

    // Explicit currentLogOpen preserves user's viewing state across SSE updates.
    const keepOpen = resolveEffectiveWebScene({
      personal: null,
      serverScene,
      isLobby: false,
      isCompactViewport: true,
      currentLogOpen: true,
    });
    expect(keepOpen.scene.log_layout.open).toBe(true);
  });

  it("builds server scene from shared diff only and never publishes log_layout or device-local media", () => {
    const logOnly = buildServerSceneFromPatch(
      { background_kind: "preset", background_id: "preset_warm_lounge" },
      { log_layout: { ...WEB_DEFAULT_SCENE.log_layout, mode: "dock_left" } },
    );
    expect(logOnly.hasSharedChanges).toBe(false);

    const diffOnly = buildServerSceneFromPatch(
      { background_kind: "preset", background_id: "preset_warm_lounge", dim_override: "light" },
      { blur_override: "strong" },
    );
    expect(diffOnly.hasSharedChanges).toBe(true);
    expect(diffOnly.usedPresetFallback).toBe(false);
    expect(diffOnly.payload.background_id).toBe("preset_warm_lounge");
    expect(diffOnly.payload.dim_override).toBe("light");
    expect(diffOnly.payload.blur_override).toBe("strong");

    const userMedia = buildServerSceneFromPatch(
      { background_kind: "preset", background_id: "preset_warm_lounge" },
      { background_kind: "user", background_id: "web_img_abc" },
      "preset_stage_dark",
    );
    expect(userMedia.hasSharedChanges).toBe(true);
    expect(userMedia.usedPresetFallback).toBe(true);
    expect(userMedia.payload.background_kind).toBe("preset");
    expect(userMedia.payload.background_id).toBe("preset_warm_lounge");
  });

  it("validates video metadata including portrait FHD (1080x1920) and rejects invalid dimensions", () => {
    expect(() => validateVideoMeta({ width: 1920, height: 1080, duration_ms: 30_000 })).not.toThrow();
    expect(() => validateVideoMeta({ width: 1080, height: 1920, duration_ms: 60_000 })).not.toThrow();
    expect(() => validateVideoMeta({ width: 0, height: 1080, duration_ms: 10_000 })).toThrow();
    expect(() => validateVideoMeta({ width: 2560, height: 1440, duration_ms: 10_000 })).toThrow();
    expect(() => validateVideoMeta({ width: 1920, height: 1080, duration_ms: 61_000 })).toThrow();
  });
});
