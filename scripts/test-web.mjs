// Real server, separate browser profiles, no Tauri mock or API interception.
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { resolve, join } from "node:path";
import { createServer } from "node:net";
import { setTimeout as delay } from "node:timers/promises";

const port = createServer();
port.listen(0, "127.0.0.1");
await once(port, "listening");
const bind = "127.0.0.1:" + port.address().port;
port.close();
const base = "http://" + bind;
const password = randomUUID();
const dir = await mkdtemp(join(tmpdir(), "stage-web-"));
const cmd = resolve(
  process.env.CARGO_TARGET_DIR ?? "target",
  "debug",
  "stage-selfhost" + (process.platform === "win32" ? ".exe" : ""),
);
let server, browser;
const errors = [];
async function start() {
  server = spawn(cmd, [], {
    windowsHide: true,
    stdio: "inherit",
    env: {
      ...process.env,
      STAGE_WEB: resolve("dist-web"),
      STAGE_DATA: dir,
      AI_ON_STAGE_ADMIN_PASSWORD: password,
      STAGE_BIND: bind,
    },
  });
  await once(server, "spawn");
  for (let i = 0; i < 100; i++) {
    if ((await fetch(base + "/health").catch(() => null))?.ok) return;
    await delay(60);
  }
  throw Error("Server not ready");
}
async function stop() {
  if (server?.pid && server.exitCode === null && !server.signalCode) {
    const done = once(server, "exit");
    server.kill();
    await done;
  }
}
async function page(context, url) {
  const p = await context.newPage();
  p.setDefaultTimeout(9500);
  p.on("pageerror", (e) => {
    errors.push(e.message);
    console.error(e.message);
  });
  await p.goto(url);
  return p;
}
const click = (p, name) => p.getByRole("button", { name, exact: true }).click();
const visible = (p, selector) => p.locator(selector).waitFor({ state: "visible" });
async function create(p, topic) {
  await click(p, "＋ 作成");
  await p.locator("[name=topic]").fill(topic);
  await click(p, "作成する");
  await visible(p, "#compose");
  assert.equal(await p.locator("#topic").textContent(), topic);
  return p.url();
}
async function post(p, text) {
  await p.locator("[name=body]").fill(text);
  await click(p, "投稿する");
  await p.locator("#items").getByText(text, { exact: true }).last().waitFor();
}

async function checkSilentQueue(browser, context, sender, url) {
  const isolated = await browser.newContext({ storageState: await context.storageState() });
  try {
    const viewer = await page(isolated, url);
    await visible(viewer, "#compose");
    const initialTime = new Date();
    await viewer.clock.install({ time: initialTime });
    await viewer.clock.pauseAt(new Date(initialTime.getTime() + 1000));
    const bubble = viewer.locator(".char-bubble:not(.hidden) .char-bubble-text");
    for (let i = 1; i <= 7; i++) await post(sender, "無音の連投 " + i);
    const last = viewer.locator("#items").getByText("無音の連投 7", { exact: true });
    // SSE runs normally while the presentation timers are paused.
    for (let i = 0; i < 100 && !(await last.count()); i++) await delay(25);
    assert.equal(await last.count(), 1);
    assert.equal(await bubble.textContent(), "無音の連投 1");
    await viewer.clock.runFor(3500);
    assert.equal(await bubble.textContent(), "無音の連投 2");
    await viewer.clock.runFor(16_000);
    assert.equal(await bubble.count(), 0);
    assert.equal(await last.count(), 1);
  } finally {
    await isolated.close();
  }
}

async function run() {
  await start();
  browser = await chromium.launch({
    headless: true,
    ...(process.env.STAGE_BROWSER ? { executablePath: process.env.STAGE_BROWSER } : { channel: "msedge" }),
  });
  const manager = await page(await browser.newContext(), base + "/admin");
  await manager.locator("[name=password]").fill(password);
  await click(manager, "ログイン");
  await click(manager, "開場する");
  await click(manager, "会場管理");
  const invite = await manager.locator("#invite").inputValue();
  if (process.argv.includes("--stream")) {
    const { testStream } = await import("./test-stream.mjs");
    await testStream(browser, manager, invite, page, stop, start);
    assert.deepEqual(errors, []);
    return;
  }
  if (process.argv.includes("--actions")) {
    await mkdir("test-results", { recursive: true });
    const { testActions } = await import("./test-actions.mjs");
    await testActions(browser, manager, invite, page);
    assert.deepEqual(errors, []);
    return;
  }
  if (process.argv.includes("--settings")) {
    const { testSettings } = await import("./test-settings.mjs");
    await testSettings(browser, manager, invite, page);
    assert.deepEqual(errors, []);
    return;
  }
  if (process.argv.includes("--recording")) {
    const { testRecording } = await import("./test-recording.mjs");
    await testRecording(browser, manager, invite, page);
    assert.deepEqual(errors, []);
    return;
  }
  const venue = invite + "?view=classic";
  const ctx = await browser.newContext();
  const a = await page(ctx, venue);
  await a.locator("#historyNotice").filter({ hasText: "回収できません" }).waitFor();
  await click(manager, "AIを招待");
  await visible(manager, "#aiInvite");
  assert.ok(/今後承認される参加者.*回収できません/.test(await manager.locator("#aiInvite").inputValue()));
  await a.locator("[name=display_name]").fill("くも");
  await a.locator("[name=message]").fill("こんにちは");
  await click(a, "参加を申請");
  await manager.getByText("こんにちは").waitFor();
  await click(manager, "フル参加");
  await visible(a, "#stage-drop-arrival-fx");
  await visible(a, ".actor img");
  assert.equal(await a.evaluate(() => typeof window.__TAURI_INTERNALS__), "undefined");
  const first = await create(a, "音楽の話");
  const b = await page(ctx, venue);
  const second = await create(b, "旅の話");
  assert.notEqual(first, second);
  if (process.argv.includes("--media")) {
    const shared = url => url.replace("?view=classic", "?view=stage");
    await a.goto(shared(first));
    await b.goto(shared(second));
    const viewer = await page(await browser.newContext(), invite);
    await viewer.fill("[name=display_name]", "音声見学");
    await click(viewer, "参加を申請");
    await manager.locator("#requests article").filter({ hasText: "音声見学" }).getByText("見学のみ").click();
    await viewer.locator(".thread-item").filter({ hasText: "音楽の話" }).click();
    await viewer.waitForURL(shared(first));
    const { testMedia } = await import("./test-media.mjs");
    await testMedia(manager, [a, viewer], base, first, b, true);
    assert.deepEqual(errors, []);
    return;
  }
  await checkSilentQueue(browser, ctx, b, second);
  // Start the existing two-stage checks with the second stage's queue cleared.
  await b.reload();
  await visible(b, "#compose");
  await post(a, "ジャズが好きです");
  await post(b, "京都に行きたい");
  assert.doesNotMatch(await a.locator("#room").innerText(), /京都/);
  assert.doesNotMatch(await b.locator("#room").innerText(), /ジャズ/);
  await click(a, "舞台設定");
  await a.selectOption("#background", "cyberspace_video");
  await a.waitForFunction(() => document.querySelector("#backdrop").videoWidth > 0);
  await a.selectOption("#background", "warm_lounge");
  await a.selectOption("#layout", "reverse");
  await click(a, "閉じる");
  assert.equal(await b.locator("#actors").getAttribute("data-layout"), "spread");
  await b.setViewportSize({ width: 390, height: 844 });
  assert.equal(await b.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  await mkdir("test-results", { recursive: true });
  await b.screenshot({ path: "test-results/mobile.png" });
  const observer = await page(await browser.newContext(), invite);
  await observer.locator("[name=display_name]").fill("見学者");
  await click(observer, "参加を申請");
  await observer.getByRole("heading", { name: "承認待ち" }).waitFor();
  assert.equal(await observer.locator("#stage-grid").count(), 0);
  await manager.locator("#requests article").filter({ hasText: "見学者" }).getByText("見学のみ").click();
  await observer.locator("#stage-grid .stage-card").nth(1).waitFor();
  assert.equal(await observer.locator("#stage-grid .stage-card").count(), 2);
  assert.equal(await observer.evaluate(() => typeof window.__TAURI_INTERNALS__), "undefined");
  for (const id of ["btn-open-settings", "post-form", "btn-live-record-toggle", "btn-start-relay"]) {
    assert.equal(await observer.locator("#" + id).isVisible(), false);
  }
  await observer.locator(".thread-item").filter({ hasText: "音楽の話" }).click();
  await observer.locator("#res-list").getByText("ジャズが好きです").waitFor();
  assert.equal(await observer.locator("#stage-grid .stage-card").count(), 1);
  assert.doesNotMatch(await observer.locator("#res-list").innerText(), /京都/);
  await observer.locator("#btn-back-to-lobby").click();
  await observer.locator("#stage-grid .stage-card").nth(1).waitFor();
  await observer.setViewportSize({ width: 390, height: 844 });
  await observer.locator("#btn-toggle-sidebar").click();
  await observer.locator(".thread-item").filter({ hasText: "音楽の話" }).click();
  assert.equal(await observer.locator("#sidebar.collapsed").count(), 1);
  if ((await observer.locator("#workspace").getAttribute("data-drawer-open")) !== "true") {
    await observer.locator("#btn-toggle-log").click();
  }
  await observer.locator("#res-list").getByText("ジャズが好きです").waitFor();
  await observer.setViewportSize({ width: 1280, height: 720 });
  await observer.getByRole("link", { name: "従来画面" }).click();
  await observer.locator("#items").getByText("ジャズが好きです").waitFor();
  assert.equal(await observer.locator("#compose").isVisible(), false);
  assert.equal(await observer.locator(".actor").count(), 1);
  assert.equal(await observer.locator("#actors").getAttribute("data-layout"), "spread");
  await post(a, "次の曲です");
  await visible(observer, ".char-bubble:not(.hidden)");
  assert.equal(await observer.locator(".char-bubble:not(.hidden)").textContent(), "次の曲です");
  assert.equal(await observer.locator("#subtitle").isVisible(), false);
  const shortVisibleAt = Date.now();
  const longSpeech = "長い発言の字幕表示を確認します。".repeat(5);
  await post(a, longSpeech);
  assert.equal(await observer.locator(".char-bubble:not(.hidden)").textContent(), "次の曲です");
  assert.equal(await observer.locator("#subtitle").isVisible(), false);
  await visible(observer, "#subtitle");
  const shortShownFor = Date.now() - shortVisibleAt;
  assert.ok(shortShownFor >= 2600 && shortShownFor < 3800);
  const longVisibleAt = Date.now();
  assert.equal(await observer.locator("#subtitle-text").textContent(), longSpeech);
  assert.equal(await observer.locator("#subtitle-speaker").textContent(), "くも");
  assert.equal(await observer.locator(".char-bubble:not(.hidden)").count(), 0);
  await a.screenshot({ path: "test-results/stage.png" });
  await observer.locator("#subtitle").waitFor({ state: "hidden" });
  const longShownFor = Date.now() - longVisibleAt;
  assert.ok(longShownFor >= 4500 && longShownFor <= 5600 && longShownFor > shortShownFor);
  await click(a, "会場ロビー");
  await visible(a, ".thread:first-child");
  await a.screenshot({ path: "test-results/lobby.png" });
  await a.getByRole("link", { name: "音楽の話" }).click();
  await visible(a, "#compose");
  assert.equal(await a.locator(".actor").count(), 1);
  const { testMedia } = await import("./test-media.mjs");
  await testMedia(manager, [a, observer], base, first, b);
  const testVoice = process.env.STAGE_TEST_TTS === "1";
  async function voiceMode(value) {
    await a.locator("#custom").click();
    await a.locator("#voice").selectOption(value);
    await a.locator("#settings button.primary").click();
  }
  if (testVoice) await voiceMode("chibi");
  await stop();
  await Promise.all([a, b].map((p) => p.getByText("再接続中…").waitFor()));
  await start();
  await Promise.all([a, b].map((p) => p.getByText("接続中 • LIVE").waitFor()));
  if (testVoice) {
    assert.equal(await a.evaluate(() => window.tts.length), 5);
    await post(a, "再接続後の音声です。");
    await a.waitForFunction(() => window.tts.length >= 6, null, { timeout: 30000 });
    assert.deepEqual(await a.evaluate(() => window.tts.slice(5).map((v) => v.audible)), [true]);
    await voiceMode("mute");
    console.log("Reconnected voice OK");
  }
  await post(b, "復旧しました");
  await post(a, "<script>alert(1)</script>");
  await post(a, "撤回テスト");
  await click(a, "アーカイブ");
  await a.locator("#compose").waitFor({ state: "hidden" });
  await observer.locator("#presence").filter({ hasText: "アーカイブ" }).waitFor();
  await click(observer, "検索・保存");
  await observer.locator("#historyQuery").fill("ジャズ");
  await observer.locator("#historyRows").getByText("ジャズが好きです").waitFor();
  await observer.locator("#historyQuery").fill("撤回テスト");
  await observer.locator("#historyRows").getByText("撤回テスト").waitFor();
  await visible(a, "#items article:first-child");
  await a.locator("#items article").last().getByRole("button", { name: "撤回", exact: true }).click();
  await observer.locator("#items article").last().getByText("（撤回済み）").waitFor();
  await observer.locator("#historyCount").filter({ hasText: "0 件 / 全" }).waitFor();
  assert.equal(await observer.locator("#historyRows article").count(), 0);
  const downloading = observer.waitForEvent("download");
  await click(observer, "全件をHTML保存");
  const html = await readFile(await (await downloading).path(), "utf8");
  assert.match(html, /ジャズが好きです/);
  assert.match(html, /history-row-101/);
  assert.equal((html.match(/history-row-/g) ?? []).length, 101);
  assert.match(html, /（撤回済み）/);
  assert.match(html, /&lt;script&gt;/);
  assert.doesNotMatch(html, /撤回テスト|<script>|京都に行きたい|session_id|Bearer /);
  await click(observer, "閉じる");
  await click(a, "アーカイブ解除");
  await visible(a, "#compose");
  assert.equal(await a.locator("#subtitle").isVisible(), false);
  assert.equal(await a.locator("#stage-drop-arrival-fx").isVisible(), false);
  assert.doesNotMatch(await a.locator("#room").innerText(), /復旧しました/);
  for (const path of [
    "/invoke",
    "/__fixture/a/get",
    "/src/main.ts",
    "/assets/../Cargo.toml",
    "/data/stage.sqlite3",
  ]) {
    assert.equal((await fetch(base + path)).status, 404);
  }
  await click(a, "退出");
  for (const p of [a, b]) await p.getByRole("button", { name: "再入場する" }).waitFor();
  await click(a, "再入場する");
  await visible(a, "#compose");
  assert.equal(await b.locator("#room").isVisible(), false);
  assert.deepEqual(errors, []);
  console.log("Admission, lobby, two stages, spectator, settings, restart, exit and re-entry OK");
}

try {
  await run();
} catch (e) {
  for (const p of browser?.contexts().flatMap((c) => c.pages()) ?? [])
    console.log((await p.locator("body").innerText()).slice(0, 300));
  throw e;
} finally {
  await browser?.close();
  await stop();
  await rm(dir, { recursive: true, force: true });
}
