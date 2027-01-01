import { expect, it } from "vitest";
import { stageView } from "../../ui/web/stageView";
import type { Member, Snapshot, Thread } from "../../ui/web/transport";

const viewer: Member = {
  participant_id: "viewer", display_name: "見学者", admission: "observer",
  online: true, generation: 1, kind: "human",
};
const host = { ...viewer, participant_id: "host", display_name: "司会", admission: "full" };
const thread: Thread = {
  thread_id: "room", topic: "お題", memo: "", state: "running",
  archived: false, history_revision: 1, latest_res_no: 101,
  creator_id: "host", moderator_id: "host", participants: [host],
  possible_sent: false, posts: [],
};
const lobby: Snapshot = {
  members: [viewer, host, { ...viewer, participant_id: "left", exited: true }],
  threads: [thread, { ...thread, thread_id: "old", archived: true }],
  playback: [], avatars: [], moderator_candidates: [], manager: false,
  venue_seq: 847, offset: 0, server_ms: 1000,
};

it("keeps venue membership distinct from the selected cast", () => {
  const view = stageView(lobby);
  expect(view.detail).toBeNull();
  expect(view.threads.map(t => t.thread_id)).toEqual(["room", "old"]);
  expect(view.threads[1].title).toBe("【アーカイブ】お題");
  expect(view.participants.map(p => p.participant_id)).toEqual(["viewer", "host"]);
  expect(view.participants[0].permissions.can_post).toBe(false);
  expect(view.threads[0]).toMatchObject({ member_count: 1, post_count: 101, running: true });
  const stage = stageView({ ...lobby, stage: { ...thread, posts: [] } });
  expect(stage.detail?.meta.participants).toEqual(["host"]);
});

it("preserves thread numbering and omits withdrawn bodies in the displayed history", () => {
  const stage = { ...thread, posts: [{
    participant_id: "host", post_id: "last", display_name: "司会",
    body: "removed", speech_text: "", res_no: 101, created_at: 3600, withdrawn: true,
  }] };
  const view = stageView({ ...lobby, stage });
  expect(view.detail?.posts[0]).toMatchObject({
    res_no: 101, thread_id: "room", retracted: true, speaker: "host",
    raw_text: "", body: "", created_at: "1970-01-01T01:00:00.000Z",
  });
});
