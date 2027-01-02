import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  clearAllParticipantPrefsForScope,
  detectAvatarImageMime,
  getCustomAvatarUrl,
  getParticipantAudioPref,
  loadAllParticipantAudioPrefs,
  parseAvatarImageDimensions,
  revokeAllCustomAvatarUrls,
  saveCustomAvatar,
  saveParticipantAudioPref,
  syncCustomAvatarsForScope,
  validateAvatarFile,
  type ParticipantPrefScope,
} from "../../ui/web/participantPrefs";

describe("web/participantPrefs", () => {
  const store = new Map<string, string>();
  const origWindow = (globalThis as Record<string, unknown>).window;

  beforeEach(() => {
    store.clear();
    (globalThis as Record<string, unknown>).window = {
      localStorage: {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, v: string) => void store.set(k, v),
        removeItem: (k: string) => void store.delete(k),
      },
    };
  });

  afterEach(() => {
    (globalThis as Record<string, unknown>).window = origWindow;
  });

  it("isolates per-participant audio prefs by venue, event, and viewer", () => {
    const scopeA: ParticipantPrefScope = { venueId: "v1", eventId: "e1", viewerId: "u1" };
    const scopeB: ParticipantPrefScope = { venueId: "v1", eventId: "e2", viewerId: "u1" };
    const scopeC: ParticipantPrefScope = { venueId: "v1", eventId: "e1", viewerId: "u2" };

    const saved = saveParticipantAudioPref(scopeA, "ai1", { muted: true, chibiVoiceId: "yamato" });
    expect(saved.ok).toBe(true);
    expect(getParticipantAudioPref(scopeA, "ai1")).toEqual({ muted: true, chibiVoiceId: "yamato" });
    expect(getParticipantAudioPref(scopeB, "ai1")).toEqual({ muted: false, chibiVoiceId: "mio" });
    expect(getParticipantAudioPref(scopeC, "ai1")).toEqual({ muted: false, chibiVoiceId: "mio" });

    // Reverting to defaults cleans up the key.
    saveParticipantAudioPref(scopeA, "ai1", { muted: false, chibiVoiceId: "mio" });
    expect(loadAllParticipantAudioPrefs(scopeA)).toEqual({});
    expect(store.size).toBe(0);
  });

  it("falls back safely on corrupted localStorage and reports write failures", () => {
    const scope: ParticipantPrefScope = { venueId: "v1", eventId: "e1", viewerId: "u1" };
    store.set("aionstage_web_pprefs_v1:v1:e1:u1", "{not-json");
    expect(getParticipantAudioPref(scope, "ai1")).toEqual({ muted: false, chibiVoiceId: "mio" });

    (globalThis as Record<string, unknown>).window = {
      localStorage: {
        getItem: () => null,
        setItem: () => {
          throw new Error("QuotaExceededError");
        },
        removeItem: () => {},
      },
    };
    const res = saveParticipantAudioPref(scope, "ai1", { muted: true });
    expect(res.ok).toBe(false);
    expect(res.error).toBeTruthy();
  });

  it("validates image magic bytes for PNG, JPEG, and WebP and rejects spoofed bytes", () => {
    expect(
      detectAvatarImageMime(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])),
    ).toBe("image/png");
    expect(detectAvatarImageMime(new Uint8Array([0xff, 0xd8, 0xff, 0xe0]))).toBe("image/jpeg");
    expect(
      detectAvatarImageMime(
        new Uint8Array([0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x45, 0x42, 0x50]),
      ),
    ).toBe("image/webp");
    expect(detectAvatarImageMime(new Uint8Array([0x3c, 0x73, 0x76, 0x67]))).toBeNull();
  });

  it("parses PNG header dimensions and rejects >16MP images before browser decoding", async () => {
    const pngHeader = new Uint8Array(24);
    pngHeader.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
    pngHeader.set([0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52], 8);
    const dv = new DataView(pngHeader.buffer);
    dv.setUint32(16, 5000, false);
    dv.setUint32(20, 5000, false);
    expect(parseAvatarImageDimensions(pngHeader, "image/png")).toEqual({ width: 5000, height: 5000 });
    const fakeBlob = {
      size: pngHeader.byteLength,
      arrayBuffer: async () => pngHeader.buffer,
    } as unknown as Blob;
    await expect(validateAvatarFile(fakeBlob)).rejects.toThrow(/1600万画素/);
  });

  it("reports per-store status on partial failure and prevents in-flight avatar save from surviving clearAll", async () => {
    const scope: ParticipantPrefScope = { venueId: "v1", eventId: "e1", viewerId: "u1" };
    const idbRecords = new Map<string, { key: string; scopePrefix: string; targetId: string; blob: Blob }>();
    const origIndexedDb = (globalThis as Record<string, unknown>).indexedDB;
    const origIdbKeyRange = (globalThis as Record<string, unknown>).IDBKeyRange;
    const origCreateImageBitmap = (globalThis as Record<string, unknown>).createImageBitmap;
    const origCreateObjectUrl = URL.createObjectURL;
    const origRevokeObjectUrl = URL.revokeObjectURL;

    let urlSeq = 0;
    URL.createObjectURL = () => `blob:test-${++urlSeq}`;
    URL.revokeObjectURL = () => {};
    (globalThis as Record<string, unknown>).IDBKeyRange = { only: (v: string) => v };

    const installFakeIdb = (failOpen = false) => {
      (globalThis as Record<string, unknown>).indexedDB = {
        open() {
          const req: Record<string, unknown> = {};
          queueMicrotask(() => {
            if (failOpen) {
              (req.onerror as (() => void) | undefined)?.();
              return;
            }
            const db = {
              objectStoreNames: { contains: () => true },
              close() {},
              transaction() {
                const tx: Record<string, unknown> = {};
                const finish = () => queueMicrotask(() => (tx.oncomplete as (() => void) | undefined)?.());
                tx.objectStore = () => ({
                  put(rec: { key: string; scopePrefix: string; targetId: string; blob: Blob }) {
                    idbRecords.set(rec.key, rec);
                    finish();
                  },
                  delete(key: string) {
                    idbRecords.delete(key);
                  },
                  index() {
                    return {
                      getAll(prefix: string) {
                        const r: Record<string, unknown> = {};
                        queueMicrotask(() => {
                          r.result = [...idbRecords.values()].filter((x) => x.scopePrefix === prefix);
                          (r.onsuccess as (() => void) | undefined)?.();
                          finish();
                        });
                        return r;
                      },
                      getAllKeys(prefix: string) {
                        const r: Record<string, unknown> = {};
                        queueMicrotask(() => {
                          r.result = [...idbRecords.values()]
                            .filter((x) => x.scopePrefix === prefix)
                            .map((x) => x.key);
                          (r.onsuccess as (() => void) | undefined)?.();
                          finish();
                        });
                        return r;
                      },
                    };
                  },
                });
                return tx;
              },
            };
            req.result = db;
            (req.onsuccess as (() => void) | undefined)?.();
          });
          return req;
        },
      };
    };

    try {
      // 1) Partial failure: localStorage.removeItem throws while IDB succeeds -> ok=false, audioCleared=false, avatarsCleared=true.
      installFakeIdb(false);
      (globalThis as Record<string, unknown>).window = {
        localStorage: {
          getItem: (k: string) => store.get(k) ?? null,
          setItem: (k: string, v: string) => void store.set(k, v),
          removeItem: () => {
            throw new Error("storage blocked");
          },
        },
      };
      const partialAudioFail = await clearAllParticipantPrefsForScope(scope);
      expect(partialAudioFail.ok).toBe(false);
      expect(partialAudioFail.audioCleared).toBe(false);
      expect(partialAudioFail.avatarsCleared).toBe(true);

      // 2) Partial failure: localStorage succeeds while IDB fails -> ok=false, audioCleared=true, avatarsCleared=false.
      installFakeIdb(true);
      (globalThis as Record<string, unknown>).window = {
        localStorage: {
          getItem: (k: string) => store.get(k) ?? null,
          setItem: (k: string, v: string) => void store.set(k, v),
          removeItem: (k: string) => void store.delete(k),
        },
      };
      saveParticipantAudioPref(scope, "ai1", { muted: true });
      const partialIdbFail = await clearAllParticipantPrefsForScope(scope);
      expect(partialIdbFail.ok).toBe(false);
      expect(partialIdbFail.audioCleared).toBe(true);
      expect(partialIdbFail.avatarsCleared).toBe(false);
      expect(getParticipantAudioPref(scope, "ai1").muted).toBe(false);

      // 3) Race: clearAll called while saveCustomAvatar is mid-decode -> save is cancelled before put() and does NOT survive reload.
      installFakeIdb(false);
      let resolveDecode!: (bmp: { width: number; height: number; close: () => void }) => void;
      (globalThis as Record<string, unknown>).createImageBitmap = () =>
        new Promise((resolve) => {
          resolveDecode = resolve;
        });
      const validPng = new Uint8Array(24);
      validPng.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
      validPng.set([0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52], 8);
      const dv = new DataView(validPng.buffer);
      dv.setUint32(16, 64, false);
      dv.setUint32(20, 64, false);
      const fakePngBlob = {
        size: validPng.byteLength,
        arrayBuffer: async () => validPng.buffer,
      } as unknown as Blob;

      const savePromise = saveCustomAvatar(scope, "ai1", fakePngBlob);
      await new Promise((r) => setTimeout(r, 10));
      const clearPromise = clearAllParticipantPrefsForScope(scope);
      resolveDecode({ width: 64, height: 64, close: () => {} });
      const [saveRes, clearRes] = await Promise.all([savePromise, clearPromise]);
      expect(clearRes.ok).toBe(true);
      expect(saveRes.ok).toBe(false);
      expect(idbRecords.size).toBe(0);

      // Simulate reload: re-sync from IDB -> cleared avatar must NOT come back.
      revokeAllCustomAvatarUrls();
      await syncCustomAvatarsForScope(scope);
      expect(getCustomAvatarUrl("ai1")).toBeUndefined();
    } finally {
      (globalThis as Record<string, unknown>).indexedDB = origIndexedDb;
      (globalThis as Record<string, unknown>).IDBKeyRange = origIdbKeyRange;
      (globalThis as Record<string, unknown>).createImageBitmap = origCreateImageBitmap;
      URL.createObjectURL = origCreateObjectUrl;
      URL.revokeObjectURL = origRevokeObjectUrl;
    }
  });
});
