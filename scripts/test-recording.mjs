import assert from "node:assert/strict";
import { stat } from "node:fs/promises";

const click = (p, name) => p.getByRole("button", { name, exact: true }).click();
const visible = (p, selector) => p.locator(selector).waitFor({ state: "visible" });

export async function testRecording(browser, manager, invite, page) {
  const creatorCtx = await browser.newContext({
    viewport: { width: 1280, height: 720 },
    acceptDownloads: true,
  });
  const viewerCtx = await browser.newContext({
    viewport: { width: 1280, height: 720 },
  });
  try {
    const creator = await page(creatorCtx, invite);
    await creator.locator("[name=display_name]").fill("録画作成者");
    await click(creator, "参加を申請");
    await manager.locator("#requests article").filter({ hasText: "録画作成者" }).getByText("フル参加").click();
    await visible(creator, "#stage-grid");

    const viewer = await page(viewerCtx, invite);
    await viewer.locator("[name=display_name]").fill("録画閲覧者");
    await click(viewer, "参加を申請");
    await manager.locator("#requests article").filter({ hasText: "録画閲覧者" }).getByText("フル参加").click();
    await visible(viewer, "#stage-grid");

    // In lobby, recording button must stay hidden (v1 is stage-only).
    assert.equal(await creator.locator("#btn-live-record-toggle").isVisible(), false);

    // Create thread and enter stage.
    await creator.locator("#topic-input").fill("録画テスト舞台");
    await click(creator, "スレッド作成");
    await creator.locator("#thread-title").filter({ hasText: "録画テスト舞台" }).waitFor();
    const threadUrl = creator.url();

    await viewer.goto(threadUrl);
    await viewer.locator("#thread-title").filter({ hasText: "録画テスト舞台" }).waitFor();

    // Creator on PC sees record button & quality selector; viewer does not.
    await visible(creator, "#btn-live-record-toggle");
    await visible(creator, "#web-rec-quality");
    assert.equal(await viewer.locator("#btn-live-record-toggle").isVisible(), false);
    assert.equal(await viewer.locator("#web-rec-quality").isVisible(), false);

    // Select high quality, start recording, post a message, verify remote "🔴 録画中" on viewer.
    await creator.locator("#web-rec-quality").selectOption("high");
    await creator.locator("#btn-live-record-toggle").click();
    await creator.locator("#rec-status-pill").filter({ hasText: "🔴 REC" }).waitFor();
    await viewer.locator("#rec-status-pill").filter({ hasText: "🔴 録画中" }).waitFor();

    // Viewer on mobile viewport still sees remote "🔴 録画中".
    await viewer.setViewportSize({ width: 390, height: 844 });
    await viewer.locator("#rec-status-pill").filter({ hasText: "🔴 録画中" }).waitFor();
    await viewer.setViewportSize({ width: 1280, height: 720 });

    // Post during recording so Canvas captures live speech display.
    await creator.locator("#post-body-input").fill("録画テストの発言です");
    await creator.locator("#btn-submit-post").click();
    await creator.waitForTimeout(2300);

    // Switch to immersive mode and stop recording from immersive FAB -> verify downloaded video file.
    await creator.locator("#btn-toggle-immersive").click();
    await visible(creator, "#btn-immersive-record");
    const download1Promise = creator.waitForEvent("download");
    await creator.locator("#btn-immersive-record").click();
    const download1 = await download1Promise;
    assert.match(download1.suggestedFilename(), /^ai-on-stage-.*\.(mp4|webm)$/);
    const file1Path = await download1.path();
    assert.ok(file1Path);
    const file1Stat = await stat(file1Path);
    assert.ok(file1Stat.size > 1024, `Expected recorded video > 1KB, got ${file1Stat.size}`);

    await creator.locator("#btn-immersive-exit").click();
    await viewer.locator("#rec-status-pill").waitFor({ state: "hidden" });

    // Start recording again, then navigate back to lobby -> auto-stops and downloads cleanly.
    await creator.locator("#btn-live-record-toggle").click();
    await creator.locator("#rec-status-pill").filter({ hasText: "🔴 REC" }).waitFor();
    await creator.waitForTimeout(2200);
    const download2Promise = creator.waitForEvent("download");
    await creator.locator("#btn-back-to-lobby").click();
    const download2 = await download2Promise;
    const file2Path = await download2.path();
    assert.ok(file2Path);
    assert.ok((await stat(file2Path)).size > 1024);
    await viewer.locator("#rec-status-pill").waitFor({ state: "hidden" });

    // On mobile viewport, even creator has recording button hidden and sees OS screen recording hint in "⋯".
    await creator.goto(threadUrl);
    await creator.locator("#thread-title").filter({ hasText: "録画テスト舞台" }).waitFor();
    await creator.setViewportSize({ width: 390, height: 844 });
    await creator.waitForFunction(() => document.body.classList.contains("web-compact"));
    assert.equal(await creator.locator("#btn-live-record-toggle").isVisible(), false);
    assert.equal(await creator.locator("#web-rec-quality").isVisible(), false);
    await creator.locator("#btn-web-more").click();
    await visible(creator, "#web-mobile-rec-hint");
    await creator.setViewportSize({ width: 1280, height: 720 });
    await creator.waitForFunction(() => !document.body.classList.contains("web-compact"));

    // Regression 1: Switching stage while start_recording is pending cancels startup and releases late lease.
    let releaseStart;
    const startGate = new Promise((r) => { releaseStart = r; });
    let startPaused = false;
    await creator.route("**/api", async (route) => {
      const body = route.request().postData() ?? "";
      if (!startPaused && body.includes('"start_recording"')) {
        startPaused = true;
        await startGate;
      }
      await route.continue();
    });
    await creator.locator("#btn-live-record-toggle").click();
    await creator.waitForTimeout(150);
    await creator.locator("#btn-back-to-lobby").click();
    await creator.waitForFunction(() => !location.hash.startsWith("#stage/"));
    releaseStart();
    await creator.waitForTimeout(450);
    await creator.unroute("**/api");
    assert.equal(await creator.locator("#rec-status-pill").isVisible(), false);
    assert.equal(await viewer.locator("#rec-status-pill").isVisible(), false);

    // Regression 2: Switching immediately after clicking stop waits for local save download to finish.
    await creator.goto(threadUrl);
    await creator.locator("#thread-title").filter({ hasText: "録画テスト舞台" }).waitFor();
    await creator.locator("#btn-live-record-toggle").click();
    await creator.locator("#rec-status-pill").filter({ hasText: "🔴 REC" }).waitFor();
    await creator.waitForTimeout(2200);
    const download3Promise = creator.waitForEvent("download");
    await creator.locator("#btn-live-record-toggle").click();
    await creator.locator("#btn-back-to-lobby").click();
    const download3 = await download3Promise;
    assert.ok((await stat(await download3.path())).size > 1024);

    // Regression 3: Hanging heartbeat_recording triggers local expiry guard and auto-stops with download.
    const hangCtx = await browser.newContext({
      viewport: { width: 1280, height: 720 },
      acceptDownloads: true,
      storageState: await creatorCtx.storageState(),
    });
    try {
      const hangPage = await hangCtx.newPage();
      hangPage.setDefaultTimeout(9500);
      await hangPage.addInitScript(() => {
        window.__STAGE_REC_LIMITS__ = { heartbeatMs: 400, leaseTtlMs: 1400 };
      });
      await hangPage.route("**/api", async (route) => {
        const body = route.request().postData() ?? "";
        if (body.includes('"heartbeat_recording"')) {
          return; // Intentionally hang heartbeat without response.
        }
        await route.continue();
      });
      await hangPage.goto(threadUrl);
      await hangPage.locator("#thread-title").filter({ hasText: "録画テスト舞台" }).waitFor();
      const download4Promise = hangPage.waitForEvent("download");
      await hangPage.locator("#btn-live-record-toggle").click();
      await hangPage.locator("#rec-status-pill").filter({ hasText: "🔴 REC" }).waitFor();
      const download4 = await download4Promise;
      assert.ok((await stat(await download4.path())).size > 0);
      await hangPage.locator("#rec-status-pill").waitFor({ state: "hidden" });
    } finally {
      await hangCtx.close();
    }

    // Regression 4: While target snapshot is pending during transition, recording button must be hidden/disabled.
    await creator.goto(threadUrl);
    await creator.locator("#thread-title").filter({ hasText: "録画テスト舞台" }).waitFor();
    let releaseSnap;
    const snapGate = new Promise((r) => { releaseSnap = r; });
    let snapHeld = false;
    await creator.route("**/snapshot", async (route) => {
      if (!snapHeld) {
        snapHeld = true;
        await snapGate;
      }
      await route.continue();
    });
    await creator.locator("#btn-back-to-lobby").click();
    await creator.waitForTimeout(150);
    assert.equal(await creator.locator("#btn-live-record-toggle").isVisible(), false);
    releaseSnap();
    await creator.waitForFunction(() => !location.hash.startsWith("#stage/"));
    await creator.unroute("**/snapshot");

    // Regression 5: Moderator closing post with WAV must finish playing before recording auto-stops and downloads.
    const makeWav = (ms, emotion = "happy") => {
      const b = Buffer.alloc(44 + 48 * ms);
      b.write("RIFF");
      b.writeUInt32LE(b.length - 8, 4);
      b.write("WAVEfmt ", 8);
      b.writeUInt32LE(16, 16);
      b.writeUInt16LE(1, 20);
      b.writeUInt16LE(1, 22);
      b.writeUInt32LE(24000, 24);
      b.writeUInt32LE(48000, 28);
      b.writeUInt16LE(2, 32);
      b.writeUInt16LE(16, 34);
      b.write("data", 36);
      b.writeUInt32LE(b.length - 44, 40);
      for (let i = 44; i + 1 < b.length; i += 2) {
        b.writeInt16LE(Math.round(Math.sin(i * 0.04) * 4200), i);
      }
      return { wav_base64: b.toString("base64"), emotion };
    };
    await click(manager, "AIを招待");
    await visible(manager, "#aiInvite");
    const aiInviteText = await manager.locator("#aiInvite").inputValue();
    const mcpUrl = aiInviteText.match(/MCP URL (\S+)/)[1];
    const aiToken = aiInviteText.match(/Authorization: Bearer (\S+)/)[1];
    let aiSessionId;
    const mcpCall = async (name, args = {}) => {
      const r = await fetch(mcpUrl, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: "Bearer " + aiToken },
        body: JSON.stringify({
          jsonrpc: "2.0",
          id: 1,
          method: "tools/call",
          params: { name, arguments: aiSessionId ? { session_id: aiSessionId, ...args } : args },
        }),
      });
      const out = (await r.json()).result;
      assert.ok(out?.structuredContent, name + " failed: " + JSON.stringify(out));
      return out.structuredContent;
    };
    const joinedAi = await mcpCall("board_join", { display_name: "閉会司会AI" });
    aiSessionId = joinedAi.session_id;
    await manager.locator("#requests article").filter({ hasText: "閉会司会AI" }).getByText("フル参加").click();
    const resumedAi = await mcpCall("board_resume", {
      event_id: joinedAi.event_id,
      generation: joinedAi.generation,
    });
    aiSessionId = resumedAi.session_id;
    await creator.locator("#relay-first-select option").filter({ hasText: "閉会司会AI" }).waitFor({ state: "attached" });
    if (await creator.locator("body.immersive-mode").count()) {
      await creator.keyboard.press("Escape");
      await creator.locator("body:not(.immersive-mode)").waitFor();
    }
    if (await creator.locator("#sidebar.collapsed").count()) {
      await creator.locator("#btn-toggle-sidebar").click();
      await creator.locator("#sidebar:not(.collapsed)").waitFor();
    }
    const aiPid = await creator.locator("#relay-first-select option").filter({ hasText: "閉会司会AI" }).getAttribute("value");
    await creator.locator("#topic-input").fill("閉会読み上げ録画テスト");
    await creator.locator("#relay-first-select").selectOption(aiPid);
    await click(creator, "▶ 会話を始める");
    await creator.locator("#thread-title").filter({ hasText: "閉会読み上げ録画テスト" }).waitFor();
    const closeTid = creator.url().split("#stage/")[1];
    await creator.evaluate(() => {
      window.__closeAudioLog = { startedAt: 0, endedAt: 0, durationMs: 0, recStoppedAt: 0 };
      const origStart = AudioBufferSourceNode.prototype.start;
      AudioBufferSourceNode.prototype.start = function (...args) {
        if (this.buffer && this.buffer.duration >= 2.0) {
          window.__closeAudioLog.startedAt = Date.now();
          window.__closeAudioLog.durationMs = Math.round(this.buffer.duration * 1000);
          this.addEventListener("ended", () => {
            window.__closeAudioLog.endedAt = Date.now();
          });
        }
        return origStart.apply(this, args);
      };
      const origRecStop = MediaRecorder.prototype.stop;
      MediaRecorder.prototype.stop = function (...args) {
        window.__closeAudioLog.recStoppedAt = Date.now();
        return origRecStop.apply(this, args);
      };
    });
    await creator.locator("#enableVoice").click();
    await creator.locator("#btn-live-record-toggle").click();
    await creator.locator("#rec-status-pill").filter({ hasText: "🔴 REC" }).waitFor();
    await creator.waitForTimeout(800);

    const turn = await mcpCall("board_wait_for_turn", { wait_seconds: 5 });
    assert.equal(turn.thread_id, closeTid);
    const closeDownloadPromise = creator.waitForEvent("download");
    closeDownloadPromise.catch(() => {});
    await mcpCall("board_post", {
      thread_id: closeTid,
      turn_id: turn.turn_id,
      body: "[happy] それでは本日の放送を閉会します。ご視聴ありがとうございました！",
      action: "close",
      audio_segments: [makeWav(2500, "happy")],
    });
    // Closing bubble must appear with emotion tag stripped while recording stays active.
    const bubbleLoc = creator.locator(".char-bubble:not(.hidden) .char-bubble-text");
    await bubbleLoc.waitFor({ state: "visible" });
    const bubbleText = await bubbleLoc.textContent();
    assert.equal(bubbleText, "それでは本日の放送を閉会します。ご視聴ありがとうございました！");
    assert.equal(await creator.locator("#rec-status-pill").isVisible(), true);

    const closeDownload = await closeDownloadPromise;
    assert.ok((await stat(await closeDownload.path())).size > 0);
    await creator.locator("#rec-status-pill").waitFor({ state: "hidden" });

    const audioLog = await creator.evaluate(() => window.__closeAudioLog);
    assert.ok(audioLog.startedAt > 0, "closing WAV must actually play");
    assert.ok(audioLog.endedAt >= audioLog.startedAt + 2200, `closing WAV was cut short: ${audioLog.endedAt - audioLog.startedAt}ms`);
    assert.ok(audioLog.recStoppedAt > 0, "MediaRecorder.stop() must be observed");
    assert.ok(
      audioLog.recStoppedAt >= audioLog.endedAt,
      `recording stopped before closing WAV ended: recStoppedAt=${audioLog.recStoppedAt}, audioEndedAt=${audioLog.endedAt}`,
    );

    console.log("Web stage recording, remote REC indicator, download, race guards, closing speech drain, and mobile hint OK");
  } finally {
    await creatorCtx.close();
    await viewerCtx.close();
  }
}
