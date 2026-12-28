import { expect, it } from "vitest";
import { stalledSessionJob } from "../../ui/src/stage/stalledSession";

it("offers session wake only on the stalled, leased mascot's own row", () => {
  const muse = { participant_id: "muse", client_kind: "mascot", manifest: { capabilities: ["wake_session"] } };
  const jobs = { muse: "job-1" };
  expect(stalledSessionJob(muse, true, jobs)).toBe("job-1");
  expect(stalledSessionJob({ ...muse, participant_id: "gemini" }, true, jobs)).toBeUndefined();
  expect(stalledSessionJob({ ...muse, client_kind: "agent" }, true, jobs)).toBeUndefined();
  expect(stalledSessionJob({ ...muse, manifest: {} }, true, jobs)).toBeUndefined();
  expect(stalledSessionJob(muse, false, jobs)).toBeUndefined();
  expect(stalledSessionJob(muse, true, {})).toBeUndefined();
});
