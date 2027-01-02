import { describe, expect, it, vi } from "vitest";
import {
  buildRecordingFilename,
  createWebRecordingSink,
  patchMp4BlobDuration,
  patchMp4MoovDuration,
} from "../../ui/web/recorderSink";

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

  it("patches MP4 moov mvhd/tkhd/mdhd v1 durations so players enable seeking", () => {
    const writeBe32 = (arr: Uint8Array, off: number, val: number) => {
      new DataView(arr.buffer, arr.byteOffset, arr.byteLength).setUint32(off, val, false);
    };
    const putTag = (arr: Uint8Array, off: number, tag: string) => {
      for (let i = 0; i < 4; i++) arr[off + i] = tag.charCodeAt(i);
    };

    const mvhd = new Uint8Array(44);
    writeBe32(mvhd, 0, 44);
    putTag(mvhd, 4, "mvhd");
    mvhd[8] = 1;
    writeBe32(mvhd, 28, 1000);

    const mdhd = new Uint8Array(44);
    writeBe32(mdhd, 0, 44);
    putTag(mdhd, 4, "mdhd");
    mdhd[8] = 1;
    writeBe32(mdhd, 28, 30000);

    const mdia = new Uint8Array(8 + mdhd.length);
    writeBe32(mdia, 0, mdia.length);
    putTag(mdia, 4, "mdia");
    mdia.set(mdhd, 8);

    const tkhd = new Uint8Array(44);
    writeBe32(tkhd, 0, 44);
    putTag(tkhd, 4, "tkhd");
    tkhd[8] = 1;

    const trak = new Uint8Array(8 + tkhd.length + mdia.length);
    writeBe32(trak, 0, trak.length);
    putTag(trak, 4, "trak");
    trak.set(tkhd, 8);
    trak.set(mdia, 8 + tkhd.length);

    const moov = new Uint8Array(8 + mvhd.length + trak.length);
    writeBe32(moov, 0, moov.length);
    putTag(moov, 4, "moov");
    moov.set(mvhd, 8);
    moov.set(trak, 8 + mvhd.length);

    const ftyp = new Uint8Array(16);
    writeBe32(ftyp, 0, 16);
    putTag(ftyp, 4, "ftyp");

    const mp4 = new Uint8Array(ftyp.length + moov.length);
    mp4.set(ftyp, 0);
    mp4.set(moov, ftyp.length);

    expect(patchMp4MoovDuration(mp4, 12_500)).toBe(true);
    const dv = new DataView(mp4.buffer);
    const mvhdOff = 16 + 8;
    expect(dv.getUint32(mvhdOff + 36, false)).toBe(12_500);
    const tkhdOff = mvhdOff + 44 + 8;
    expect(dv.getUint32(tkhdOff + 40, false)).toBe(12_500);
    const mdhdOff = tkhdOff + 44 + 8;
    expect(dv.getUint32(mdhdOff + 36, false)).toBe(375_000);
  });

  it("derives actual media duration from moof tfdt+trun instead of inflated wall-clock durationMs", async () => {
    const writeBe32 = (arr: Uint8Array, off: number, val: number) => {
      new DataView(arr.buffer, arr.byteOffset, arr.byteLength).setUint32(off, val, false);
    };
    const putTag = (arr: Uint8Array, off: number, tag: string) => {
      for (let i = 0; i < 4; i++) arr[off + i] = tag.charCodeAt(i);
    };
    const box = (tag: string, ...parts: Uint8Array[]) => {
      const total = 8 + parts.reduce((s, p) => s + p.length, 0);
      const out = new Uint8Array(total);
      writeBe32(out, 0, total);
      putTag(out, 4, tag);
      let off = 8;
      for (const p of parts) {
        out.set(p, off);
        off += p.length;
      }
      return out;
    };

    const mvhd = new Uint8Array(44);
    writeBe32(mvhd, 0, 44);
    putTag(mvhd, 4, "mvhd");
    mvhd[8] = 1;
    writeBe32(mvhd, 28, 1000);

    const makeTrak = (trackId: number, timescale: number, mdiaFirst = false) => {
      const tkhd = new Uint8Array(44);
      writeBe32(tkhd, 0, 44);
      putTag(tkhd, 4, "tkhd");
      tkhd[8] = 1;
      writeBe32(tkhd, 28, trackId);

      const mdhd = new Uint8Array(44);
      writeBe32(mdhd, 0, 44);
      putTag(mdhd, 4, "mdhd");
      mdhd[8] = 1;
      writeBe32(mdhd, 28, timescale);

      const mdia = box("mdia", mdhd);
      return mdiaFirst ? box("trak", mdia, tkhd) : box("trak", tkhd, mdia);
    };

    const mehd = new Uint8Array(20);
    writeBe32(mehd, 0, 20);
    putTag(mehd, 4, "mehd");
    mehd[8] = 1;

    // Place track 2's mdia before tkhd to verify track-id pre-resolution works regardless of box order.
    const moov = box("moov", mvhd, makeTrak(1, 30000), makeTrak(2, 48000, true), box("mvex", mehd));

    // Build a moof with track 1 ending at 15.080s (452400 / 30000) and track 2 ending at 3.300s (158400 / 48000).
    const makeTraf = (trackId: number, baseTicks: number, sampleDurs: number[]) => {
      const tfhd = new Uint8Array(16);
      writeBe32(tfhd, 0, 16);
      putTag(tfhd, 4, "tfhd");
      writeBe32(tfhd, 12, trackId);

      const tfdt = new Uint8Array(20);
      writeBe32(tfdt, 0, 20);
      putTag(tfdt, 4, "tfdt");
      tfdt[8] = 1;
      writeBe32(tfdt, 16, baseTicks);

      const trun = new Uint8Array(16 + sampleDurs.length * 4);
      writeBe32(trun, 0, trun.length);
      putTag(trun, 4, "trun");
      trun[10] = 0x01; // flags = 0x000100 (sample-duration-present)
      writeBe32(trun, 12, sampleDurs.length);
      sampleDurs.forEach((d, idx) => writeBe32(trun, 16 + idx * 4, d));

      return box("traf", tfhd, tfdt, trun);
    };

    const moof = box(
      "moof",
      makeTraf(1, 450_000, [1000, 1400]), // 452400 / 30000 = 15080ms
      makeTraf(2, 156_000, [1200, 1200]), // 158400 / 48000 = 3300ms
    );
    const mdat = box("mdat", new Uint8Array(32));
    const ftyp = box("ftyp", new Uint8Array(8));

    const blob = new Blob([ftyp, moov, moof, mdat], { type: "video/mp4" });
    // Pass inflated wall-clock 35_371ms; patched header must use actual 15_080ms (and 3_300ms for track 2).
    const patched = await patchMp4BlobDuration(blob, 35_371, "video/mp4");
    const out = new Uint8Array(
      await new Promise<ArrayBuffer>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(reader.result as ArrayBuffer);
        reader.onerror = () => reject(reader.error);
        reader.readAsArrayBuffer(patched);
      }),
    );
    const dv = new DataView(out.buffer);
    const mvhdOff = ftyp.length + 8;
    expect(dv.getUint32(mvhdOff + 36, false)).toBe(15_080);
    // Track 2 has mdia (8 + 44) before tkhd (44); its mdhd duration must be 3300ms * 48000 / 1000 = 158400.
    const trak1Len = 8 + 44 + 8 + 44;
    const trak2Off = mvhdOff + 44 + trak1Len;
    const trak2MdhdOff = trak2Off + 8 + 8;
    expect(dv.getUint32(trak2MdhdOff + 36, false)).toBe(158_400);
  });
});
