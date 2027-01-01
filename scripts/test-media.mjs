import assert from "node:assert/strict";
function wav(ms) {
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
    if (i % 24000 < 14000) b.writeInt16LE(Math.round(Math.sin(i * 0.04) * 5200), i);
  return { wav_base64: b.toString("base64"), emotion: "neutral" };
}
export async function testMedia(manager, pages, base, first) {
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
    ["closed", "open"].map((mouth) => {
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 32;
      const c = canvas.getContext("2d");
      c.fillStyle = mouth === "closed" ? "blue" : "red";
      c.fillRect(0, 0, 32, 32);
      return { mouth, emotion: "neutral", data_base64: canvas.toDataURL().split(",")[1] };
    }),
  );
  await ai("upload_avatar", { revision: "r1", sprites });
  const thread_id = first.split("#stage/")[1];
  await ai("join_thread", { thread_id });
  for (const [i, p] of pages.entries()) {
    await p.locator('.actor img[src^="blob:"]').waitFor();
    await p.locator("#custom").click();
    await p.locator("#enableVoice").click();
    await p.locator("#settings button.primary").click();
    await p.evaluate(() => {
      window.starts = [];
      window.stops = [];
      const stop = AudioBufferSourceNode.prototype.stop;
      AudioBufferSourceNode.prototype.stop = function (...args) {
        window.stops.push(Date.now());
        return stop.call(this, ...args);
      };
      window.mouths = [];
      const orig = AudioBufferSourceNode.prototype.start;
      AudioBufferSourceNode.prototype.start = function (when, ...args) {
        window.starts.push(Math.round(Date.now() + 1000 * (when - this.context.currentTime)));
        return orig.call(this, when, ...args);
      };
      new MutationObserver(() => {
        const img = document.querySelector('.actor img[src^="blob:"]');
        if (img) window.mouths.push([img.dataset.mouth, img.src]);
      }).observe(document.querySelector("#actors"), {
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
  await pages[0].waitForTimeout(600);
  await ai("retract_post", { thread_id, post_id: removable.post_id });
  for (const p of pages) {
    await p.waitForFunction(() => window.stops.length > 0);
    assert.ok(await p.evaluate(() => window.stops[0] - window.starts[2] < 2300));
    await p.locator("#items").getByText("（撤回済み）").waitFor();
    assert.equal(await p.locator("#subtitle").isVisible(), false);
    await p.locator("#custom").click();
    await p.locator("#voice").selectOption("mute");
    await p.locator("#settings button.primary").click();
  }
  for (let i = 0; i < 2; i++) assert.ok(Math.abs(times[0][i] - times[1][i]) < 200);
  if (process.env.STAGE_TEST_TTS === "1") {
    const p = pages[0];
    const mode = async (name) => {
      await p.locator("#custom").click();
      await p.locator("#voice").selectOption(name);
      await p.locator("#settings button.primary").click();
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
    await ai("post", { thread_id, body: "こんにちは。" });
    await ai("post", { thread_id, body: "次のお話です。" });
    await p.waitForFunction(() => window.tts.length >= 2 || document.querySelector("#enableVoice").textContent.includes("できません"), null, { timeout: 30000 });
    assert.ok(await p.evaluate(() => window.tts[0]?.audible), "cold chibi synthesis failed");
    await mode("original");
    await p.route("**/media/*", async (route) => {
      await new Promise((resolve) => setTimeout(resolve, 1350));
      await route.continue().catch(() => {});
    });
    await post("読み上げの確認です。", 3000);
    await p.waitForFunction(() => window.tts.length >= 3, null, { timeout: 30000 });
    await p.unroute("**/media/*");
    await p.waitForTimeout(3300);
    const results = await p.evaluate(() => window.tts);
    assert.equal(results.length, 3);
    assert.ok(results[1].audible && results[2].audible && results[2].duration !== 3);
    console.log("Cold chibi and delayed WAV fallback", results);
    await post("本人音声", 2400);
    await p.waitForFunction(() => window.tts.length === 4);
    await ai("post", { thread_id, body: "本人音声のあとで読みます。" });
    await p.waitForFunction(() => window.tts.length >= 5, null, { timeout: 15000 });
    const [wavClip, speech] = await p.evaluate(() => window.tts.slice(3));
    assert.ok(Math.abs(wavClip.duration - 2.4) < 0.01);
    assert.ok(speech.audible && speech.at >= wavClip.at + wavClip.duration - 0.03);
    console.log("WAV then speech OK", wavClip.at, speech.at);
    await mode("mute");
  }
  // Exercise history beyond the initial 100-post stage snapshot.
  for (let i = 1; i <= 101; i++) await ai("post", { thread_id, body: "history-row-" + i });
  await Promise.all(
    pages.map((p) => p.locator("#items").getByText("history-row-101", { exact: true }).waitFor()),
  );
}
