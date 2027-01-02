import { mountArrival } from "../src/stage/arrival";
import { shouldTriggerArrivalFxOnCurrentStage } from "../src/stage/phase1Helpers";
import type { Member } from "./transport";

const fx = mountArrival();
let animation = 0;
let positionRaf = 0;

function positionCycloneForParticipant(participantId: string): boolean {
  const cyclone = fx.querySelector<HTMLElement>(".stage-cyclone-wrap");
  if (!cyclone) return false;
  const escaped =
    typeof CSS !== "undefined" && typeof CSS.escape === "function"
      ? CSS.escape(participantId)
      : participantId.replace(/"/g, '\\"');
  const card =
    document.querySelector<HTMLElement>(`#stage-grid .stage-card[data-participant-id="${escaped}"]`) ??
    document.querySelector<HTMLElement>(`#actors [data-pid="${escaped}"]`);
  const target =
    card?.querySelector<HTMLElement>(".stage-avatar img, img") ??
    card ??
    document.getElementById("stage-pane") ??
    document.getElementById("stage");
  if (!target) return false;
  const r = target.getBoundingClientRect();
  if (r.width <= 0 || r.height <= 0) return false;
  cyclone.style.left = `${Math.round(r.left + r.width / 2)}px`;
  cyclone.style.top = `${Math.round(r.top + r.height / 2)}px`;
  cyclone.classList.add("is-positioned");
  return Boolean(card);
}

export function stopEffects() {
  clearTimeout(animation);
  cancelAnimationFrame(positionRaf);
  positionRaf = 0;
  const cyclone = fx.querySelector<HTMLElement>(".stage-cyclone-wrap");
  if (cyclone) {
    cyclone.classList.remove("is-positioned");
    cyclone.style.left = "";
    cyclone.style.top = "";
  }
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
  cancelAnimationFrame(positionRaf);
  positionRaf = 0;
  document.getElementById("stage-drop-arrival-text")!.textContent = member.display_name + " が登場！";
  if (!positionCycloneForParticipant(member.participant_id)) {
    positionRaf = requestAnimationFrame(() => {
      positionRaf = 0;
      positionCycloneForParticipant(member.participant_id);
    });
  }
  fx.classList.remove("hidden");
  fx.classList.add("is-summoning");
  animation = window.setTimeout(() => {
    positionCycloneForParticipant(member.participant_id);
    fx.classList.remove("is-summoning");
    animation = window.setTimeout(() => fx.classList.add("hidden"), 2250);
  }, 850);
}
