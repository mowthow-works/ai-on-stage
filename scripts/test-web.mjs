// Real server, separate browser profiles, no Tauri mock or API interception.
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, mkdtemp, rm } from "node:fs/promises";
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
  for (const sel of ["#subtitle", ".bubble", "#items"])
    await p
      .locator(sel)
      .getByText(text, { exact: false })
      .or(p.locator(sel).filter({ hasText: text }))
      .first()
      .waitFor();
}
try {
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
  const venue = await manager.locator("#invite").inputValue();
  const ctx = await browser.newContext();
  const a = await page(ctx, venue);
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
  const observer = await page(await browser.newContext(), venue);
  await observer.locator("[name=display_name]").fill("見学者");
  await click(observer, "参加を申請");
  await manager.locator("#requests article").filter({ hasText: "見学者" }).getByText("見学のみ").click();
  await observer.getByRole("link", { name: "音楽の話" }).click();
  await observer.locator("#items").getByText("ジャズが好きです").waitFor();
  assert.equal(await observer.locator("#compose").isVisible(), false);
  assert.equal(await observer.locator(".actor").count(), 1);
  assert.equal(await observer.locator("#actors").getAttribute("data-layout"), "spread");
  await post(a, "次の曲です");
  await visible(observer, "#subtitle");
  await a.screenshot({ path: "test-results/stage.png" });
  await click(a, "会場ロビー");
  await visible(a, ".thread:first-child");
  await a.screenshot({ path: "test-results/lobby.png" });
  await a.getByRole("link", { name: "音楽の話" }).click();
  await visible(a, "#compose");
  assert.equal(await a.locator(".actor").count(), 1);
  const { testMedia } = await import("./test-media.mjs");
  await testMedia(manager, [a, observer], base, first);
  await stop();
  await Promise.all([a, b].map((p) => p.getByText("再接続中…").waitFor()));
  await start();
  await Promise.all([a, b].map((p) => p.getByText("接続中 • LIVE").waitFor()));
  await post(b, "復旧しました");
  await post(a, "撤回テスト");
  await visible(a, "#items article:first-child");
  await a.locator("#items article").last().getByRole("button", { name: "撤回", exact: true }).click();
  await observer.locator("#items").getByText("（撤回済み）").waitFor();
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
} catch (e) {
  for (const p of browser?.contexts().flatMap((c) => c.pages()) ?? [])
    console.log((await p.locator("body").innerText()).slice(0, 300));
  throw e;
} finally {
  await browser?.close();
  await stop();
  await rm(dir, { recursive: true, force: true });
}
