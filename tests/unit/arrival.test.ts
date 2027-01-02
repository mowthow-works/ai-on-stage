import { expect, it } from "vitest";
import { mountArrival } from "../../ui/src/stage/arrival";

it("keeps one hidden arrival layer with the desktop stage selectors", () => {
  const fx = mountArrival();
  expect(fx.classList.contains("hidden")).toBe(true);
  expect(fx.querySelectorAll(".stage-cyclone-wrap svg .cyclone-ring")).toHaveLength(11);
  expect(document.getElementById("stage-drop-arrival-text")?.parentElement).toBe(fx);
  expect(mountArrival()).toBe(fx);
  expect(document.querySelectorAll("#stage-drop-arrival-fx")).toHaveLength(1);
  fx.remove();
});
