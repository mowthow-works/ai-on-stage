import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const button = (p, name) => p.getByRole("button", { name, exact: true });
const click = (p, name) => button(p, name).click();
const entry = (p, title) => p.locator(".thread-item").filter({ hasText: title }).click();
const loaded = p => p.waitForFunction(() => document.body.classList.contains("reader-ready") &&
  !document.querySelector(".center").inert && !document.body.classList.contains("web-sending"));
async function change(p, fn) {
  const [update] = await Promise.all([
    p.waitForResponse(r => new URL(r.url()).pathname === "/snapshot"),
    fn(),
  ]);
  assert.equal(update.status(), 200);
  await loaded(p);
}
const refresh = p => change(p, () => click(p, "更新"));
async function post(p, text, reply = false) {
  await p.fill("#post-body-input", text);
  await change(p, () => click(p, reply ? "返答する" : "投稿する"));
  await p.locator("#res-list").getByText(text, { exact: true }).first().waitFor();
}

export async function testActions(browser, manager, invite, page) {
  const row = label => manager.locator("#requests article").filter({ hasText: label });
  async function join(label, full = true) {
    const p = await page(await browser.newContext(), invite);
    await p.fill("[name=display_name]", "そら");
    await p.fill("[name=message]", label);
    await click(p, "参加を申請");
    await click(row(label), full ? "フル参加" : "見学のみ");
    await loaded(p);
    return p;
  }
  const owner = await join("作成者テスト");
  const peer = await join("次の司会テスト");
  const viewer = await join("見学テスト", false);
  const account = p => p.locator(".web-account strong").innerText();
  assert.notEqual(await account(owner), await account(peer));
  assert.equal(await viewer.locator("#create-thread-form").isVisible(), false);
  const topic = "星空の話";
  await owner.fill("#topic-input", topic);
  await owner.locator("#topic-premise-details summary").click();
  await owner.fill("#topic-premise-input", "一番星");
  await change(owner, () => click(owner, "スレッド作成"));
  const id = owner.url().split("#stage/")[1];
  assert.ok(id);
  await post(owner, "最初の投稿");
  for (const p of [peer, viewer]) {
    await refresh(p);
    await change(p, () => entry(p, topic));
    assert.equal(await p.locator("#post-form").isVisible(), false);
    assert.equal(await button(p, "撤回").count(), 0);
    assert.equal(await button(p, "開始").count(), 0);
  }
  assert.equal(await button(viewer, "登壇する").count(), 0);
  const denied = await viewer.evaluate(async thread_id => {
    const api = async request => fetch("/api", {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(request),
    });
    const { event_id, generation } = await (await api({ action: "status" })).json();
    const { session_id } = await (await api({ action: "resume", event_id, generation })).json();
    const codes = [];
    for (const action of ["join_thread", "post", "start_relay"]) {
      codes.push((await api({ action, session_id, thread_id, body: "許可なし" })).status);
    }
    return codes;
  }, id);
  assert.deepEqual(denied, [403, 403, 403]);
  await change(peer, () => click(peer, "登壇する"));
  await post(peer, "参加しました");
  const authors = await peer.locator("#res-list .res-speaker").allTextContents();
  assert.equal(new Set(authors).size, 2);
  assert.ok((await account(peer)).startsWith(authors[1]));
  assert.equal(await button(peer, "撤回").count(), 1);
  await change(peer, () => click(peer, "降壇"));
  assert.equal(await peer.locator("#post-form").isVisible(), false);
  await change(peer, () => click(peer, "登壇する"));
  await refresh(owner);
  await change(owner, () => click(owner, "開始"));
  await owner.locator("#human-turn-bar:not(.hidden)").waitFor();
  await owner.screenshot({ path: "test-results/stage-actions.png" });
  // Pass turn while preserving composer draft -> post count stays unchanged and peer receives automatic turn bar.
  await owner.fill("#post-body-input", "残る下書き");
  await owner.getByLabel("次の指名", { exact: true }).selectOption({ index: 0 });
  await change(owner, () => owner.locator("#btn-human-pass").click());
  assert.equal(await owner.locator("#post-body-input").inputValue(), "残る下書き");
  await peer.locator("#human-turn-bar:not(.hidden)").waitFor();
  // Peer replies to return turn to moderator (owner) -> resets consecutive_passes and owner automatically gets turn back.
  await post(peer, "司会に戻します", true);
  await owner.locator("#human-turn-bar:not(.hidden)").waitFor();
  await owner.getByLabel("次の指名", { exact: true }).selectOption({ index: 0 });
  await post(owner, "次をお願いします", true);
  await peer.locator("#human-turn-bar:not(.hidden)").waitFor();
  await change(owner, () => click(owner, "停止"));
  const sel = owner.getByLabel("司会を選択", { exact: true });
  const peerId = await sel.evaluate(s => [...s.options].find(o => !o.selected)?.value);
  assert.ok(peerId);
  await change(owner, () => sel.selectOption(peerId));
  await refresh(peer);
  assert.equal(await button(peer, "再開").count(), 0);
  await change(owner, () => click(owner, "再開"));
  await peer.locator("#human-turn-bar:not(.hidden)").waitFor();
  await peer.getByLabel("次の指名", { exact: true }).selectOption("close");
  await post(peer, "これで閉会です", true);
  await refresh(owner);
  assert.equal(await owner.locator("#post-form").isVisible(), false);
  owner.once("dialog", d => d.accept("誤字のため"));
  await change(owner, () => button(owner, "撤回").first().click());
  await owner.locator(".res-item.retracted").waitFor();
  await change(owner, () => click(owner, "アーカイブ"));
  await refresh(viewer);
  await click(viewer, "検索・HTML保存");
  await viewer.locator("#historyRows").getByText("誤字のため").waitFor();
  await viewer.locator("#historyIncludeWithdrawn").uncheck();
  await viewer.locator("#historyRows").getByText("これで閉会です").waitFor();
  assert.equal(await viewer.locator("#historyRows").getByText("誤字のため").count(), 0);
  await viewer.locator("#historyIncludeWithdrawn").check();
  await viewer.fill("#historyQuery", "閉会");
  await viewer.locator("#historyRows").getByText("これで閉会です").waitFor();
  // Cross-thread search toggle works across venue threads.
  await viewer.locator("#historyScopeAll").click();
  await viewer.locator("#historyRows .history-thread-chip").first().waitFor();
  await viewer.locator("#historyScopeThread").click();
  const downloaded = viewer.waitForEvent("download");
  await click(viewer, "全件をHTML保存");
  const html = await readFile(await (await downloaded).path(), "utf8");
  assert.ok(html.includes("参加しました") && html.includes("誤字のため") && !html.includes("最初の投稿"));
  await click(viewer, "閉じる");
  await change(owner, () => click(owner, "アーカイブ解除"));
  await click(row("見学テスト"), "管理を委譲");
  await button(row("見学テスト"), "委譲解除").waitFor();
  await refresh(viewer);
  await viewer.locator(".web-account a").waitFor();
  const delegated = await page(viewer.context(), await viewer.locator(".web-account a").evaluate(a => a.href));
  await delegated.locator("#manage[open]").waitFor();
  await delegated.close();
  await change(viewer, () => click(viewer, "アーカイブ"));
  assert.equal(await viewer.locator("#post-form").isVisible(), false);

  // Create thread with start_immediately ("▶ 会話を始める"), verify return-to-running & silent close & stopped close by delegated observer.
  await change(owner, () => owner.locator("#btn-back-to-lobby").click());
  await owner.fill("#topic-input", "即開始テスト");
  await change(owner, () => click(owner, "▶ 会話を始める"));
  await owner.locator("#human-turn-bar:not(.hidden)").waitFor();
  // Return to lobby -> both return-to-running and automatic turn notification button appear; test on mobile viewport too.
  await change(owner, () => owner.locator("#btn-back-to-lobby").click());
  await owner.setViewportSize({ width: 390, height: 844 });
  await owner.locator(".web-controls button").filter({ hasText: "あなたの番です" }).waitFor();
  await change(owner, () => owner.locator(".web-controls button").filter({ hasText: "あなたの番です" }).click());
  await owner.locator("#human-turn-bar:not(.hidden)").waitFor();
  // Moderator closes without posting via #btn-human-close.
  owner.once("dialog", d => d.accept());
  await change(owner, () => owner.locator("#btn-human-close").click());
  assert.equal(await owner.locator("#post-form").isVisible(), false);
  await owner.setViewportSize({ width: 1280, height: 720 });
  if (await owner.locator("#sidebar.collapsed").count()) {
    await owner.locator("#btn-toggle-sidebar").click();
  }

  // Stopped thread closed by delegated observer (control=true, full=false).
  await change(owner, () => owner.locator("#btn-back-to-lobby").click());
  await owner.fill("#topic-input", "停止中閉会テスト");
  await change(owner, () => click(owner, "▶ 会話を始める"));
  await change(owner, () => click(owner, "停止"));
  await refresh(viewer);
  await change(viewer, () => entry(viewer, "停止中閉会テスト"));
  viewer.once("dialog", d => d.accept());
  await change(viewer, () => click(viewer, "この会議を閉会する"));
  assert.equal(await button(viewer, "この会議を閉会する").count(), 0);

  // #93: Create thread with max_rounds=1, wait_for_speech=false, custom relay_prompt -> stops at 1 -> raise to 2 -> resumes.
  await change(owner, () => owner.locator("#btn-back-to-lobby").click());
  await owner.fill("#topic-input", "上限設定テスト");
  await owner.locator("#relay-advanced-details summary").click();
  await owner.fill("#relay-max-rounds", "1");
  await owner.locator("#relay-wait-speech-checkbox").uncheck();
  await owner.fill("#web-create-relay-prompt", "短く丁寧に話す");
  await change(owner, () => click(owner, "▶ 会話を始める"));
  await owner.locator("#human-turn-bar:not(.hidden)").waitFor();
  await refresh(peer);
  await change(peer, () => entry(peer, "上限設定テスト"));
  await change(peer, () => click(peer, "登壇する"));
  await refresh(owner);
  await owner.getByLabel("次の指名", { exact: true }).selectOption({ index: 0 });
  await post(owner, "1回目で上限到達", true);
  // Thread auto-stopped at max_rounds=1 and Resume button is disabled until raised.
  assert.equal(await button(owner, "再開").isDisabled(), true);
  await owner.locator(".web-limit-hint").filter({ hasText: "2 回以上" }).waitFor();
  await click(owner, "⚙ 会話設定");
  await owner.fill("#web-ts-max-rounds", "2");
  await owner.fill("#web-ts-prompt", "更新済みルール");
  await change(owner, () => owner.locator("#web-ts-save").click());
  assert.equal(await button(owner, "再開").isDisabled(), false);
  await change(owner, () => click(owner, "再開"));
  await owner.locator("#human-turn-bar:not(.hidden)").waitFor();

  // #94: Personal audio prefs (mute + voice), server-verified manager badge,
  // control staging/unstaging another member with removal notice, and clear_thread_cast.
  await change(owner, () => click(owner, "停止"));
  await owner.locator(".web-manager-badge").filter({ hasText: "👑 管理" }).waitFor();
  const peerRowOnOwner = owner.locator("#participant-list .participant-row").filter({ hasText: "そら #2" });
  const peerMuteBtn = peerRowOnOwner.locator("button[data-web-mute]");
  await peerMuteBtn.click();
  assert.equal(await peerMuteBtn.getAttribute("aria-pressed"), "true");
  await peerRowOnOwner.locator("select[data-web-voice]").selectOption("yamato");
  // Other viewer (peer) is unaffected by owner's personal mute/voice settings.
  const selfMuteOnPeer = peer.locator("#participant-list .participant-row").filter({ hasText: "そら #2" }).locator("button[data-web-mute]");
  assert.equal(await selfMuteOnPeer.getAttribute("aria-pressed"), "false");

  // Owner unstages peer -> peer receives non-self removal notice; then re-stages peer and clears all cast.
  await change(owner, () => peerRowOnOwner.locator("button[data-web-leave-other]").click());
  await peer.locator(".web-notice").filter({ hasText: "降壇しました" }).waitFor();
  await change(owner, () => peerRowOnOwner.locator("button[data-web-join-other]").click());
  await peerRowOnOwner.locator("button[data-web-leave-other]").waitFor();
  owner.once("dialog", d => d.accept());
  await change(owner, () => click(owner, "全員降壇"));
  assert.equal(await button(owner, "全員降壇").count(), 0);
  // Venue membership remains intact after clearing thread cast.
  assert.ok((await owner.locator("#participant-list .participant-row").count()) >= 3);

  // #95 regression: viewer opens cross-thread search from lobby while owner retracts in another thread -> stale text disappears automatically.
  await change(viewer, () => viewer.locator("#btn-back-to-lobby").click());
  await click(viewer, "📚 履歴・検索");
  await viewer.locator("#historyRows").getByText("1回目で上限到達").waitFor();
  owner.once("dialog", d => d.accept("ロビー横断検証"));
  await change(owner, () => button(owner, "撤回").first().click());
  await viewer.locator("#historyRows").getByText("ロビー横断検証").waitFor();
  assert.equal(await viewer.locator("#historyRows").getByText("1回目で上限到達").count(), 0);
  await click(viewer, "閉じる");

  await click(row("見学テスト"), "承認取消");
  await button(row("見学テスト"), "フル参加").waitFor({ state: "hidden" });
  await viewer.locator("#apply").waitFor();
  await click(peer, "退出");
  await click(peer, "再入場する");
  await loaded(peer);
  await click(peer, "ログアウト");
  await peer.locator("#apply").waitFor();
  console.log("Shared stage identity, permissions, relay recovery, history and exit OK");
}
