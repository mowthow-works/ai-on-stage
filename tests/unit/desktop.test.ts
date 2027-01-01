import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, it, vi } from "vitest";
import { invoke, listen } from "../../ui/src/platform/desktop";

afterEach(clearMocks);

it("passes desktop command arguments, results and failures through", async () => {
  mockIPC((command, args) => {
    if (command === "get_initial_state") return { participants: [] };
    throw new Error(`${command}:${JSON.stringify(args)}`);
  });
  await expect(invoke("get_initial_state")).resolves.toEqual({ participants: [] });
  await expect(invoke("unknown", { id: 1 })).rejects.toThrow('unknown:{"id":1}');
});

it("delivers stage events until the returned unsubscribe function is called", async () => {
  mockIPC(() => {}, { shouldMockEvents: true });
  const onPost = vi.fn();
  const unlisten = await listen<{ body: string }>("stage:post_added", e => onPost(e.payload));
  await emit("stage:post_added", { body: "first" });
  unlisten();
  await emit("stage:post_added", { body: "second" });
  expect(onPost.mock.calls).toEqual([[{ body: "first" }]]);
});
