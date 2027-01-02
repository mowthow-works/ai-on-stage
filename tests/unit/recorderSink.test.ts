import { describe, expect, it, vi } from "vitest";
import { buildRecordingFilename, createWebRecordingSink } from "../../ui/web/recorderSink";

describe("web recorderSink", () => {
  it("builds sanitized filenames with matching extension", () => {
    const dt = new Date(2027, 0, 2, 9, 5, 6);
    const name = buildRecordingFilename("テスト: お題 / 舞台?", "webm", dt);
    expect(name).toBe("ai-on-stage-テスト_お題_舞台-20270102-090506.webm");
  });

  it("triggers softLimit callback and rejects chunks exceeding hardLimit", async () => {
    const onSoftLimit = vi.fn();
    const sink = createWebRecordingSink({
      softLimitBytes: 10,
      hardLimitBytes: 18,
      onSoftLimit,
    });
    const started = await sink.start({
      threadId: "t1",
      mode: "live",
      mimeType: "video/webm",
      extension: "webm",
      topic: "Topic",
    });

    await sink.append(started.recording_id, new Blob([new Uint8Array(6)]));
    expect(onSoftLimit).not.toHaveBeenCalled();

    await sink.append(started.recording_id, new Blob([new Uint8Array(6)]));
    expect(onSoftLimit).toHaveBeenCalledTimes(1);

    await expect(
      sink.append(started.recording_id, new Blob([new Uint8Array(10)])),
    ).rejects.toThrow(/メモリ保護上限/);

    const finished = await sink.finish({
      recordingId: started.recording_id,
      discard: false,
      durationMs: 1000,
      mimeType: "video/webm",
      extension: "webm",
    });
    expect(finished.saved).toBe(false);
  });
});
