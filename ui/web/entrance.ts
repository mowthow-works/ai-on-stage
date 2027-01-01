import { mountArrival } from "../src/stage/arrival";
import { shouldTriggerArrivalFxOnCurrentStage } from "../src/stage/phase1Helpers";
import type { Member } from "./transport";

const fx = mountArrival();
let animation = 0;

export function stopEffects() {
  clearTimeout(animation);
  fx.classList.remove("is-summoning");
  fx.classList.add("hidden");
}

export function entrance(member: Member, selected: string) {
  if (
    !shouldTriggerArrivalFxOnCurrentStage({
      isPendingPushDnd: false,
      clientKind: member.kind === "human" ? "human" : "agent",
      isOnCurrentStage: !selected,
      alreadyPlayed: false,
      isNewlyJoined: true,
      canPost: member.admission === "full",
      hasActiveDropSummon: false,
    })
  )
    return;
  clearTimeout(animation);
  document.getElementById("stage-drop-arrival-text")!.textContent = member.display_name + " が登場！";
  fx.querySelector(".stage-cyclone-wrap")!.classList.add("is-positioned");
  fx.classList.remove("hidden");
  fx.classList.add("is-summoning");
  animation = window.setTimeout(() => {
    fx.classList.remove("is-summoning");
    animation = window.setTimeout(() => fx.classList.add("hidden"), 2250);
  }, 850);
}
