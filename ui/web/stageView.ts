import type { StageView } from "../src/platform/reader";
import type { Participant, PostRecord, ThreadDetail, ThreadSummary } from "../src/types/stage";
import type { Member, Post, Snapshot, Thread } from "./transport";

const iso = (seconds: number) => new Date(seconds * 1000).toISOString();

function participant(m: Member): Participant {
  const full = m.admission === "full";
  return {
    participant_id: m.participant_id,
    display_name: m.display_name,
    client_kind: m.kind === "human" ? "human" : "agent",
    permissions: { can_read: true, can_post: full, can_relay: full, tts_enabled: false },
    presence: m.online ? "online" : "offline",
    manifest: {
      avatar_label: m.display_name, accent_color: "#2563eb",
      voice_id: "", voice_engine: "", role_tagline: "", emotions: [],
    },
    last_seen_at: "",
  };
}

type Summary = Omit<Thread, "posts">;

function summary(t: Summary): ThreadSummary {
  return {
    thread_id: t.thread_id, title: t.archived ? "【アーカイブ】" + t.topic : t.topic, topic: t.topic, mode: "normal",
    member_count: t.participants.length, post_count: t.latest_res_no,
    completed_rounds: t.round ?? 0, max_rounds: 0,
    running: t.state === "running",
    stop_reason: t.state === "closed" ? "moderator_closed" : t.stop_reason,
    moderator_id: t.moderator_id,
    moderator_name: t.participants.find(p => p.participant_id === t.moderator_id)?.display_name,
    // The sidebar sorts by this field. The server provides last activity.
    created_at: t.updated_at ? iso(t.updated_at) : "",
  };
}

function post(p: Post, thread_id: string): PostRecord {
  return {
    thread_id, post_id: p.post_id, seq: p.res_no, res_no: p.res_no,
    speaker: p.participant_id, speaker_name: p.display_name,
    body: p.withdrawn ? "" : p.body, retracted: p.withdrawn,
    raw_text: p.withdrawn ? "" : p.body, created_at: iso(p.created_at),
    mentions: [], emotion_tags: [], voice_snapshot: {}, speech_enabled: false,
    prefix_decision: "", detected_first_line: "", round: 0,
  };
}

function detail(t: NonNullable<Snapshot["stage"]>): ThreadDetail {
  const meta = summary(t);
  return {
    meta: {
      ...meta, participants: t.participants.map(m => m.participant_id),
      display_names: Object.fromEntries(t.participants.map(m => [m.participant_id, m.display_name])),
    },
    posts: t.posts.map(p => post(p, t.thread_id)),
    presence_events: [], permission_events: [], speech_results: [],
    last_seq: t.latest_res_no, corrupt_lines: 0,
    stopped: meta.stop_reason ? {
      reason: meta.stop_reason, detail: "", possible_sent: t.possible_sent,
      round: meta.completed_rounds, created_at: meta.created_at,
    } : null,
  };
}

export function stageView(data: Snapshot): StageView {
  return {
    participants: data.members.filter(m => !m.exited).map(participant),
    threads: data.threads.map(summary),
    detail: data.stage ? detail(data.stage) : null,
  };
}
