import assert from "node:assert/strict";

export async function testStream(browser, manager, invite, page, stop, start) {
  const click = (p, name) => p.getByRole("button", { name, exact: true }).click();
  const item = (p, title) => p.locator(".thread-item").filter({ hasText: title });
  const log = (p, text) => p.locator("#res-list .res-body").filter({ hasText: text });
  async function join(name) {
    const p = await page(await browser.newContext(), invite);
    await p.fill("[name=display_name]", name);
    await click(p, "参加を申請");
    await click(manager.locator("#requests article").filter({ hasText: name }), "フル参加");
    await p.locator(".reader-ready .web-account strong").waitFor();
    return p;
  }
  async function create(p, title) {
    await p.fill("#topic-input", title);
    await click(p, "スレッド作成");
    await p.locator("#post-body-input").waitFor();
  }
  async function post(p, text) {
    await p.fill("#post-body-input", text);
    await click(p, "投稿する");
    await log(p, text).first().waitFor();
  }
  const a = await join("タブ試験");
  await create(a, "星座");
  const b = await page(a.context(), invite);
  await create(b, "お菓子");
  const lobby = await page(a.context(), invite);
  await item(lobby, "お菓子").waitFor();
  await join("ゲスト");
  const fx = "#stage-drop-arrival-fx";
  await lobby.locator(fx).filter({ hasText: "ゲスト" }).waitFor();
  assert.equal(await a.locator(fx).isVisible(), false);
  await b.fill("#post-body-input", "下書き");
  await post(a, "おおぐま座");
  await item(b, "星座").getByText(/レス 1件/).waitFor();
  assert.equal(await log(b, "おおぐま座").count(), 0);
  assert.equal(await b.inputValue("#post-body-input"), "下書き");
  await post(b, "プリン");
  await item(a, "お菓子").getByText(/レス 1件/).waitFor();
  assert.equal(await log(a, "プリン").count(), 0);
  await item(b, "星座").click();
  await log(b, "おおぐま座").waitFor();
  await post(a, "さそり座");
  await log(b, "さそり座").waitFor();
  await item(b, "お菓子").click();
  await log(b, "プリン").waitFor();
  await post(a, "かに座");
  await item(b, "星座").getByText(/レス 3件/).waitFor();
  assert.equal(await log(b, "かに座").count(), 0);
  // Hold one real response after download, when abort alone cannot discard it.
  await b.evaluate(() => {
    const json = Response.prototype.json;
    Response.prototype.json = async function () {
      const result = await json.call(this);
      if (new URL(this.url).pathname === "/snapshot") {
        Response.prototype.json = json;
        await new Promise(resolve => { window.releaseSnapshot = resolve; });
      }
      return result;
    };
  });
  const sweets = new URL(b.url()).hash;
  await item(b, "星座").click();
  await b.waitForFunction(() => !!window.releaseSnapshot);
  const subscribed = b.waitForRequest(r => r.url().endsWith("/events") &&
    r.postDataJSON().thread_id === sweets.slice(7));
  await b.evaluate(hash => { location.hash = hash; }, sweets);
  await subscribed;
  await b.evaluate(() => window.releaseSnapshot());
  await log(b, "プリン").waitFor();
  assert.equal(await log(b, "かに座").count(), 0);
  const bubble = b.locator(".char-bubble:not(.hidden) .char-bubble-text");
  await post(b, "再接続前の発言");
  await bubble.filter({ hasText: "再接続前の発言" }).waitFor();
  await stop();
  await b.getByText("再接続中…").waitFor();
  await start();
  for (const p of [a, b, lobby]) await p.getByText(/接続中 • LIVE/).waitFor();
  assert.equal(await lobby.locator(fx).isVisible(), false);
  assert.equal(await bubble.count(), 0);
  await post(b, "マドレーヌ");
  await bubble.filter({ hasText: "マドレーヌ" }).waitFor();
  await item(a, "お菓子").getByText(/レス 3件/).waitFor();
  await click(a, "退出");
  for (const p of [a, b, lobby]) await p.getByText("再入場する").waitFor();
  console.log("Shared stage lobby, per-tab SSE, restart and exit OK");
}
