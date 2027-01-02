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
      const outBlob = new Blob(capturedChunks, { type: mime });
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
