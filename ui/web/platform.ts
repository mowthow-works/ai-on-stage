import type { StageReader } from "../src/platform/reader";
import { call, RequestError, snapshot, type Session } from "./transport";
import { stageView } from "./stageView";
import { mountActions } from "./actions";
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
    classic.title = "自動更新と音声再生を使う従来の舞台を開く";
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
      actions.clear();
      panels.forEach(panel => panel.inert = false);
      active?.abort();
      window.clearInterval(timer);
      session = undefined;
      document.body.classList.remove("reader-ready");
    }

    function fail(error: unknown) {
      reset();
      if (error instanceof RequestError && [401, 403, 409].includes(error.status)) return gate();
      document.body.classList.remove("immersive-mode");
      status.textContent = "接続できません。更新して再試行してください";
      document.body.classList.add("reader-error");
    }

    async function heartbeat(auth: Session) {
      try {
        const s = await call("heartbeat", { session_id: auth.session_id });
        if (session === auth && (!approved(s) || s.generation !== auth.generation ||
            s.event_id !== auth.event_id || s.admission !== auth.admission)) {
          reset();
          gate();
        }
      } catch (e) {
        if (session === auth) fail(e);
      }
    }

    async function load() {
      active?.abort();
      const { signal } = active = new AbortController();
      const id = selected();
      panels.forEach(panel => panel.inert = true);
      classic.href = location.pathname + "?view=classic" + location.hash;
      status.textContent = "読み込み中";
      try {
        if (!session) {
          const s = await call("status");
          if (signal.aborted) return;
          if (!approved(s)) return gate();
          const auth = await call("resume", { event_id: s.event_id, generation: s.generation });
          if (signal.aborted) return;
          if (!approved(auth)) return gate();
          session = auth;
          timer = window.setInterval(() => void heartbeat(auth), 15000);
        }
        const data = await snapshot(session, id, signal);
        if (signal.aborted) return;
        render(stageView(data));
        actions.render(session, data);
        status.textContent = id && (data.stage?.latest_res_no ?? 0) > 100
          ? "手動更新・最新100件" : "手動更新";
        document.body.classList.remove("reader-error");
        document.body.classList.add("reader-ready");
      } catch (e) {
        if (signal.aborted) return;
        if (id && e instanceof RequestError && [403, 404].includes(e.status)) {
          reader.select("");
          return;
        }
        fail(e);
      } finally {
        if (!signal.aborted) panels.forEach(panel => panel.inert = false);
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
