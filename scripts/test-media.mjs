import assert from "node:assert/strict";
function wav(ms, silent = false, emotion = "neutral") {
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
  for (let i = 44; i < b.length; i += 2)
    if (!silent && i % 24000 < 14000) b.writeInt16LE(Math.round(Math.sin(i * 0.04) * 5200), i);
  return { wav_base64: b.toString("base64"), emotion };
}
const speechSelector = ".char-bubble:not(.hidden) .char-bubble-text, #subtitle:not(.hidden) #subtitle-text, #stage-subtitle:not(.hidden) #stage-subtitle-text";
const speech = (page) => page.locator(speechSelector);

export async function testMedia(manager, pages, base, first, otherStage, shared = false) {
  const items = shared ? "#res-list" : "#items";
  const owner = async (action, args = {}) => {
    const r = await manager.request.post(base + "/admin", {
      data: { action, ...args },
      headers: { Origin: base },
    });
    assert.equal(r.status(), 200, action);
    return r.json();
  };
  const { token } = await owner("issue_ai");
  let session_id;
  async function ai(name, args) {
    const r = await fetch(base + "/mcp", {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: "Bearer " + token },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: { name: "board_" + name, arguments: { session_id, ...args } },
      }),
    });
    const result = (await r.json()).result;
    assert.ok(result?.structuredContent, name + " " + result?.content?.[0]?.text);
    return result.structuredContent;
  }
  const m = await ai("join", { display_name: "Media", avatar_revision: "r1" });
  session_id = m.session_id;
  const { event_id, participant_id, generation } = m;
  await owner("full", { event_id, participant_id, generation });
  const sprites = await manager.evaluate(() =>
    ["neutral", "serious"].flatMap((emotion) => ["closed", "open"].map((mouth) => {
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 32;
      const c = canvas.getContext("2d");
      c.fillStyle = emotion === "serious" ? "lime" : mouth === "closed" ? "blue" : "red";
      c.fillRect(0, 0, 32, 32);
      return { mouth, emotion, data_base64: canvas.toDataURL().split(",")[1] };
    })),
  );
  await ai("upload_avatar", { revision: "r1", sprites });
  const thread_id = first.split("#stage/")[1];
  await ai("join_thread", { thread_id });
  for (const [i, p] of pages.entries()) {
    await p.locator(':is(.actor,.stage-card) img[src^="blob:"]').waitFor();
    if (!shared) await p.locator("#custom").click();
    await p.locator("#enableVoice").click();
    if (!shared) await p.locator("#settings button.primary").click();
    await p.evaluate(() => {
      window.starts = [];
      window.audioSlots = [];
      window.speechChanges = [];
      let last = null;
      new MutationObserver(() => {
        const text = document.querySelector(".char-bubble:not(.hidden) .char-bubble-text, #subtitle:not(.hidden) #subtitle-text, #stage-subtitle:not(.hidden) #stage-subtitle-text")
          ?.textContent ?? null;
        if (last === text) return;
        last = text;
        window.speechChanges.push({ text, audioTime: window.stageAudioContext?.currentTime });
      }).observe(document.querySelector("#stage, #stage-pane"), {
        subtree: true,
        attributes: true,
        attributeFilter: ["class"],
        childList: true,
      });
      window.stops = [];
      window.withdrawnEnds = [];
      const stop = AudioBufferSourceNode.prototype.stop;
      AudioBufferSourceNode.prototype.stop = function (...args) {
        window.stops.push(Date.now());
        if (window.stops.length === 1) {
          // Deliver this cancelled source's completion while the next source is playing.
          const ended = this.onended;
          this.onended = (event) => window.withdrawnEnds.push(() => ended.call(this, event));
        }
        return stop.call(this, ...args);
      };
      window.mouths = [];
      const orig = AudioBufferSourceNode.prototype.start;
      AudioBufferSourceNode.prototype.start = function (when, offset = 0) {
        window.stageAudioContext = this.context;
        window.audioSlots.push({ start: when, end: when + this.buffer.duration - offset });
        window.starts.push(Math.round(Date.now() + 1000 * (when - this.context.currentTime)));
        return orig.call(this, when, offset);
      };
      new MutationObserver(() => {
        const img = document.querySelector(':is(.actor,.stage-card) img[src^="blob:"]');
        if (img) window.mouths.push([img.dataset.mouth, img.src]);
      }).observe(document.querySelector("#actors, #stage-grid"), {
        subtree: true,
        attributes: true,
        attributeFilter: ["src"],
      });
    });
    const cdp = await p.context().newCDPSession(p);
    await cdp.send("Network.enable");
    await cdp.send("Network.emulateNetworkConditions", {
      offline: false,
      latency: i ? 120 : 10,
      downloadThroughput: i ? 350000 : 1500000,
      uploadThroughput: 1000000,
    });
  }
  await manager.bringToFront();
  const before = Date.now();
  const post = (body, ms) => ai("post", { thread_id, body, audio_segments: [wav(ms)] });
  await post("first", 1800);
  assert.equal((await post("second", 800)).pending, true);
  await Promise.all(pages.map((p) => p.waitForFunction(() => window.starts.length >= 2)));
  await pages[0].waitForTimeout(1200);
  const times = [];
  for (const p of pages) {
    const { starts, mouths, state } = await p.evaluate(() => ({
      starts: window.starts,
      mouths: window.mouths,
      state: document.visibilityState,
    }));
    console.log(
      "Media ms since request",
      starts.map((n) => n - before),
      state,
      "mouth changes",
      mouths.length,
    );
    assert.equal(starts.length, 2);
    assert.ok(starts[1] - starts[0] >= 1750);
    assert.ok(mouths.some(([m]) => m === "open") && new Set(mouths.map((v) => v[1])).size >= 2);
    times.push(starts);
  }
  const removable = await post("withdraw audio", 2300);
  await Promise.all(pages.map((p) => p.waitForFunction(() => window.starts.length === 3)));
  await Promise.all(pages.map((p) => speech(p).filter({ hasText: "withdraw audio" }).waitFor()));
  await ai("retract_post", { thread_id, post_id: removable.post_id });
  for (const p of pages) {
    await p.waitForFunction(() => window.stops.length > 0);
    assert.ok(await p.evaluate(() => window.stops[0] - window.starts[2] < 2300));
    await p.locator(items).getByText(shared ? "取消済" : "（撤回済み）").waitFor();
    await speech(p).waitFor({ state: "hidden" });
  }

  const long = "長い発話の途中で次の投稿が届いても字幕を表示し続けます。".repeat(3);
  const longSegments = [wav(450, true), ...[1200, 3000, 3000, 3200].map((ms) => wav(ms))];
  await ai("post", { thread_id, body: long, audio_segments: longSegments });
  await Promise.all(pages.map(async (p) => {
    await speech(p).filter({ hasText: long }).waitFor();
    await p.waitForFunction(() => window.withdrawnEnds.length > 0);
    await p.evaluate(() => window.withdrawnEnds.splice(0).forEach((ended) => ended()));
    assert.equal(await speech(p).textContent(), long);
  }));
  const queued = await ai("post", { thread_id, body: "長い発話の途中に到着した投稿" });
  for (const p of pages) {
    await p.locator(items).getByText("長い発話の途中に到着した投稿").waitFor();
    assert.equal(await speech(p).textContent(), long);
  }
  await ai("retract_post", { thread_id, post_id: queued.post_id });
  assert.equal((await post("次の音声", 1700)).pending, true);
  await Promise.all(pages.map(async (p) => {
    await p.waitForFunction(() => window.stageAudioContext.currentTime >= window.audioSlots[4].start + 8.8);
    assert.equal(await speech(p).textContent(), long);
    await speech(p).filter({ hasText: "次の音声" }).waitFor();
    await speech(p).waitFor({ state: "hidden" });
    const { slots, changes } = await p.evaluate(() => ({
      slots: window.audioSlots,
      changes: window.speechChanges,
    }));
    const firstDisplay = changes.findIndex((change) => change.text === long);
    const nextDisplay = changes.find((change) => change.text === "次の音声");
    const aligns = (actual, expected, label) => {
      assert.ok(actual - expected >= -0.025 && actual - expected < 0.3, `${label}: ${actual} vs ${expected}`);
    };
    aligns(changes[firstDisplay].audioTime, slots[4].start, "subtitle skips the silent lead-in");
    assert.ok(changes[firstDisplay + 1].audioTime >= slots[7].end - 0.025, "no display gap between WAV segments");
    aligns(nextDisplay.audioTime, slots[8].start, "next bubble aligns to audio start");
    aligns(changes.at(-1).audioTime, slots[8].end, "bubble clears at end");
    if (!shared) await p.locator("#custom").click();
    await p.locator("#voice").selectOption("mute");
    if (!shared) await p.locator("#settings button.primary").click();
  }));
  for (let i = 0; i < 2; i++) assert.ok(Math.abs(times[0][i] - times[1][i]) < 200);
  if (process.env.STAGE_TEST_TTS === "1") {
    const p = pages[0];
    const mode = async (name) => {
      if (!shared) await p.locator("#custom").click();
      await p.locator("#voice").selectOption(name);
      if (!shared) await p.locator("#settings button.primary").click();
    };
    p.on("console", (msg) => {
      if (/Content Security Policy|Refused to|blocked by/i.test(msg.text()))
        console.log("TTS policy", msg.text().slice(0, 160));
    });
    p.on("requestfailed", (r) => {
      if (new URL(r.url()).origin !== base) console.log("TTS model failed", new URL(r.url()).hostname);
    });
    await p.evaluate(() => {
      window.tts = [];
      window.ttsInputs = [];
      const send = Worker.prototype.postMessage;
      Worker.prototype.postMessage = function (message, ...options) {
        if (message.type === "synthesize") window.ttsInputs.push(message.text);
        return send.call(this, message, ...options);
      };
      const start = AudioBufferSourceNode.prototype.start;
      AudioBufferSourceNode.prototype.start = function (...args) {
        window.tts.push({
          at: Math.max(args[0] ?? 0, this.context.currentTime),
          duration: this.buffer.duration,
          audible: this.buffer.getChannelData(0).some((x) => Math.abs(x) > 0.001),
        });
        return start.apply(this, args);
      };
    });
    await mode("chibi");
    const tagsOnly = "[gentle] [serious]";
    const skipped = await ai("post", { thread_id, body: tagsOnly });
    await speech(p).filter({ hasText: tagsOnly }).waitFor();
    const normalBody = "[serious] こんにちは。[happy] 確認します。";
    const normalText = "こんにちは。 確認します。";
    const normal = await ai("post", { thread_id, body: normalBody });
    await ai("post", { thread_id, body: "次のお話です。" });
    await p.waitForFunction(() => window.tts.length >= 2 || document.querySelector("#enableVoice").textContent.includes("できません"), null, { timeout: 30000 });
    assert.ok(await p.evaluate(() => window.tts[0]?.audible), "cold chibi synthesis failed");
    assert.deepEqual(await p.evaluate(() => window.ttsInputs), [normalText, "次のお話です。"]);
    await p.waitForFunction(() => window.speechChanges.some((change) => change.text === "次のお話です。"));
    await p.locator(items).getByText(normalBody, { exact: true }).waitFor();

    await mode("original");
    await p.route("**/media/*", async (route) => {
      await new Promise((resolve) => setTimeout(resolve, 1350));
      await route.continue().catch(() => {});
    });
    const fallbackBody = "[serious] 読み上げの確認です。[gentle]";
    const fallbackText = "読み上げの確認です。";
    const fallback = await post(fallbackBody, 3000);
    await p.waitForFunction(() => window.tts.length >= 3, null, { timeout: 30000 });
    await p.unroute("**/media/*");
    await p.waitForTimeout(3300);
    const results = await p.evaluate(() => window.tts);
    assert.equal(results.length, 3);
    assert.ok(results[1].audible && results[2].audible && results[2].duration !== 3);
    assert.deepEqual(await p.evaluate(() => window.ttsInputs), [normalText, "次のお話です。", fallbackText]);
    await p.waitForFunction((body) => window.speechChanges.some((change) => change.text === body), fallbackBody);
    await p.locator(items).getByText(fallbackBody, { exact: true }).waitFor();

    const originalBody = "[serious] 本人音声";
    const originalWav = wav(2400, false, "serious");
    const posting = ai("post", { thread_id, body: originalBody, audio_segments: [originalWav] });
    const wavResponse = await p.waitForResponse(async (response) => {
      const path = new URL(response.url()).pathname;
      return path.startsWith("/media/") && path === "/media/" + (await posting).audio_id;
    });
    assert.deepEqual(await wavResponse.body(), Buffer.from(originalWav.wav_base64, "base64"));
    await speech(p).filter({ hasText: originalBody }).waitFor();
    await p.waitForFunction((pid) => {
      const actor = [...document.querySelectorAll(".actor, .stage-card")].find((card) => (card.dataset.pid ?? card.dataset.participantId) === pid);
      const img = actor?.querySelector("img");
      if (!img?.complete || !img.naturalWidth) return false;
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 1;
      const c = canvas.getContext("2d");
      c.drawImage(img, 0, 0, 1, 1);
      const [r, g, b] = c.getImageData(0, 0, 1, 1).data;
      return r === 0 && g === 255 && b === 0;
    }, participant_id);
    assert.equal(await p.evaluate(() => window.ttsInputs.length), 3);
    await ai("post", { thread_id, body: "本人音声のあとで読みます。" });
    await p.waitForFunction(() => window.tts.length >= 5, null, { timeout: 15000 });
    const [wavClip, synthesized] = await p.evaluate(() => window.tts.slice(3));
    assert.ok(Math.abs(wavClip.duration - 2.4) < 0.01);
    assert.ok(synthesized.audible && synthesized.at >= wavClip.at + wavClip.duration - 0.03);

    const refreshed = p.waitForResponse((response) =>
      new URL(response.url()).pathname === "/snapshot" && response.request().postDataJSON().thread_id === thread_id,
    );
    await ai("retract_post", { thread_id, post_id: skipped.post_id });
    const snapshot = await (await refreshed).json();
    const snapshotPost = (id) => snapshot.stage.posts.find((item) => item.post_id === id);
    assert.equal(snapshotPost(normal.post_id).speech_text, normalText);
    assert.equal(snapshotPost(normal.post_id).body, normalBody);
    assert.equal(snapshotPost(fallback.post_id).speech_text, fallbackText);
    assert.equal(snapshotPost(skipped.post_id).speech_text, "");
    assert.equal(snapshotPost(skipped.post_id).withdrawn, true);
    const history = await ai("read_thread", { thread_id });
    const saved = history.posts.find((item) => item.post_id === normal.post_id);
    assert.equal(saved.body, normalBody);
    assert.equal(Object.hasOwn(saved, "speech_text"), false);
    console.log("Tag-free chibi and delayed WAV fallback, raw history, original WAV and expression OK");
    await mode("mute");
  }
  if (shared) {
    const p = pages[0];
    const starts = () => p.evaluate(() => window.starts.length);
    const beforeMute = await starts();
    await post("無音でも吹き出し", 650);
    await speech(p).filter({ hasText: "無音でも吹き出し" }).waitFor();
    await speech(p).waitFor({ state: "hidden" });
    assert.equal(await starts(), beforeMute);
    await p.selectOption("#voice", "original");
    await post("移動したら停止", 4500);
    await speech(p).filter({ hasText: "移動したら停止" }).waitFor();
    const stops = await p.evaluate(() => window.stops.length);
    const select = title => p.locator(".thread-item").filter({ hasText: title }).click();
    await select("旅の話");
    await p.waitForFunction(n => window.stops.length > n, stops);
    await speech(p).waitFor({ state: "hidden" });
    await select("音楽の話");
    await p.locator(items).getByText("移動したら停止").waitFor();
    assert.equal(await starts(), beforeMute + 1);
    await p.selectOption("#voice", "mute");
    console.log("Muted text, switch cancellation and no replay OK");
  }
  // Exercise history beyond the initial 100-post stage snapshot.
  for (let i = 1; i <= 101; i++) await ai("post", { thread_id, body: "history-row-" + i });
  await Promise.all(
    pages.map((p) => p.locator(items).getByText("history-row-101", { exact: true }).waitFor()),
  );

  // Stop a separate thread during a long source, keeping the first thread available
  // for the reconnect and history checks that follow.
  const stopThread = otherStage.url().split("#stage/")[1];
  await ai("join_thread", { thread_id: stopThread });
  const click = (name) => otherStage.getByRole("button", { name, exact: true }).click();
  if (!shared) await otherStage.locator("#custom").click();
  await otherStage.locator("#enableVoice").click();
  if (!shared) await otherStage.locator("#settings button.primary").click();
  await otherStage.evaluate(() => {
    window.stopCalls = 0;
    const stop = AudioBufferSourceNode.prototype.stop;
    AudioBufferSourceNode.prototype.stop = function (...args) {
      window.stopCalls++;
      return stop.apply(this, args);
    };
  });
  await click("開始");
  await otherStage.getByRole("button", { name: "停止", exact: true }).waitFor();
  await ai("post", { thread_id: stopThread, body: "停止で表示を終了", audio_segments: [wav(6000)] });
  await speech(otherStage).filter({ hasText: "停止で表示を終了" }).waitFor();
  await click("停止");
  if (!shared) await otherStage.locator("#presence").filter({ hasText: "停止中" }).waitFor();
  await speech(otherStage).waitFor({ state: "hidden" });
  assert.ok(await otherStage.evaluate(() => window.stopCalls > 0));
  console.log("Long WAV, multi-segment display, queued post, withdrawal and relay stop OK");
}
