import { scope, send, type Post, type Session, type Snapshot } from "./transport";
import { computeLipSyncEnvelope } from "../src/audio/envelope";

const mode = document.querySelector<HTMLSelectElement>("#voice")!;
const enable = document.querySelector<HTMLButtonElement>("#enableVoice")!;
mode.value = sessionStorage.getItem("voice") ?? "original";
enable.hidden = mode.value === "mute";
let ctx: AudioContext | undefined, worker: Worker | undefined, current: Snapshot | undefined;
let controller = new AbortController();
const urls = new Map<string, string>();
type Clip = Snapshot["playback"][number];
const buffers = new Map<string, { cancel: AbortController; ready: Promise<AudioBuffer | null>[] }>();
const decoding = new Set<Clip>();
const scheduled = new Set<string>();
const playing = new Map<
  AudioBufferSourceNode,
  { pid: string; post: string; time: number; emotion: string; levels: number[] }
>();
let frame = 0;
let reading: Post | undefined;
const speechQueue: Post[] = [];
let speaking: AudioBufferSourceNode | undefined;
function clearAudio() {
  for (const node of playing.keys()) node.stop();
  playing.clear();
  for (const b of buffers.values()) b.cancel.abort();
  buffers.clear();
  decoding.clear();
  reading = undefined;
  speaking = undefined;
  speechQueue.length = 0;
  worker?.terminate();
  worker = undefined;
  paint();
}
mode.onchange = () => {
  sessionStorage.setItem("voice", mode.value);
  enable.hidden = mode.value === "mute";
  clearAudio();
};
enable.onclick = async () => {
  try {
    ctx ??= new AudioContext();
    await ctx.resume();
    enable.textContent = "音声は有効です";
  } catch {
    enable.textContent = "音声を再試行";
  }
};
export function cancelPost(id: string) {
  const index = speechQueue.findIndex((p) => p.post_id === id);
  if (index >= 0) speechQueue.splice(index, 1);
  if (reading?.post_id === id) {
    reading = undefined;
    readNext();
  }
  for (const [node, v] of playing)
    if (v.post === id) {
      node.stop();
      playing.delete(node);
    }
  for (const clip of current?.playback ?? [])
    if (clip.post_id === id) {
      buffers.get(clip.id)?.cancel.abort();
      buffers.delete(clip.id);
    }
  paint();
}
export function reset() {
  controller.abort();
  controller = new AbortController();
  current = undefined;
  scheduled.clear();
  for (const url of urls.values()) if (url) URL.revokeObjectURL(url);
  urls.clear();
  clearAudio();
}
function paint() {
  cancelAnimationFrame(frame);
  const time = ctx?.currentTime ?? 0;
  for (const card of document.querySelectorAll<HTMLElement>(".actor[data-pid]")) {
    const img = card.querySelector("img")!;
    let emotion = "neutral",
      mouth = "closed";
    for (const v of playing.values()) {
      if (v.pid !== card.dataset.pid || time < v.time) continue;
      emotion = v.emotion;
      const level = v.levels[Math.floor((time - v.time) * 50)] ?? 0;
      mouth = level > 0.52 ? "open" : level > 0.1 ? "half" : "closed";
    }
    const find = (e: string, m: string) =>
      urls.get(
        current?.avatars.find(
          (a) => a.participant_id === card.dataset.pid && a.emotion === e && a.mouth === m,
        )?.id ?? "",
      );
    const src = card.classList.contains("offline")
      ? img.dataset.default!
      : find(emotion, mouth) ||
        find("neutral", mouth) ||
        find(emotion, "closed") ||
        find("neutral", "closed") ||
        img.dataset.default!;
    if (img.src !== src) img.src = src;
    if (img.dataset.mouth !== mouth) img.dataset.mouth = mouth;
  }
  if (playing.size) frame = requestAnimationFrame(paint);
}
function play(post: string, pid: string, buffer: AudioBuffer, time: number, emotion: string) {
  const c = ctx!;
  // A synthesis reply can arrive after WAV scheduling (and vice versa).
  for (const [node, slot] of playing) {
    if (slot.post !== post && node.buffer) time = Math.max(time, slot.time + node.buffer.duration);
  }
  if (time + buffer.duration <= c.currentTime) return;
  const node = c.createBufferSource();
  node.buffer = buffer;
  node.connect(c.destination);
  playing.set(node, {
    post,
    pid,
    time,
    emotion,
    levels: computeLipSyncEnvelope(buffer.getChannelData(0), buffer.sampleRate),
  });
  node.onended = () => {
    playing.delete(node);
    node.disconnect();
    if (speaking === node) speaking = undefined;
    readNext();
    paint();
  };
  node.start(Math.max(time, c.currentTime), Math.max(0, c.currentTime - time));
  paint();
  return node;
}
function synth(p: Post) {
  if (!ctx || mode.value === "mute" || p.withdrawn) return;
  if (reading?.post_id === p.post_id || speechQueue.some((q) => q.post_id === p.post_id)) return;
  speechQueue.push(p);
  readNext();
}
function readNext() {
  if (reading || speaking || playing.size || decoding.size || !ctx) return;
  const p = speechQueue.shift();
  if (!p) return;
  reading = p;
  if (!worker) {
    worker = new Worker(new URL("../src/audio/tts.worker.ts", import.meta.url), { type: "module" });
    const active = worker;
    worker.onerror = () => {
      if (active !== worker) return;
      worker.terminate();
      worker = undefined;
      reading = undefined;
      speechQueue.length = 0;
      enable.textContent = "読み上げを利用できません";
    };
    worker.onmessage = ({ data }) => {
      if (active !== worker || !reading || data.speechId !== reading.post_id) return;
      if (data.type === "error") {
        reading = undefined;
        readNext();
        enable.textContent = "読み上げを利用できません";
        return;
      }
      if (data.type !== "synthesized") return;
      const b = ctx!.createBuffer(1, data.audio.length, data.sampleRate);
      b.getChannelData(0).set(data.audio);
      const at = current?.playback.find((x) => x.post_id === reading!.post_id)?.start;
      const delay = at ? Math.max(0, at - current!.offset - Date.now()) : 0;
      speaking = play(reading.post_id, reading.participant_id, b, ctx!.currentTime + delay / 1000, "neutral");
      reading = undefined;
      readNext();
    };
  }
  worker.postMessage({ type: "synthesize", speechId: p.post_id, text: p.body, voiceId: "mio" });
}
export function speak(p: Post) {
  if (!current?.playback.some((x) => x.post_id === p.post_id)) synth(p);
}
function decode(clip: Clip, body: object, signal: AbortSignal) {
  // WAV boundaries are independent of the HTTP chunk boundaries.
  let stream = send("/media/" + clip.id, body, signal).then((r) => r.body!.getReader());
  let rest: Uint8Array<ArrayBufferLike> = new Uint8Array();
  return clip.segments.map(({ length }) => {
    const bytes = new Uint8Array(length);
    stream = stream.then(async (reader) => {
      let pos = 0;
      while (pos < length) {
        if (!rest.length) {
          const { done, value } = await reader.read();
          if (done) throw Error("Incomplete WAV");
          rest = value;
        }
        const n = Math.min(rest.length, length - pos);
        bytes.set(rest.subarray(0, n), pos);
        rest = rest.subarray(n);
        pos += n;
      }
      return reader;
    });
    return stream.then(() => ctx!.decodeAudioData(bytes.buffer)).catch(() => null);
  });
}
async function schedule(
  clip: Clip,
  p: Post,
  entry: NonNullable<ReturnType<typeof buffers.get>>,
  start: number,
) {
  // The deadline selects one audio source. A late response cannot play again.
  let timer = 0;
  const decoded = await Promise.race([
    entry.ready[0],
    new Promise<null>((resolve) => {
      timer = window.setTimeout(() => resolve(null), Math.max(0, start - Date.now() + 180));
    }),
  ]);
  clearTimeout(timer);
  if (buffers.get(clip.id) !== entry) return;
  if (!decoded) {
    entry.cancel.abort();
    if (Date.now() < start + clip.duration) synth(p);
    return;
  }
  let time = ctx!.currentTime + (start - Date.now()) / 1000;
  for (const [node, slot] of playing) {
    if (node.buffer) time = Math.max(time, slot.time + node.buffer.duration);
  }
  for (let i = 0; i < entry.ready.length; i++) {
    const b = i === 0 ? decoded : await entry.ready[i];
    if (!b || buffers.get(clip.id) !== entry) return;
    play(p.post_id, p.participant_id, b, time, clip.segments[i].emotion);
    time += b.duration;
  }
}
export function sync(data: Snapshot, auth: Session, thread: string) {
  current = data;
  const body = scope(auth, thread);
  const signal = controller.signal;
  for (const [id, url] of urls)
    if (!data.avatars.some((a) => a.id === id)) {
      if (url) URL.revokeObjectURL(url);
      urls.delete(id);
    }
  for (const a of data.avatars) {
    if (urls.has(a.id)) continue;
    urls.set(a.id, "");
    void send("/media/" + a.id, body, signal)
      .then((r) => r.blob())
      .then((blob) => {
        if (!signal.aborted && urls.has(a.id)) {
          urls.set(a.id, URL.createObjectURL(blob));
          paint();
        }
      })
      .catch(() => {
        if (!signal.aborted) urls.delete(a.id);
      });
  }
  const valid = (id: string) => data.stage?.posts.some((p) => p.post_id === id && !p.withdrawn);
  if (data.stage?.archived) {
    clearAudio();
    return;
  }
  const stopped = data.stage?.state === "stopped";
  for (let i = speechQueue.length - 1; i >= 0; --i)
    if (stopped || !valid(speechQueue[i].post_id)) speechQueue.splice(i, 1);
  if (reading && (stopped || !valid(reading.post_id))) {
    reading = undefined;
    readNext();
  }
  for (const [node, v] of playing)
    if (!valid(v.post) || data.stage?.state === "stopped") {
      node.stop();
      playing.delete(node);
    }
  paint();
  for (const [id, b] of buffers)
    if (!data.playback.some((c) => c.id === id)) {
      b.cancel.abort();
      buffers.delete(id);
    }
  for (const id of scheduled) if (!valid(id)) scheduled.delete(id);
  if (!ctx || mode.value === "mute") return;
  for (const clip of data.playback) {
    if (!clip.segments.length) continue;
    const p = data.stage?.posts.find((p) => p.post_id === clip.post_id && !p.withdrawn);
    if (clip.post_id && (!p || scheduled.has(clip.post_id))) continue;
    const start = clip.start - data.offset;
    if (p) {
      scheduled.add(p.post_id);
      if (start < Date.now() - 300) continue;
    }
    if (mode.value === "chibi") {
      if (p) synth(p);
      continue;
    }
    if (!buffers.has(clip.id)) {
      const cancel = new AbortController();
      buffers.set(clip.id, { cancel, ready: decode(clip, body, cancel.signal) });
    }
    if (p) {
      decoding.add(clip);
      void schedule(clip, p, buffers.get(clip.id)!, start).finally(() => {
        decoding.delete(clip);
        readNext();
      });
    }
  }
}
