import type { RecordingSink, StageRecordingMode } from "../src/stage/stageRecorder";

export interface WebRecordingSinkOptions {
  softLimitBytes?: number;
  hardLimitBytes?: number;
  onSoftLimit?: (bytes: number) => void;
}

const DEFAULT_SOFT_LIMIT_BYTES = 400 * 1024 * 1024;
const DEFAULT_HARD_LIMIT_BYTES = 500 * 1024 * 1024;

function sanitizeFileSegment(raw: string): string {
  const cleaned = raw
    .trim()
    .replace(/[\\/:*?"<>|\u0000-\u001f\s]+/g, "_")
    .replace(/^_+|_+$/g, "");
  return (cleaned || "stage").slice(0, 40);
}

function formatTimestamp(date: Date): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}${p(date.getMonth() + 1)}${p(date.getDate())}-${p(date.getHours())}${p(date.getMinutes())}${p(date.getSeconds())}`;
}

export function buildRecordingFilename(topic: string, extension: "mp4" | "webm", now = new Date()): string {
  return `ai-on-stage-${sanitizeFileSegment(topic)}-${formatTimestamp(now)}.${extension}`;
}

interface MoovTrackMeta {
  trackTimescales: Map<number, number>;
  trexDefaultDurations: Map<number, number>;
}

function readTag4(bytes: Uint8Array, off: number): string {
  return String.fromCharCode(bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]);
}

function readU64BigInt(view: DataView, off: number): bigint {
  return (BigInt(view.getUint32(off, false)) << 32n) | BigInt(view.getUint32(off + 4, false));
}

function parseMoovTrackMeta(moovBytes: Uint8Array): MoovTrackMeta {
  const trackTimescales = new Map<number, number>();
  const trexDefaultDurations = new Map<number, number>();
  if (moovBytes.byteLength < 16) return { trackTimescales, trexDefaultDurations };
  const view = new DataView(moovBytes.buffer, moovBytes.byteOffset, moovBytes.byteLength);
  const rawSize = view.getUint32(0, false);
  const headerSize = rawSize === 1 ? 16 : 8;
  const end = moovBytes.byteLength;

  const parseTrak = (start: number, limit: number) => {
    let trackId = 0;
    let timescale = 0;
    const walk = (s: number, e: number) => {
      let cur = s;
      while (cur + 8 <= e) {
        const sz = view.getUint32(cur, false);
        if (sz < 8 || cur + sz > e) break;
        const tag = readTag4(moovBytes, cur + 4);
        if (tag === "tkhd") {
          const ver = moovBytes[cur + 8];
          const idOff = ver === 1 ? cur + 28 : cur + 20;
          if (idOff + 4 <= cur + sz) trackId = view.getUint32(idOff, false);
        } else if (tag === "mdhd") {
          const ver = moovBytes[cur + 8];
          const tsOff = ver === 1 ? cur + 28 : cur + 20;
          if (tsOff + 4 <= cur + sz) timescale = view.getUint32(tsOff, false);
        } else if (tag === "mdia") {
          walk(cur + 8, cur + sz);
        }
        cur += sz;
      }
    };
    walk(start, limit);
    if (trackId > 0 && timescale > 0) trackTimescales.set(trackId, timescale);
  };

  const parseMvex = (start: number, limit: number) => {
    let cur = start;
    while (cur + 8 <= limit) {
      const sz = view.getUint32(cur, false);
      if (sz < 8 || cur + sz > limit) break;
      if (readTag4(moovBytes, cur + 4) === "trex" && cur + 24 <= cur + sz) {
        const trackId = view.getUint32(cur + 12, false);
        const defDur = view.getUint32(cur + 20, false);
        if (trackId > 0 && defDur > 0) trexDefaultDurations.set(trackId, defDur);
      }
      cur += sz;
    }
  };

  let cur = headerSize;
  while (cur + 8 <= end) {
    const sz = view.getUint32(cur, false);
    if (sz < 8 || cur + sz > end) break;
    const tag = readTag4(moovBytes, cur + 4);
    if (tag === "trak") parseTrak(cur + 8, cur + sz);
    else if (tag === "mvex") parseMvex(cur + 8, cur + sz);
    cur += sz;
  }
  return { trackTimescales, trexDefaultDurations };
}

function readBlobArrayBuffer(b: Blob): Promise<ArrayBuffer> {
  if (typeof b.arrayBuffer === "function") return b.arrayBuffer();
  return new Promise<ArrayBuffer>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as ArrayBuffer);
    reader.onerror = () => reject(reader.error ?? new Error("Blob read failed"));
    reader.readAsArrayBuffer(b);
  });
}

function accumulateMoofTrackEndTicks(
  moofBytes: Uint8Array,
  trexDefaultDurations: Map<number, number>,
  trackEndTicks: Map<number, bigint>,
): boolean {
  if (moofBytes.byteLength < 16) return false;
  const view = new DataView(moofBytes.buffer, moofBytes.byteOffset, moofBytes.byteLength);
  const rawSize = view.getUint32(0, false);
  const headerSize = rawSize === 1 ? 16 : 8;
  const end = moofBytes.byteLength;
  if (headerSize > end) return false;

  let cur = headerSize;
  while (cur + 8 <= end) {
    const sz = view.getUint32(cur, false);
    if (sz < 8 || cur + sz > end) return false;
    if (readTag4(moofBytes, cur + 4) === "traf") {
      let trackId = 0;
      let tfhdDefaultDur: number | null = null;
      let baseDecodeTime: bigint | null = null;
      let trafSampleDur = 0n;

      let tp = cur + 8;
      const tEnd = cur + sz;
      while (tp + 8 <= tEnd) {
        const tsz = view.getUint32(tp, false);
        if (tsz < 8 || tp + tsz > tEnd) return false;
        const ttag = readTag4(moofBytes, tp + 4);
        if (ttag === "tfhd") {
          if (tp + 16 > tp + tsz) return false;
          const flags =
            (moofBytes[tp + 9] << 16) | (moofBytes[tp + 10] << 8) | moofBytes[tp + 11];
          trackId = view.getUint32(tp + 12, false);
          let off = tp + 16;
          if (flags & 0x000001) off += 8; // base-data-offset
          if (flags & 0x000002) off += 4; // sample-description-index
          if (flags & 0x000008) {
            if (off + 4 > tp + tsz) return false;
            tfhdDefaultDur = view.getUint32(off, false);
            off += 4;
          }
          if (off > tp + tsz) return false;
        } else if (ttag === "tfdt") {
          if (tp + 16 > tp + tsz) return false;
          const ver = moofBytes[tp + 8];
          if (ver === 1) {
            if (tp + 20 > tp + tsz) return false;
            baseDecodeTime = readU64BigInt(view, tp + 12);
          } else if (ver === 0) {
            baseDecodeTime = BigInt(view.getUint32(tp + 12, false));
          } else {
            return false;
          }
        } else if (ttag === "trun") {
          if (tp + 16 > tp + tsz) return false;
          const flags =
            (moofBytes[tp + 9] << 16) | (moofBytes[tp + 10] << 8) | moofBytes[tp + 11];
          const sampleCount = view.getUint32(tp + 12, false);
          let off = tp + 16;
          if (flags & 0x000001) off += 4; // data-offset
          if (flags & 0x000004) off += 4; // first-sample-flags
          if (off > tp + tsz) return false;
          const hasDur = (flags & 0x000100) !== 0;
          const hasSize = (flags & 0x000200) !== 0;
          const hasFlags = (flags & 0x000400) !== 0;
          const hasCto = (flags & 0x000800) !== 0;
          const stride =
            (hasDur ? 4 : 0) + (hasSize ? 4 : 0) + (hasFlags ? 4 : 0) + (hasCto ? 4 : 0);
          if (stride > 0 && off + sampleCount * stride > tp + tsz) {
            return false;
          }
          if (hasDur) {
            for (let i = 0; i < sampleCount; i++) {
              trafSampleDur += BigInt(view.getUint32(off + i * stride, false));
            }
          } else if (sampleCount > 0) {
            const defDur = tfhdDefaultDur ?? trexDefaultDurations.get(trackId) ?? 0;
            if (defDur <= 0) return false;
            trafSampleDur += BigInt(sampleCount) * BigInt(defDur);
          }
        }
        tp += tsz;
      }
      if (tp !== tEnd) return false;

      if (trackId <= 0) return false;
      const prev = trackEndTicks.get(trackId) ?? 0n;
      const endTicks =
        baseDecodeTime !== null ? baseDecodeTime + trafSampleDur : prev + trafSampleDur;
      if (endTicks > prev) trackEndTicks.set(trackId, endTicks);
    }
    cur += sz;
  }
  return cur === end;
}

/**
 * Locate and patch only the MP4 `moov` box using Blob.slice() so large recordings
 * (up to 500 MiB) never need to copy the entire media payload into a single ArrayBuffer.
 * When `moof` fragments exist, derives the true media duration from `tfdt` + `trun`
 * (skipping `mdat` payloads) so the patched header matches actual recorded media length
 * even if wall-clock time diverged from encoded media time.
 */
export async function patchMp4BlobDuration(
  blob: Blob,
  durationMs: number,
  mime: string,
): Promise<Blob> {
  if (!Number.isFinite(durationMs) || durationMs <= 0 || blob.size < 16) return blob;
  const len = blob.size;
  let pos = 0;
  let moovPos = -1;
  let moovEnd = -1;
  const moofRanges: Array<{ start: number; end: number }> = [];
  let sawMoof = false;
  let structureValid = true;
  const MAX_MOOV_BYTES = 4 * 1024 * 1024;
  const MAX_MOOF_BYTES = 2 * 1024 * 1024;

  while (pos + 8 <= len) {
    const hdrBuf = await readBlobArrayBuffer(blob.slice(pos, Math.min(len, pos + 16)));
    const hdr = new Uint8Array(hdrBuf);
    if (hdr.byteLength < 8) {
      structureValid = false;
      break;
    }
    const view = new DataView(hdrBuf);
    const rawSize = view.getUint32(0, false);
    const tag = readTag4(hdr, 4);
    let boxSize: number;
    let headerSize = 8;
    if (rawSize === 1) {
      if (hdr.byteLength < 16) {
        structureValid = false;
        break;
      }
      boxSize = view.getUint32(8, false) * 0x100000000 + view.getUint32(12, false);
      headerSize = 16;
    } else if (rawSize === 0) {
      boxSize = len - pos;
    } else {
      boxSize = rawSize;
    }
    if (boxSize < headerSize || pos + boxSize > len) {
      structureValid = false;
      break;
    }
    if (tag === "moov" && moovPos < 0 && boxSize <= MAX_MOOV_BYTES) {
      moovPos = pos;
      moovEnd = pos + boxSize;
    } else if (tag === "moof") {
      sawMoof = true;
      if (boxSize > MAX_MOOF_BYTES) {
        structureValid = false;
      } else {
        moofRanges.push({ start: pos, end: pos + boxSize });
      }
    }
    pos += boxSize;
  }
  if (pos !== len) structureValid = false;
  if (!structureValid || moovPos < 0 || moovEnd <= moovPos) return blob;

  const moovBuf = await readBlobArrayBuffer(blob.slice(moovPos, moovEnd));
  const moovBytes = new Uint8Array(moovBuf);

  let effectiveDurationMs = durationMs;
  let trackDurationsMs: Map<number, number> | undefined;
  if (sawMoof) {
    const { trackTimescales, trexDefaultDurations } = parseMoovTrackMeta(moovBytes);
    const trackEndTicks = new Map<number, bigint>();
    for (const r of moofRanges) {
      const mBuf = await readBlobArrayBuffer(blob.slice(r.start, r.end));
      if (!accumulateMoofTrackEndTicks(new Uint8Array(mBuf), trexDefaultDurations, trackEndTicks)) {
        return blob;
      }
    }
    let maxMediaMs = 0;
    const perTrack = new Map<number, number>();
    for (const [trackId, endTicks] of trackEndTicks.entries()) {
      const ts = trackTimescales.get(trackId);
      if (!ts || ts <= 0 || endTicks <= 0n) continue;
      const ms = Number((endTicks * 1000n) / BigInt(ts));
      if (Number.isFinite(ms) && ms > 0) {
        perTrack.set(trackId, ms);
        if (ms > maxMediaMs) maxMediaMs = ms;
      }
    }
    if (maxMediaMs <= 0) return blob;
    effectiveDurationMs = maxMediaMs;
    trackDurationsMs = perTrack;
  }

  if (!patchMp4MoovDuration(moovBytes, effectiveDurationMs, trackDurationsMs)) return blob;
  return new Blob([blob.slice(0, moovPos), moovBytes, blob.slice(moovEnd)], { type: mime });
}

/**
 * Patch MP4 moov box durations (mvhd / tkhd / mdhd / mehd, v0 & v1) in-place so players
 * display the actual total duration and enable seeking instead of treating the file as a live stream.
 */
export function patchMp4MoovDuration(
  bytes: Uint8Array,
  durationMs: number,
  trackDurationsMs?: Map<number, number>,
): boolean {
  if (!Number.isFinite(durationMs) || durationMs <= 0 || bytes.byteLength < 16) return false;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const len = bytes.byteLength;
  const readTag = (off: number) => readTag4(bytes, off);

  // Scan top-level boxes for moov (may appear at start or end of MP4).
  let pos = 0;
  let moovStart = -1;
  let moovEnd = -1;
  while (pos + 8 <= len) {
    const rawSize = view.getUint32(pos, false);
    const tag = readTag(pos + 4);
    let boxSize: number;
    let headerSize = 8;
    if (rawSize === 1) {
      if (pos + 16 > len) break;
      const hi = view.getUint32(pos + 8, false);
      const lo = view.getUint32(pos + 12, false);
      boxSize = hi * 0x100000000 + lo;
      headerSize = 16;
    } else if (rawSize === 0) {
      boxSize = len - pos;
    } else {
      boxSize = rawSize;
    }
    if (boxSize < headerSize || pos + boxSize > len) break;
    if (tag === "moov") {
      moovStart = pos + headerSize;
      moovEnd = pos + boxSize;
      break;
    }
    pos += boxSize;
  }
  if (moovStart < 0 || moovEnd <= moovStart) return false;

  const scaleDuration = (ms: number, timescale: number): bigint => {
    const ts = timescale > 0 ? BigInt(timescale) : 1000n;
    return (BigInt(Math.round(ms)) * ts) / 1000n;
  };
  const writeU64 = (off: number, val: bigint) => {
    const hi = Number((val >> 32n) & 0xffffffffn);
    const lo = Number(val & 0xffffffffn);
    view.setUint32(off, hi, false);
    view.setUint32(off + 4, lo, false);
  };

  // 1st pass: read mvhd timescale
  let movieTimescale = 1000;
  let p = moovStart;
  while (p + 8 <= moovEnd) {
    const sz = view.getUint32(p, false);
    if (sz < 8 || p + sz > moovEnd) break;
    if (readTag(p + 4) === "mvhd") {
      const ver = bytes[p + 8];
      const tsOff = ver === 1 ? p + 28 : p + 20;
      if (tsOff + 4 <= p + sz) {
        const ts = view.getUint32(tsOff, false);
        if (ts > 0) movieTimescale = ts;
      }
      break;
    }
    p += sz;
  }

  const movieDur = scaleDuration(durationMs, movieTimescale);
  let patched = false;

  const resolveTrakDurationMs = (start: number, end: number): number => {
    if (!trackDurationsMs) return durationMs;
    let cur = start;
    while (cur + 8 <= end) {
      const sz = view.getUint32(cur, false);
      if (sz < 8 || cur + sz > end) break;
      if (readTag(cur + 4) === "tkhd") {
        const ver = bytes[cur + 8];
        const idOff = ver === 1 ? cur + 28 : cur + 20;
        if (idOff + 4 <= cur + sz) {
          const tid = view.getUint32(idOff, false);
          const td = trackDurationsMs.get(tid);
          if (td && td > 0) return td;
        }
        break;
      }
      cur += sz;
    }
    return durationMs;
  };

  const patchContainer = (start: number, end: number, activeTrackDurMs: number) => {
    let cur = start;
    while (cur + 8 <= end) {
      const sz = view.getUint32(cur, false);
      if (sz < 8 || cur + sz > end) break;
      const tag = readTag(cur + 4);
      if (tag === "mvhd") {
        const ver = bytes[cur + 8];
        if (ver === 1 && cur + 40 <= cur + sz) {
          writeU64(cur + 32, movieDur);
          patched = true;
        } else if (ver === 0 && cur + 28 <= cur + sz) {
          view.setUint32(cur + 24, Number(movieDur > 0xffffffffn ? 0xffffffffn : movieDur), false);
          patched = true;
        }
      } else if (tag === "tkhd") {
        const ver = bytes[cur + 8];
        const tkDur = scaleDuration(activeTrackDurMs, movieTimescale);
        if (ver === 1 && cur + 44 <= cur + sz) {
          writeU64(cur + 36, tkDur);
          patched = true;
        } else if (ver === 0 && cur + 32 <= cur + sz) {
          view.setUint32(cur + 28, Number(tkDur > 0xffffffffn ? 0xffffffffn : tkDur), false);
          patched = true;
        }
      } else if (tag === "mdhd") {
        const ver = bytes[cur + 8];
        if (ver === 1 && cur + 40 <= cur + sz) {
          const ts = view.getUint32(cur + 28, false);
          writeU64(cur + 32, scaleDuration(activeTrackDurMs, ts));
          patched = true;
        } else if (ver === 0 && cur + 28 <= cur + sz) {
          const ts = view.getUint32(cur + 20, false);
          const d = scaleDuration(activeTrackDurMs, ts);
          view.setUint32(cur + 24, Number(d > 0xffffffffn ? 0xffffffffn : d), false);
          patched = true;
        }
      } else if (tag === "mehd") {
        const ver = bytes[cur + 8];
        if (ver === 1 && cur + 20 <= cur + sz) {
          writeU64(cur + 12, movieDur);
          patched = true;
        } else if (ver === 0 && cur + 16 <= cur + sz) {
          view.setUint32(cur + 12, Number(movieDur > 0xffffffffn ? 0xffffffffn : movieDur), false);
          patched = true;
        }
      } else if (tag === "trak") {
        patchContainer(cur + 8, cur + sz, resolveTrakDurationMs(cur + 8, cur + sz));
      } else if (tag === "mdia" || tag === "mvex" || tag === "edts") {
        patchContainer(cur + 8, cur + sz, activeTrackDurMs);
      }
      cur += sz;
    }
  };

  patchContainer(moovStart, moovEnd, durationMs);
  return patched;
}

export function createWebRecordingSink(options: WebRecordingSinkOptions = {}): RecordingSink {
  const softLimit = options.softLimitBytes ?? DEFAULT_SOFT_LIMIT_BYTES;
  const hardLimit = Math.max(softLimit, options.hardLimitBytes ?? DEFAULT_HARD_LIMIT_BYTES);

  let activeId: string | null = null;
  let activeFileName = "";
  let chunks: Blob[] = [];
  let totalBytes = 0;
  let softTriggered = false;
  let hardExceeded = false;

  return {
    async start(params: {
      threadId: string | null;
      mode: StageRecordingMode;
      mimeType: string;
      extension: "mp4" | "webm";
      topic: string;
    }) {
      const id = `web_rec_${crypto.randomUUID().slice(0, 12)}`;
      activeId = id;
      activeFileName = buildRecordingFilename(params.topic, params.extension);
      chunks = [];
      totalBytes = 0;
      softTriggered = false;
      hardExceeded = false;
      return {
        recording_id: id,
        file_name: activeFileName,
        extension: params.extension,
      };
    },

    async append(recordingId: string, blob: Blob) {
      if (recordingId !== activeId || blob.size === 0) return;
      if (totalBytes + blob.size > hardLimit) {
        hardExceeded = true;
        throw new Error(
          "録画サイズがメモリ保護上限を超えたため停止しました（この録画ファイルは保存できませんでした）",
        );
      }
      chunks.push(blob);
      totalBytes += blob.size;
      if (!softTriggered && totalBytes >= softLimit) {
        softTriggered = true;
        options.onSoftLimit?.(totalBytes);
      }
    },

    async finish(params: {
      recordingId: string;
      discard: boolean;
      durationMs: number;
      mimeType: string;
      extension: "mp4" | "webm";
    }) {
      if (params.recordingId !== activeId) {
        return { saved: false, file_path: null, file_name: null, bytes_written: 0 };
      }
      const capturedChunks = chunks;
      const bytes = totalBytes;
      const exceeded = hardExceeded;
      const fileName = activeFileName.replace(/\.(mp4|webm)$/i, `.${params.extension}`);
      activeId = null;
      chunks = [];
      totalBytes = 0;

      if (params.discard || exceeded || capturedChunks.length === 0 || bytes === 0) {
        return { saved: false, file_path: null, file_name: null, bytes_written: 0 };
      }
      const mime = params.mimeType || (params.extension === "mp4" ? "video/mp4" : "video/webm");
      let outBlob = new Blob(capturedChunks, { type: mime });
      if (params.extension === "mp4" && params.durationMs > 0 && typeof outBlob.slice === "function") {
        try {
          outBlob = await patchMp4BlobDuration(outBlob, params.durationMs, mime);
        } catch {
          // Fallback to unpatched blob if slicing/patching fails.
        }
      }
      const url = URL.createObjectURL(outBlob);
      const a = document.createElement("a");
      a.href = url;
      a.download = fileName;
      a.style.display = "none";
      document.body.appendChild(a);
      a.click();
      a.remove();
      window.setTimeout(() => URL.revokeObjectURL(url), 10_000);

      return {
        saved: true,
        file_path: null,
        file_name: fileName,
        bytes_written: outBlob.size,
      };
    },
  };
}
