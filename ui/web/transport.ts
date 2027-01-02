export type Session = {
  session_id: string;
  participant_id: string;
  generation: number;
  event_id: string;
  admission: string;
  exited?: boolean;
  reason?: string;
};
export type Member = Pick<Session, "participant_id" | "admission" | "exited" | "generation"> & {
  display_name: string;
  online: boolean;
  kind: string;
  message?: string;
  delegated?: boolean;
  can_stage?: boolean;
};
export type Post = {
  created_at: number;
  post_id: string;
  participant_id: string;
  display_name: string;
  body: string;
  withdrawn: boolean;
  withdraw_reason?: string;
  res_no: number;
};
export type SearchPostItem = Post & {
  thread_id: string;
  topic: string;
  archived: boolean;
  emotions: string[];
};
export type SearchPostsResponse = {
  total: number;
  has_more: boolean;
  items: SearchPostItem[];
  participants: { participant_id: string; display_name: string; count: number }[];
};
export type StagePost = Post & { speech_text: string };
export type Thread = {
  archived: boolean;
  history_revision: number;
  scene?: Record<string, unknown> | null;
  scene_revision?: number;
  recording_active?: boolean;
  max_rounds?: number;
  wait_for_speech?: boolean;
  max_speaker_turns?: number;
  min_max_rounds_to_resume?: number;
  relay_prompt?: string;
  thread_id: string;
  topic: string;
  memo: string;
  participants: Member[];
  state: string;
  creator_id: string;
  moderator_id: string;
  latest_res_no: number;
  round?: number;
  updated_at?: number;
  stop_reason?: string;
  possible_sent: boolean;
  posts: Post[];
};
export type MyTurn = {
  thread_id: string;
  topic: string;
  turn_id: string;
  delivered: boolean;
  deadline?: number | null;
  round: number;
  moderator_id: string;
  is_moderator: boolean;
  available_targets: { participant_id: string; display_name: string }[];
};
export type Snapshot = {
  venue_id?: string;
  event_id?: string;
  my_turn?: MyTurn | null;
  server_ms: number;
  offset: number;
  avatars: { id: string; participant_id: string; emotion: string; mouth: string }[];
  playback: {
    id: string;
    post_id: string | null;
    participant_id: string;
    start: number;
    duration: number;
    segments: { length: number; emotion: string }[];
  }[];
  venue_seq: number;
  manager: boolean;
  members: Member[];
  threads: Thread[];
  stage?: Omit<Thread, "posts"> & { posts: StagePost[] };
  moderator_candidates: Member[];
  management?: { members: Member[] };
};

export const admin = location.pathname === "/admin";
export class RequestError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

export async function send(path: string, body: object, signal?: AbortSignal) {
  const res = await fetch(path, {
    method: "POST",
    body: JSON.stringify(body),
    signal,
    credentials: "same-origin",
    headers: { "Content-Type": "application/json", ...(admin ? { "X-Stage-Role": "admin" } : {}) },
  });
  if (!res.ok) throw new RequestError(res.status, (await res.json().catch(() => ({}))).error ?? "API error");
  return res;
}

export async function call<T = Session>(action: string, args: object = {}): Promise<T> {
  return (await send(admin ? "/admin" : "/api", { action, ...args })).json();
}
export function scope(auth: Session, thread_id: string) {
  const { session_id, event_id, generation } = auth;
  return { session_id, event_id, generation, thread_id };
}
export async function snapshot(auth: Session, thread: string, signal: AbortSignal): Promise<Snapshot> {
  const before = Date.now();
  const data = await (await send("/snapshot", scope(auth, thread), signal)).json();
  data.offset = data.server_ms - (before + Date.now()) / 2;
  return data;
}

// A new tab or a reconnect starts with a consistent snapshot. Never replay past
// entrance animations or speech on a new connection.
export async function* changes(auth: Session, thread: string, venue_seq: number, signal: AbortSignal, summaries = false) {
  const response = await send("/events", { ...scope(auth, thread), venue_seq, thread_summaries: summaries }, signal);
  const reader = response.body!.pipeThrough(new TextDecoderStream()).getReader();
  let pending = "";
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) throw new Error("stream ended");
      pending = (pending + value).replaceAll("\r\n", "\n");
      let end: number;
      while ((end = pending.indexOf("\n\n")) >= 0) {
        const record = pending.slice(0, end);
        pending = pending.slice(end + 2);
        const field = (key: string) =>
          record
            .split("\n")
            .find((line) => line.startsWith(key + ":"))
            ?.slice(key.length + 1)
            .trimStart();
        const event = field("event");
        if (!event) continue;
        if (event !== "change") throw new Error(event);
        const change = JSON.parse(field("data")!);
        if (change.kind !== "checkpoint") yield { venueSeq: Number(field("id")), change };
      }
    }
  } finally {
    await reader.cancel().catch(() => {});
  }
}
