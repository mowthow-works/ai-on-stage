import type { StageReader } from "../src/platform/reader";
import { call, changes, RequestError, snapshot, type Session } from "./transport";
import { stageView } from "./stageView";
import { mountActions } from "./actions";
import { entrance, stopEffects } from "./entrance";
import "./reader.css";

// Build-time replacement for the desktop entry point. Never forward IPC by name.
export async function invoke(): Promise<never> {
  throw new Error("Desktop command unavailable in the browser");
}
export async function listen(): Promise<never> {
  throw new Error("Desktop events unavailable in the browser");
}

const gate = () => location.replace(location.pathname);
const selected = () => location.hash.startsWith("#stage/") ? location.hash.slice(7) : "";
const approved = (s: Session) => !s.exited && (s.admission === "full" || s.admission === "observer");

export const reader: StageReader = {
  select(id) {
    location.hash = id ? "stage/" + id : "";
  },

  async start(render) {
    const status = document.createElement("span");
    status.className = "pill";
    status.role = "status";
    const classic = document.createElement("a");
    classic.className = "btn-secondary";
    classic.textContent = "音声を聴く";
    classic.title = "音声再生を使う従来の舞台を開く";
    const refresh = document.createElement("button");
    refresh.className = "btn-secondary";
    refresh.textContent = "更新";
    refresh.classList.add("reader-refresh");
    document.querySelector(".top-info")!.append(status);
    document.querySelector(".top-actions")!.prepend(classic, refresh);

    let active: AbortController | undefined;
    let session: Session | undefined;
    let timer: number | undefined;
    const actions = mountActions(() => void load(), id => reader.select(id), () => {
      reset();
      gate();
    });
    const panels = document.querySelectorAll<HTMLElement>(".center, #sidebar");

    function reset() {
      stopEffects();
      actions.clear();
      panels.forEach(panel => panel.inert = false);
      active?.abort();
      window.clearInterval(timer);
      session = undefined;
      document.body.classList.remove("reader-ready");
    }

    let arrival = location.hash === "#arrival";
    if (arrival) history.replaceState(null, "", location.pathname + location.search);

    function ended() {
      reset();
      window.removeEventListener("hashchange", load);
      document.body.classList.remove("immersive-mode");
      status.textContent = "参加状態が変わりました";
      document.body.classList.add("reader-error");
      refresh.textContent = "現在の会場を開く";
      refresh.onclick = gate;
    }

    async function heartbeat(auth: Session) {
      try {
        const s = await call("heartbeat", { session_id: auth.session_id });
        if (session === auth && (!approved(s) || s.generation !== auth.generation ||
            s.event_id !== auth.event_id || s.admission !== auth.admission)) void load();
      } catch (e) {
        if (session === auth && e instanceof RequestError) void load();
      }
    }

    async function load() {
      active?.abort();
      stopEffects();
      const { signal } = active = new AbortController();
      const id = selected();
      const current = () => !signal.aborted && selected() === id;
      panels.forEach(panel => panel.inert = true);
      classic.href = location.pathname + "?view=classic" + location.hash;
      status.textContent = "読み込み中";
      let resume = !session;
      while (current()) {
        try {
          if (!session || resume) {
            const s = await call("status");
            if (!current()) return;
            if (!approved(s)) {
              reset();
              return gate();
            }
            if (session && (session.generation !== s.generation || session.event_id !== s.event_id ||
                session.participant_id !== s.participant_id)) return ended();
            const auth = await call("resume", { event_id: s.event_id, generation: s.generation });
            if (!current()) return;
            if (!approved(auth) || auth.participant_id !== s.participant_id) return ended();
            window.clearInterval(timer);
            session = auth;
            timer = window.setInterval(() => void heartbeat(auth), 15000);
            resume = false;
          }
          const auth = session;
          let data = await snapshot(auth, id, signal);
          if (!current()) return;
          render(stageView(data));
          actions.render(auth, data);
          status.textContent = "接続中 • LIVE";
          document.body.classList.remove("reader-error");
          document.body.classList.add("reader-ready");
          panels.forEach(panel => panel.inert = false);
          const me = data.members.find(m => m.participant_id === auth.participant_id);
          if (arrival && me) entrance(me, id);
          arrival = false;

          for await (const { venueSeq, change } of changes(auth, id, data.venue_seq, signal, true)) {
            if (!current()) return;
            // Filtered events can skip numbers. The server signals actual gaps with reset.
            if (venueSeq <= data.venue_seq) continue;
            const thread = data.threads.find(t => t.thread_id === change.thread_id);
            if (change.kind === "summary" && thread) {
              thread.latest_res_no = change.count;
              thread.updated_at = change.updated_at;
              data.venue_seq = venueSeq;
              render(stageView(data), true);
              continue;
            }
            const previous = data;
            if (change.kind === "posted" && thread && data.stage && change.thread_id === id &&
                change.post.res_no === data.stage.latest_res_no + 1) {
              thread.latest_res_no = change.post.res_no;
              thread.updated_at = change.post.created_at;
              data = { ...data, venue_seq: venueSeq, server_ms: change.server_ms, playback: change.playback,
                stage: { ...data.stage, latest_res_no: thread.latest_res_no,
                  posts: [...data.stage.posts, change.post].slice(-100) } };
            } else {
              data = await snapshot(auth, id, signal);
              if (!current()) return;
            }
            render(stageView(data));
            actions.render(auth, data);
            if (!id && previous.members !== data.members) {
              const newcomer = data.members.find(m => m.online && !m.exited &&
                !previous.members.some(old => old.participant_id === m.participant_id && !old.exited));
              if (newcomer) entrance(newcomer, id);
            }
          }
        } catch (e) {
          if (!current()) return;
          stopEffects();
          arrival = false;
          if (e instanceof RequestError && id && [400, 404].includes(e.status)) return reader.select("");
          if (e instanceof Error && e.message === "reset") continue;
          if (e instanceof RequestError && [401, 403, 409].includes(e.status)) {
            if (resume) {
              reset();
              return gate();
            }
            resume = true;
          }
          if (e instanceof Error && e.message === "end") resume = true;
          if (resume) {
            window.clearInterval(timer);
            document.body.classList.remove("reader-ready");
          }
          status.textContent = "再接続中…";
          document.body.classList.add("reader-error");
          await new Promise(resolve => setTimeout(resolve, 1000));
        }
      }
    }

    document.getElementById("btn-back-to-lobby")!.onclick = () => reader.select("");
    refresh.onclick = document.getElementById("btn-refresh-threads")!.onclick = () => void load();
    window.addEventListener("hashchange", load);
    window.addEventListener("pagehide", reset);
    window.addEventListener("pageshow", e => { if (e.persisted) void load(); });
    await load();
  },
};
