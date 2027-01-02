import { afterEach, describe, expect, it, vi } from "vitest";
import type { Session, Snapshot, StagePost } from "../../ui/web/transport";

class FakeBufferSource {
  buffer: AudioBuffer | null = null;
  onended: (() => void) | null = null;
  startedAt: number | null = null;
  startedOffset: number | null = null;
  stopped = false;
  connect() {}
  disconnect() {}
  start(when = 0, offset = 0) {
    this.startedAt = when;
    this.startedOffset = offset;
  }
  stop() {
    this.stopped = true;
  }
}

class FakeAudioContext {
  state: AudioContextState = "running";
  private readonly originMs = Date.now();
  destination = {};
  onstatechange: (() => void) | null = null;
  createdSources: FakeBufferSource[] = [];

  get currentTime() {
    return 10 + (Date.now() - this.originMs) / 1000;
  }

  async resume() {
    this.state = "running";
  }
  createGain() {
    return { gain: { value: 1 }, context: this, connect() {} };
  }
  createMediaStreamDestination() {
    return { stream: {} };
  }
  createBufferSource() {
    const src = new FakeBufferSource();
    this.createdSources.push(src);
    return src;
  }
  async decodeAudioData(buf: ArrayBuffer): Promise<AudioBuffer> {
    const view = new Uint8Array(buf);
    const duration = view.length >= 16 ? 0.05 : 0.05;
    const pcm = new Float32Array(400).fill(0.25);
    return {
      duration,
      sampleRate: 8000,
      length: 400,
      numberOfChannels: 1,
      getChannelData: () => pcm,
    } as unknown as AudioBuffer;
  }
}

function makePost(post_id: string, res_no: number, body: string): StagePost {
  return {
    post_id,
    res_no,
    participant_id: "ai1",
    display_name: "AI",
    body,
    speech_text: body,
    created_at: 1000 + res_no,
    withdrawn: false,
  };
}

describe("web/media scheduleChain", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.resetModules();
  });

  it("aborts a stalled second segment of post A on deadline and proceeds to play ready post B", async () => {
    const fakeCtx = new FakeAudioContext();
    let abortedClipA = false;
    const origFetch = globalThis.fetch;
    const origAudioContext = globalThis.AudioContext;
    const origWindow = (globalThis as Record<string, unknown>).window;
    const origSessionStorage = (globalThis as Record<string, unknown>).sessionStorage;
    const origRaf = globalThis.requestAnimationFrame;

    const storage = new Map<string, string>();
    (globalThis as Record<string, unknown>).sessionStorage = {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => void storage.set(k, v),
    };
    (globalThis as Record<string, unknown>).window = {
      setTimeout: globalThis.setTimeout.bind(globalThis),
      clearTimeout: globalThis.clearTimeout.bind(globalThis),
    };
    globalThis.requestAnimationFrame = (() => 0) as typeof requestAnimationFrame;
    (globalThis as Record<string, unknown>).AudioContext = function AudioContext() {
      return fakeCtx;
    };

    const seg1Bytes = new Uint8Array(16).fill(1);
    const clipBBytes = new Uint8Array(16).fill(2);

    globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith("/media/clip-a")) {
        const signal = init?.signal;
        let sentFirst = false;
        const body = {
          getReader() {
            return {
              read() {
                if (!sentFirst) {
                  sentFirst = true;
                  return Promise.resolve({ done: false, value: seg1Bytes });
                }
                // Second segment stalls indefinitely until aborted.
                return new Promise<{ done: boolean; value?: Uint8Array }>((_, reject) => {
                  signal?.addEventListener("abort", () => {
                    abortedClipA = true;
                    reject(new Error("aborted"));
                  });
                });
              },
            };
          },
        };
        return { ok: true, status: 200, body } as unknown as Response;
      }
      if (url.endsWith("/media/clip-b")) {
        let sent = false;
        const body = {
          getReader() {
            return {
              read() {
                if (!sent) {
                  sent = true;
                  return Promise.resolve({ done: false, value: clipBBytes });
                }
                return Promise.resolve({ done: true, value: undefined });
              },
            };
          },
        };
        return { ok: true, status: 200, body } as unknown as Response;
      }
      throw new Error(`unexpected fetch: ${url}`);
    }) as typeof fetch;

    try {
      const media = await import("../../ui/web/media");
      const select = { value: "original", onchange: null as (() => void) | null } as unknown as HTMLSelectElement;
      const button = {
        hidden: false,
        textContent: "",
        onclick: null as (() => Promise<void>) | null,
      } as unknown as HTMLButtonElement;
      media.bind(select, button, () => []);
      await (button.onclick as (() => Promise<void>) | null)?.();

      const now = Date.now();
      const postA = makePost("post-a", 1, "発言A");
      const postB = makePost("post-b", 2, "発言B");
      const snapshot: Snapshot = {
        members: [],
        threads: [],
        avatars: [],
        moderator_candidates: [],
        manager: false,
        venue_seq: 1,
        offset: 0,
        server_ms: now,
        stage: {
          thread_id: "t1",
          topic: "topic",
          memo: "",
          state: "running",
          archived: false,
          history_revision: 1,
          latest_res_no: 2,
          creator_id: "u1",
          moderator_id: "u1",
          participants: [],
          possible_sent: false,
          posts: [postA, postB],
        },
        playback: [
          {
            id: "clip-a",
            participant_id: "ai1",
            post_id: "post-a",
            start: now + 20,
            duration: 100,
            segments: [
              { length: 16, emotion: "neutral" },
              { length: 16, emotion: "happy" },
            ],
          },
          {
            id: "clip-b",
            participant_id: "ai1",
            post_id: "post-b",
            start: now + 150,
            duration: 50,
            segments: [{ length: 16, emotion: "neutral" }],
          },
        ],
      };
      const auth: Session = {
        event_id: "ev1",
        session_id: "s1",
        generation: 1,
        participant_id: "u1",
        admission: "full",
      };

      media.sync(snapshot, auth, "t1", 0);

      // Wait long enough for clip-a's seg2 deadline (50ms + 180ms + jitter) to expire and clip-b to schedule.
      await new Promise((r) => setTimeout(r, 450));

      expect(abortedClipA).toBe(true);
      // Even though clip-b's original scheduled end (now + 200ms) passed while waiting on clip-a seg2 (~250ms),
      // clip-b is deferred to a playable audio clock time instead of being dropped.
      expect(fakeCtx.createdSources.length).toBe(2);
      expect(fakeCtx.createdSources[0].startedAt).not.toBeNull();
      expect(fakeCtx.createdSources[1].startedAt).not.toBeNull();
      expect(fakeCtx.createdSources[1].startedOffset).toBe(0);
      expect(fakeCtx.createdSources[1].startedAt!).toBeGreaterThanOrEqual(
        fakeCtx.createdSources[0].startedAt! + 0.05,
      );

      media.reset();
    } finally {
      globalThis.fetch = origFetch;
      globalThis.AudioContext = origAudioContext;
      globalThis.requestAnimationFrame = origRaf;
      (globalThis as Record<string, unknown>).window = origWindow;
      (globalThis as Record<string, unknown>).sessionStorage = origSessionStorage;
    }
  });
});
