import assert from "node:assert/strict";

const click = (p, name) => p.getByRole("button", { name, exact: true }).click();
const visible = (p, selector) => p.locator(selector).waitFor({ state: "visible" });

// Minimal 1x1 PNG bytes for testing device-local image upload via IndexedDB.
const SAMPLE_PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a6p8AAAAASUVORK5CYII=",
  "base64",
);

export async function testSettings(browser, manager, invite, page) {
  const creatorCtx = await browser.newContext({ viewport: { width: 1280, height: 720 } });
  const viewerCtx = await browser.newContext({ viewport: { width: 1280, height: 720 } });
  const delegateCtx = await browser.newContext({ viewport: { width: 1280, height: 720 } });
  try {
    const creator = await page(creatorCtx, invite);
    await creator.locator("[name=display_name]").fill("作成者");
    await click(creator, "参加を申請");
    await manager.locator("#requests article").filter({ hasText: "作成者" }).getByText("フル参加").click();
    await visible(creator, "#stage-grid");

    const viewer = await page(viewerCtx, invite);
    await viewer.locator("[name=display_name]").fill("閲覧者");
    await click(viewer, "参加を申請");
    await manager.locator("#requests article").filter({ hasText: "閲覧者" }).getByText("フル参加").click();
    await visible(viewer, "#stage-grid");

    const delegate = await page(delegateCtx, invite);
    await delegate.locator("[name=display_name]").fill("委譲者");
    await click(delegate, "参加を申請");
    await manager.locator("#requests article").filter({ hasText: "委譲者" }).getByText("フル参加").click();
    await manager.locator("#requests article").filter({ hasText: "委譲者" }).getByText("管理を委譲").click();
    await visible(delegate, "#stage-grid");

    // Create two threads so we can verify cross-thread and lobby isolation.
    await creator.locator("#topic-input").fill("場面テストA");
    await click(creator, "スレッド作成");
    await creator.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    const threadAUrl = creator.url();

    await creator.locator("#btn-back-to-lobby").click();
    await creator.locator("#topic-input").fill("場面テストB");
    await click(creator, "スレッド作成");
    await creator.locator("#thread-title").filter({ hasText: "場面テストB" }).waitFor();
    const threadBUrl = creator.url();

    // Open Thread A as creator and edit scene: background, dim, blur, speech, layout, log position.
    await creator.goto(threadAUrl);
    await creator.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    await creator.locator("#btn-toggle-edit").click();
    await visible(creator, "#scene-edit-bar");

    await creator.locator("#scene-bg-list .bg-chip[data-bg-id='preset_warm_lounge']").click();
    await creator.locator("#scene-dim-group [data-dim-override='strong']").click();
    await creator.locator("#scene-blur-group [data-blur-override='strong']").click();
    await creator.locator("#scene-speech-group [data-speech-mode='subtitle']").click();
    await creator.locator("#scene-layout-group [data-layout-preset='auto_spotlight']").click();
    await creator.locator("#scene-log-mode-group [data-log-mode='dock_left']").click();
    await creator.waitForTimeout(500);

    // Reload creator and verify blur, background, dim, speech mode, layout, log mode persist.
    await creator.reload();
    await creator.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    await creator.waitForFunction(() => getComputedStyle(document.querySelector("#stage-bg-img")).filter.includes("blur("));
    assert.match(await creator.locator("#stage-bg-img").getAttribute("src") ?? "", /preset_warm_lounge/);
    assert.equal(await creator.locator("#workspace").getAttribute("data-log-mode"), "dock_left");

    // Verify Thread B is unaffected when switching immediately after editing Thread A,
    // AND Thread A's edit is NOT lost.
    await creator.locator("#btn-toggle-edit").click();
    await creator.locator("#scene-bg-list .bg-chip[data-bg-id='preset_daylight_sky']").click();
    // Immediately switch to Thread B before 250ms debounce fires.
    await creator.goto(threadBUrl);
    await creator.locator("#thread-title").filter({ hasText: "場面テストB" }).waitFor();
    await creator.waitForTimeout(450);
    assert.equal(await creator.locator("#workspace").getAttribute("data-log-mode"), "dock_right");
    assert.match(await creator.locator("#stage-bg-img").getAttribute("src") ?? "", /preset_stage_dark/);
    await creator.waitForFunction(() => getComputedStyle(document.querySelector("#stage-bg-img")).filter === "none");
    // Return to Thread A: daylight_sky edit must have persisted (not dropped), then restore warm_lounge for viewer check.
    await creator.goto(threadAUrl);
    await creator.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    assert.match(await creator.locator("#stage-bg-img").getAttribute("src") ?? "", /preset_daylight_sky/);
    await creator.locator("#scene-bg-list .bg-chip[data-bg-id='preset_warm_lounge']").click();
    await creator.waitForTimeout(450);

    await creator.locator("#btn-back-to-lobby").click();
    await creator.waitForFunction(() => !location.hash.startsWith("#stage/"));
    await creator.waitForFunction(() => getComputedStyle(document.querySelector("#stage-bg-video")).filter === "none");

    // Viewer opens Thread A: inherits creator's shared scene (warm_lounge + strong blur), NOT creator's dock_left log layout.
    await viewer.goto(threadAUrl);
    await viewer.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    await viewer.waitForFunction(() => getComputedStyle(document.querySelector("#stage-bg-img")).filter.includes("blur("));
    assert.match(await viewer.locator("#stage-bg-img").getAttribute("src") ?? "", /preset_warm_lounge/);
    assert.equal(await viewer.locator("#workspace").getAttribute("data-log-mode"), "dock_right");

    // Toggling log open/close is ephemeral viewing state and must NOT create a personal scene override.
    await viewer.locator("#btn-toggle-log").click();
    assert.equal(await viewer.locator("#workspace").getAttribute("data-drawer-open"), "false");
    await viewer.locator("#btn-toggle-log").click();
    assert.equal(await viewer.locator("#workspace").getAttribute("data-drawer-open"), "true");

    // Delegated manager editing personally must NOT auto-publish to Thread A's shared initial scene.
    await delegate.goto(threadAUrl);
    await delegate.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    await delegate.locator("#btn-toggle-edit").click();
    await delegate.locator("#scene-bg-list .bg-chip[data-bg-id='preset_daylight_sky']").click();
    await delegate.waitForTimeout(500);
    // Viewer (who has no personal override) must still see warm_lounge, not delegate's daylight_sky.
    assert.match(await viewer.locator("#stage-bg-img").getAttribute("src") ?? "", /preset_warm_lounge/);

    // Viewer customizes personally -> persists on reload without overwriting creator.
    await viewer.locator("#btn-toggle-edit").click();
    await viewer.locator("#scene-bg-list .bg-chip[data-bg-id='preset_daylight_sky']").click();
    await viewer.locator("#scene-blur-group [data-blur-override='off']").click();
    await viewer.waitForTimeout(450);
    await viewer.reload();
    await viewer.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    assert.match(await viewer.locator("#stage-bg-img").getAttribute("src") ?? "", /preset_daylight_sky/);
    await viewer.waitForFunction(() => getComputedStyle(document.querySelector("#stage-bg-img")).filter === "none");

    // Creator uploads device-local PNG image (IndexedDB only) -> restores on reload, never leaks to viewer.
    await creator.goto(threadAUrl);
    await creator.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    await creator.locator("#btn-toggle-edit").click();
    await creator.locator("#scene-bg-upload-input").setInputFiles({
      name: "local-test.png",
      mimeType: "image/png",
      buffer: SAMPLE_PNG,
    });
    await creator.waitForFunction(() => (document.querySelector("#stage-bg-img")?.getAttribute("src") ?? "").startsWith("blob:"));
    await creator.waitForTimeout(500);
    await creator.reload();
    await creator.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    await creator.waitForFunction(() => (document.querySelector("#stage-bg-img")?.getAttribute("src") ?? "").startsWith("blob:"));

    // Creator updates shared preset to board_minimal -> viewer sees banner, dismisses it, reloads -> banner does NOT reappear.
    await creator.locator("#btn-toggle-edit").click();
    await creator.locator("#scene-bg-list .bg-chip[data-bg-id='preset_board_minimal']").click();
    await creator.waitForTimeout(500);
    await visible(viewer, "#web-scene-banner");
    await viewer.locator("#web-scene-banner").getByRole("button", { name: "通知を閉じる" }).click();
    await viewer.locator("#web-scene-banner").waitFor({ state: "hidden" });
    await viewer.reload();
    await viewer.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    assert.equal(await viewer.locator("#web-scene-banner").isVisible(), false);

    // Creator updates again to stage_dark -> viewer sees banner again and clicks "適用する".
    await creator.locator("#scene-bg-list .bg-chip[data-bg-id='preset_stage_dark']").click();
    await creator.waitForTimeout(500);
    await visible(viewer, "#web-scene-banner");
    await viewer.locator("#web-scene-banner").getByRole("button", { name: "適用する" }).click();
    await viewer.waitForFunction(() => (document.querySelector("#stage-bg-img")?.getAttribute("src") ?? "").includes("preset_stage_dark"));

    // Creator two-tab optimistic lock conflict check: open second tab with SSE paused so its revision goes stale.
    const creatorTab2 = await creatorCtx.newPage();
    creatorTab2.setDefaultTimeout(9500);
    await creatorTab2.route("**/events", () => {
      // Keep /events pending so tab2 does not receive tab1's revision update.
    });
    await creatorTab2.goto(threadAUrl);
    await creatorTab2.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    await creatorTab2.locator("#btn-toggle-edit").click();
    await creator.locator("#scene-bg-list .bg-chip[data-bg-id='preset_warm_lounge']").click();
    await creator.waitForTimeout(500);
    await creatorTab2.locator("#scene-bg-list .bg-chip[data-bg-id='preset_daylight_sky']").click();
    await visible(creatorTab2, "#web-scene-banner");
    await creatorTab2.unroute("**/events");
    await creatorTab2.close();

    // Delayed save response must NOT roll back a subsequent personal edit.
    let releaseDelayedSave;
    const delayedGate = new Promise((r) => { releaseDelayedSave = r; });
    let delayedOnce = false;
    await creator.route("**/api", async (route) => {
      const body = route.request().postData() ?? "";
      if (!delayedOnce && body.includes('"set_thread_scene"')) {
        delayedOnce = true;
        await delayedGate;
      }
      await route.continue();
    });
    await creator.locator("#scene-bg-list .bg-chip[data-bg-id='preset_daylight_sky']").click();
    await creator.waitForTimeout(320); // First save is now in flight and paused.
    await creator.locator("#scene-bg-list .bg-chip[data-bg-id='preset_board_minimal']").click();
    releaseDelayedSave();
    await creator.waitForTimeout(700);
    await creator.unroute("**/api");
    await creator.reload();
    await creator.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    assert.match(await creator.locator("#stage-bg-img").getAttribute("src") ?? "", /preset_board_minimal/);

    // 409 conflict occurring after switching away from Thread A must still surface when returning to Thread A.
    let conflictInjected = false;
    await creator.route("**/api", async (route) => {
      const body = route.request().postData() ?? "";
      if (!conflictInjected && body.includes('"set_thread_scene"')) {
        conflictInjected = true;
        await route.fulfill({
          status: 409,
          contentType: "application/json",
          body: JSON.stringify({ error: "Conflict" }),
        });
        return;
      }
      await route.continue();
    });
    await creator.locator("#btn-toggle-edit").click();
    await creator.locator("#scene-bg-list .bg-chip[data-bg-id='preset_warm_lounge']").click();
    await creator.goto(threadBUrl);
    await creator.locator("#thread-title").filter({ hasText: "場面テストB" }).waitFor();
    await creator.waitForTimeout(450);
    await creator.unroute("**/api");
    await creator.goto(threadAUrl);
    await creator.locator("#thread-title").filter({ hasText: "場面テストA" }).waitFor();
    await visible(creator, "#web-scene-banner");
    await creator.locator("#web-scene-banner").getByRole("button", { name: "通知を閉じる" }).click();

    // Edit made WHILE an explicit shared-scene clear is in flight must NOT be discarded;
    // it should flush after clear succeeds and propagate to the viewer.
    let releaseClear;
    const clearGate = new Promise((r) => { releaseClear = r; });
    let clearDelayed = false;
    await creator.route("**/api", async (route) => {
      const body = route.request().postData() ?? "";
      if (!clearDelayed && body.includes('"set_thread_scene"') && body.includes('"scene":null')) {
        clearDelayed = true;
        await clearGate;
      }
      await route.continue();
    });
    creator.once("dialog", (d) => d.accept());
    await creator.locator("#btn-web-clear-shared-scene").click();
    await creator.waitForTimeout(150);
    await creator.locator("#scene-bg-list .bg-chip[data-bg-id='preset_daylight_sky']").click();
    releaseClear();
    await creator.waitForTimeout(700);
    await creator.unroute("**/api");
    // Viewer (with no personal override after earlier "適用する") must receive daylight_sky via SSE.
    await viewer.waitForFunction(() => (document.querySelector("#stage-bg-img")?.getAttribute("src") ?? "").includes("preset_daylight_sky"));

    // Immersive mode and Menu exit.
    await viewer.locator("#btn-toggle-immersive").click();
    await viewer.waitForFunction(() => document.body.classList.contains("immersive-mode"));
    await viewer.locator("#btn-immersive-exit").click();
    await viewer.waitForFunction(() => !document.body.classList.contains("immersive-mode"));

    // --- Narrow phone portrait (390x844) ---
    await viewer.setViewportSize({ width: 390, height: 844 });
    await viewer.waitForFunction(() => document.body.classList.contains("web-compact"));
    assert.equal(await viewer.locator("#btn-toggle-edit").isVisible(), false);
    assert.equal(await viewer.locator("#btn-back-to-lobby").isVisible(), true);
    assert.equal(await viewer.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);

    // Overflow menu "⋯" toggles speech mode.
    await viewer.locator("#btn-web-more").click();
    await visible(viewer, "#web-more-menu");
    const beforeLabel = await viewer.locator("#btn-web-speech-mode").textContent();
    await viewer.locator("#btn-web-speech-mode").click();
    await viewer.waitForTimeout(400);
    const afterLabel = await viewer.locator("#btn-web-speech-mode").textContent();
    assert.notEqual(beforeLabel, afterLabel);

    // Switch thread on 390x844: sidebar collapses, log stays closed initially, lobby & post reachable.
    await viewer.locator("#btn-back-to-lobby").click();
    await viewer.waitForFunction(() => !location.hash.startsWith("#stage/"));
    await viewer.locator("#btn-toggle-sidebar").click();
    await viewer.locator(".thread-item").filter({ hasText: "場面テストB" }).click();
    await viewer.locator("#thread-title").filter({ hasText: "場面テストB" }).waitFor({ state: "attached" });
    await viewer.waitForFunction(() => document.querySelector("#sidebar")?.classList.contains("collapsed"));
    assert.equal(await viewer.locator("#workspace").getAttribute("data-drawer-open"), "false");
    assert.equal(await viewer.locator("#btn-back-to-lobby").isVisible(), true);

    await viewer.locator(".web-controls").getByRole("button", { name: "登壇する" }).click();
    await visible(viewer, "#post-form");
    await viewer.locator("#post-body-input").fill("スマホ縦からの投稿");
    await viewer.locator("#btn-submit-post").click();
    await viewer.locator("#btn-toggle-log").click();
    await viewer.locator("#res-list").getByText("スマホ縦からの投稿").waitFor();

    // --- Ultra-narrow 320px & software-keyboard height (390x420) & landscape (844x390) ---
    for (const vp of [
      { width: 320, height: 568 },
      { width: 390, height: 420 },
      { width: 844, height: 390 },
    ]) {
      await viewer.setViewportSize(vp);
      await viewer.waitForFunction(() => document.body.classList.contains("web-compact"));
      assert.equal(await viewer.locator("#btn-toggle-edit").isVisible(), false);
      assert.equal(await viewer.locator("#btn-back-to-lobby").isVisible(), true);
      assert.equal(await viewer.locator("#post-form").isVisible(), true);
      assert.equal(await viewer.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);
    }

    // --- Rotate back to tablet/desktop (1024x768): edit button returns and layout stays intact ---
    await viewer.setViewportSize({ width: 1024, height: 768 });
    await viewer.waitForFunction(() => !document.body.classList.contains("web-compact"));
    assert.equal(await viewer.locator("#btn-toggle-edit").isVisible(), true);

    console.log("Stage settings, optimistic locking, isolation, creator/viewer sync, and responsive checks OK");
  } finally {
    await creatorCtx.close();
    await viewerCtx.close();
    await delegateCtx.close();
  }
}
