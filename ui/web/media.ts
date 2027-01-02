import { scope, send, type Post, type Session, type Snapshot, type StagePost } from "./transport";
import { computeLipSyncEnvelope } from "../src/audio/envelope";
import {
  getCustomAvatarUrl,
  getParticipantAudioPref,
  type ChibiVoiceId,
  type ParticipantPrefScope,
} from "./participantPrefs";

let prefScope: ParticipantPrefScope | null = null;
const muteGen = new Map<string, number>();
const getMuteGen = (pid: string) => muteGen.get(pid) ?? 0;
const isParticipantMuted = (pid: string) => getParticipantAudioPref(prefScope, pid).muted;
const getParticipantVoiceId = (pid: string): ChibiVoiceId =>
  getParticipantAudioPref(prefScope, pid).chibiVoiceId;

export function setParticipantAudioScope(scope: ParticipantPrefScope | null) {
  prefScope = scope;
}

export function repaint() {
  paint();
}

type Avatar = { pid: string; img: HTMLImageElement; offline: boolean };
let avatars: () => Avatar[];
let mode: HTMLSelectElement;
let enable: HTMLButtonElement;
let ctx: AudioContext | undefined, worker: Worker | undefined, current: Snapshot | undefined;
let masterGain: GainNode | undefined;
let recordDest: MediaStreamAudioDestinationNode | undefined;

function ensureAudioRouting(c: AudioContext) {
  if (!masterGain || masterGain.context !== c) {
    masterGain = c.createGain();
    masterGain.gain.value = 1;
    recordDest = c.createMediaStreamDestination();
    masterGain.connect(c.destination);
    masterGain.connect(recordDest);
  }
  return { masterGain, recordDest: recordDest! };
}

export function acquireRecordingAudioStream(): MediaStream {
  if (!ctx) {
    ctx = new AudioContext();
    ctx.onstatechange = () => {
      readNext();
      paint();
    };
  }
  return ensureAudioRouting(ctx).recordDest.stream;
}

export function releaseRecordingAudioStream(): void {
  // Keep persistent routing intact so ongoing playback is never disrupted.
}
let controller = new AbortController();
const urls = new Map<string, string>();
type Clip = Snapshot["playback"][number];
const buffers = new Map<string, { cancel: AbortController; ready: Promise<AudioBuffer | null>[] }>();
type BufferedClip = NonNullable<ReturnType<typeof buffers.get>>;
const wavInProgress = new Map<string, BufferedClip>();
const scheduled = new Set<string>();
let scheduleChain: Promise<void> = Promise.resolve();
let scheduleGen = 0;
const playing = new Map<
  AudioBufferSourceNode,
  {
    pid: string;
    post: string;
    time: number;
    start: number;
    end: number;
    audible: boolean;
    emotion: string;
    levels: number[];
  }
>();
let frame = 0;
let reading: { post: StagePost; requestId: string; muteGen: number } | undefined;
let nextRequestId = 0;
const speechQueue: StagePost[] = [];
let speaking: AudioBufferSourceNode | undefined;
type SpeechDisplayListener = (post: Post | null, speaking: boolean) => void;
let displayListener: SpeechDisplayListener | undefined;
let displayed: { post: Post; speaking: boolean } | undefined;
const TEXT_MAX_WAIT_MS = 15_000;
type TextEntry = { post: Post; queuedAt: number; remaining: number };
const textQueue = new Map<string, TextEntry>();
let textStartedAt: number | undefined;
let textTimer = 0;

export function onSpeechDisplay(listener: SpeechDisplayListener) {
  displayListener = listener;
}

function publishDisplay(post: Post | null, speaking = false) {
  if (displayed?.post === post && displayed.speaking === speaking) return;
  if (!displayed && !post) return;
  displayed = post ? { post, speaking } : undefined;
  displayListener?.(post, speaking);
}

function queueText(post: Post) {
  const text = post.body.trim();
  if (!text || textQueue.has(post.post_id)) return;
  const length = Array.from(text).length;
  textQueue.set(post.post_id, {
    post,
    queuedAt: performance.now(),
    remaining: Math.min(5000, 3000 + length * 25),
  });
  paint();
}

function updateDisplay(time: number) {
  const now = performance.now();
  clearTimeout(textTimer);
  const visibleText =
    displayed && !displayed.speaking ? textQueue.get(displayed.post.post_id) : undefined;
  if (visibleText && textStartedAt !== undefined) {
    visibleText.remaining -= now - textStartedAt;
    if (visibleText.remaining <= 0) textQueue.delete(visibleText.post.post_id);
  }
  textStartedAt = undefined;

  // Web Audio may be suspended with scheduled nodes still in the queue.
  const audible =
    ctx?.state === "running" &&
    [...playing.values()].find((slot) => slot.audible && slot.start <= time && time < slot.end);
  if (audible) {
    const post = current?.stage?.posts.find((p) => p.post_id === audible.post && !p.withdrawn);
    if (post) {
      textQueue.delete(post.post_id);
      publishDisplay(post, true);
      return;
    }
  }
  if (displayed?.speaking && ctx?.state === "running") {
    const id = displayed.post.post_id;
    // Keep one display across segments, including a gap while the next segment decodes.
    if (wavInProgress.has(id) || [...playing.values()].some((slot) => slot.post === id)) return;
  }
  for (const [id, entry] of textQueue) {
    if (entry !== visibleText && now - entry.queuedAt >= TEXT_MAX_WAIT_MS) textQueue.delete(id);
  }
  const next = textQueue.values().next().value;
  publishDisplay(next?.post ?? null);
  if (next) {
    textStartedAt = now;
    textTimer = window.setTimeout(paint, next.remaining);
  }
}

function clearAudio() {
  scheduleGen++;
  scheduleChain = Promise.resolve();
  for (const node of playing.keys()) node.stop();
  playing.clear();
  for (const b of buffers.values()) b.cancel.abort();
  buffers.clear();
  wavInProgress.clear();
  textQueue.clear();
  reading = undefined;
  speaking = undefined;
  speechQueue.length = 0;
  worker?.terminate();
  worker = undefined;
  paint();
}
export function bind(select: HTMLSelectElement, button: HTMLButtonElement, targets: () => Avatar[]) {
  mode = select;
  enable = button;
  avatars = targets;
  mode.value = sessionStorage.getItem("voice") ?? "original";
  enable.hidden = mode.value === "mute";
  mode.onchange = () => {
    sessionStorage.setItem("voice", mode.value);
    enable.hidden = mode.value === "mute";
    clearAudio();
  };
  enable.onclick = async () => {
    try {
      if (!ctx) {
        ctx = new AudioContext();
        ctx.onstatechange = () => {
          readNext();
          paint();
        };
      }
      await ctx.resume();
      enable.textContent = "音声は有効です";
    } catch {
      enable.textContent = "音声を再試行";
    }
  };
}
export function onParticipantMuted(pid: string) {
  muteGen.set(pid, getMuteGen(pid) + 1);
  const toText: StagePost[] = [];
  const collect = (post: StagePost | undefined) => {
    if (post && !post.withdrawn && !toText.some((x) => x.post_id === post.post_id)) {
      toText.push(post);
    }
  };
  for (const [node, slot] of playing) {
    if (slot.pid === pid) {
      node.stop();
      playing.delete(node);
      if (speaking === node) speaking = undefined;
      collect(current?.stage?.posts.find((p) => p.post_id === slot.post));
    }
  }
  if (reading?.post.participant_id === pid) {
    const post = reading.post;
    reading = undefined;
    collect(post);
  }
  for (const clip of current?.playback ?? []) {
    if (clip.participant_id === pid) {
      const entry = buffers.get(clip.id);
      if (entry) {
        entry.cancel.abort();
        buffers.delete(clip.id);
      }
      if (clip.post_id && wavInProgress.has(clip.post_id)) {
        wavInProgress.delete(clip.post_id);
        collect(current?.stage?.posts.find((p) => p.post_id === clip.post_id));
      }
    }
  }
  // Preserve original FIFO order when moving queued TTS posts to text display.
  const kept: StagePost[] = [];
  for (const queued of speechQueue) {
    if (queued.participant_id === pid) collect(queued);
    else kept.push(queued);
  }
  speechQueue.length = 0;
  speechQueue.push(...kept);
  toText.sort((a, b) => a.res_no - b.res_no);
  for (const post of toText) queueText(post);
  readNext();
  paint();
}

export function cancelPost(id: string) {
  textQueue.delete(id);
  wavInProgress.delete(id);
  const index = speechQueue.findIndex((p) => p.post_id === id);
  if (index >= 0) speechQueue.splice(index, 1);
  if (reading?.post.post_id === id) reading = undefined;
  for (const [node, v] of playing)
    if (v.post === id) {
      node.stop();
      playing.delete(node);
      if (speaking === node) speaking = undefined;
    }
  for (const clip of current?.playback ?? [])
    if (clip.post_id === id) {
      buffers.get(clip.id)?.cancel.abort();
      buffers.delete(clip.id);
    }
  readNext();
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
  for (const { pid, img, offline } of avatars()) {
    img.dataset.default ??= img.src;
    let emotion = "neutral",
      mouth = "closed";
    for (const v of playing.values()) {
      if (v.pid !== pid || time < v.time || time >= v.end) continue;
      emotion = v.emotion;
      const level = v.levels[Math.floor((time - v.time) * 50)] ?? 0;
      mouth = level > 0.52 ? "open" : level > 0.1 ? "half" : "closed";
    }
    const find = (e: string, m: string) =>
      urls.get(
        current?.avatars.find(
          (a) => a.participant_id === pid && a.emotion === e && a.mouth === m,
        )?.id ?? "",
      );
    const customSrc = offline ? undefined : getCustomAvatarUrl(pid);
    const src = offline
      ? img.dataset.default!
      : customSrc ||
        find(emotion, mouth) ||
        find("neutral", mouth) ||
        find(emotion, "closed") ||
        find("neutral", "closed") ||
        img.dataset.default!;
    if (img.src !== src) img.src = src;
    if (img.dataset.mouth !== mouth) img.dataset.mouth = mouth;
  }
  updateDisplay(time);
  if (playing.size && ctx?.state === "running") frame = requestAnimationFrame(paint);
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
  node.connect(ensureAudioRouting(c).masterGain);
  const levels = computeLipSyncEnvelope(buffer.getChannelData(0), buffer.sampleRate);
  let audible = false;
  for (let channel = 0; channel < buffer.numberOfChannels && !audible; channel++) {
    audible = buffer.getChannelData(channel).some((sample) => sample !== 0);
  }
  const start = Math.max(time, c.currentTime);
  if (start >= time + buffer.duration) {
    node.disconnect();
    return;
  }
  playing.set(node, {
    post,
    pid,
    time,
    start,
    end: time + buffer.duration,
    audible,
    emotion,
    levels,
  });
  node.onended = () => {
    node.disconnect();
    if (!playing.delete(node)) return;
    if (speaking === node) speaking = undefined;
    readNext();
    paint();
  };
  node.start(start, start - time);
  paint();
  return node;
}
function synth(p: StagePost) {
  if (p.withdrawn) return;
  if (!p.speech_text || ctx?.state !== "running" || mode.value === "mute" || isParticipantMuted(p.participant_id)) {
    queueText(p);
    return;
  }
  if (reading?.post.post_id === p.post_id || speechQueue.some((q) => q.post_id === p.post_id)) return;
  speechQueue.push(p);
  readNext();
}
function readNext() {
  if (reading || speaking || playing.size || wavInProgress.size || ctx?.state !== "running") return;
  const p = speechQueue.shift();
  if (!p) return;
  if (isParticipantMuted(p.participant_id)) {
    queueText(p);
    readNext();
    return;
  }
  const requestId = String(++nextRequestId);
  reading = { post: p, requestId, muteGen: getMuteGen(p.participant_id) };
  if (!worker) {
    worker = new Worker(new URL("../src/audio/tts.worker.ts", import.meta.url), { type: "module" });
    const active = worker;
    worker.onerror = () => {
      if (active !== worker) return;
      worker.terminate();
      worker = undefined;
      const pending = reading ? [reading.post, ...speechQueue] : [...speechQueue];
      reading = undefined;
      speechQueue.length = 0;
      for (const post of pending) queueText(post);
      enable.textContent = "読み上げを利用できません";
    };
    worker.onmessage = ({ data }) => {
      if (active !== worker || !reading || data.speechId !== reading.requestId) return;
      const post = reading.post;
      const reqMuteGen = reading.muteGen;
      if (data.type === "error" || (data.type === "synthesized" && !data.audio.length)) {
        queueText(post);
        reading = undefined;
        readNext();
        enable.textContent = "読み上げを利用できません";
        return;
      }
      if (data.type !== "synthesized") return;
      if (isParticipantMuted(post.participant_id) || getMuteGen(post.participant_id) !== reqMuteGen) {
        queueText(post);
        reading = undefined;
        readNext();
        return;
      }
      const b = ctx!.createBuffer(1, data.audio.length, data.sampleRate);
      b.getChannelData(0).set(data.audio);
      const at = current?.playback.find((x) => x.post_id === post.post_id)?.start;
      const delay = at ? Math.max(0, at - current!.offset - Date.now()) : 0;
      speaking = play(
        post.post_id, post.participant_id, b, ctx!.currentTime + delay / 1000, "neutral",
      );
      if (!speaking || !playing.get(speaking)?.audible) queueText(post);
      reading = undefined;
      readNext();
    };
  }
  worker.postMessage({
    type: "synthesize",
    speechId: requestId,
    text: p.speech_text,
    voiceId: getParticipantVoiceId(p.participant_id),
  });
}
export function speak(p: StagePost) {
  if (current?.stage?.archived || current?.stage?.state === "stopped") return;
  if (ctx?.state !== "running" || mode.value === "mute") queueText(p);
  else if (!current?.playback.some((x) => x.post_id === p.post_id)) synth(p);
  else if (!scheduled.has(p.post_id)) queueText(p);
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
async function awaitWithDeadline<T>(
  promise: Promise<T | null>,
  ms: number,
): Promise<T | null> {
  let timer = 0;
  try {
    return await Promise.race([
      promise,
      new Promise<null>((resolve) => {
        timer = window.setTimeout(() => resolve(null), Math.max(0, ms));
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

async function schedule(
  clip: Clip,
  p: StagePost,
  entry: BufferedClip,
  start: number,
) {
  const startMuteGen = getMuteGen(p.participant_id);
  if (isParticipantMuted(p.participant_id)) {
    entry.cancel.abort();
    queueText(p);
    return;
  }
  // The deadline selects one audio source. A late response cannot play again.
  const decoded = await awaitWithDeadline(entry.ready[0], start - Date.now() + 180);
  if (buffers.get(clip.id) !== entry) return;
  if (isParticipantMuted(p.participant_id) || getMuteGen(p.participant_id) !== startMuteGen) {
    entry.cancel.abort();
    queueText(p);
    return;
  }
  if (!decoded) {
    entry.cancel.abort();
    if (Date.now() < start + clip.duration) synth(p);
    else queueText(p);
    return;
  }
  let time = ctx!.currentTime + Math.max(0, start - Date.now()) / 1000;
  for (const [node, slot] of playing) {
    if (node.buffer) time = Math.max(time, slot.time + node.buffer.duration);
  }
  let audible = false;
  for (let i = 0; i < entry.ready.length; i++) {
    let b: AudioBuffer | null;
    if (i === 0) {
      b = decoded;
    } else {
      const waitMs = Math.max(0, (time - ctx!.currentTime) * 1000) + 180;
      b = await awaitWithDeadline(entry.ready[i], waitMs);
      if (buffers.get(clip.id) !== entry) return;
      if (!b) {
        entry.cancel.abort();
        break;
      }
    }
    if (isParticipantMuted(p.participant_id) || getMuteGen(p.participant_id) !== startMuteGen) {
      entry.cancel.abort();
      break;
    }
    time = Math.max(time, ctx!.currentTime);
    const node = play(p.post_id, p.participant_id, b, time, clip.segments[i].emotion);
    audible ||= !!node && !!playing.get(node)?.audible;
    time += b.duration;
  }
  if (!audible) queueText(p);
}
export function sync(data: Snapshot, auth: Session, thread: string, historyThrough = 0) {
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
  if (
    data.stage?.archived ||
    (data.stage?.state === "stopped" && data.stage.stop_reason !== "max_rounds_reached")
  ) {
    clearAudio();
    return;
  }
  for (const id of textQueue.keys()) if (!valid(id)) textQueue.delete(id);
  const pending = new Set([
    ...speechQueue.map((p) => p.post_id),
    ...(reading ? [reading.post.post_id] : []),
    ...[...playing.values()].map((slot) => slot.post),
    ...wavInProgress.keys(),
  ]);
  for (const id of pending) if (!valid(id)) cancelPost(id);
  for (const [id, b] of buffers)
    if (!data.playback.some((c) => c.id === id)) {
      b.cancel.abort();
      buffers.delete(id);
    }
  for (const id of scheduled) if (!valid(id)) scheduled.delete(id);
  paint();
  if (ctx?.state !== "running" || mode.value === "mute") return;
  const ordered = [...data.playback].sort((a, b) => a.start - b.start);
  for (const clip of ordered) {
    if (!clip.segments.length) continue;
    const p = data.stage?.posts.find((p) => p.post_id === clip.post_id && !p.withdrawn);
    if (clip.post_id && (!p || scheduled.has(clip.post_id))) continue;
    const start = clip.start - data.offset;
    if (p) {
      if (p.res_no <= historyThrough) continue;
      if (start < Date.now() - 300) continue;
      scheduled.add(p.post_id);
    }
    if (isParticipantMuted(clip.participant_id)) {
      if (p) queueText(p);
      continue;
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
      const entry = buffers.get(clip.id)!;
      const myGen = scheduleGen;
      wavInProgress.set(p.post_id, entry);
      scheduleChain = scheduleChain
        .then(() => {
          if (myGen !== scheduleGen || buffers.get(clip.id) !== entry) return;
          return schedule(clip, p, entry, start);
        })
        .catch(() => {
          entry.cancel.abort();
        })
        .finally(() => {
          if (wavInProgress.get(p.post_id) !== entry) return;
          wavInProgress.delete(p.post_id);
          readNext();
          paint();
        });
    }
  }
}
