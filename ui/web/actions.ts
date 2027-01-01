import { call, scope, RequestError, type Session, type Snapshot, type Thread } from "./transport";
import * as history from "./history";

type Person = { participant_id: string; display_name: string };
type Turn = {
  thread_id: string;
  turn_id: string;
  is_moderator: boolean;
  available_targets: Person[];
};

export function permissions(auth: Session, data: Snapshot) {
  const stage = data.stage;
  const me = data.members.find(m => m.participant_id === auth.participant_id && !m.exited);
  const full = auth.admission === "full" && me?.admission === "full";
  const joined = !!stage?.participants.some(p => p.participant_id === auth.participant_id);
  const control = !!stage && (data.manager || (full && stage.creator_id === auth.participant_id));
  const open = !!stage && !stage.archived && stage.state !== "closed";
  return { me, full, joined, control, open, canPost: full && joined && open };
}

const byId = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const button = (label: string, task: () => void) => {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "btn-mini";
  b.textContent = label;
  b.onclick = task;
  return b;
};
function options(select: HTMLSelectElement, people: Person[], value: string) {
  select.replaceChildren(...people.map(p => new Option(p.display_name, p.participant_id)));
  if (people.some(p => p.participant_id === value)) select.value = value;
}

export function mountActions(refresh: () => void, select: (id: string) => void, exit: () => void) {
  const account = document.createElement("div");
  account.className = "web-account";
  byId("sidebar").querySelector(".side-brand")!.after(account);
  const controls = document.createElement("div");
  controls.className = "web-controls";
  document.querySelector(".topbar")!.after(controls);
  const notice = document.createElement("div");
  notice.className = "web-notice";
  notice.role = "status";
  controls.after(notice);
  const create = byId<HTMLFormElement>("create-thread-form");
  const moderator = byId<HTMLSelectElement>("relay-first-select");
  const topic = byId<HTMLTextAreaElement>("topic-input");
  const memo = byId<HTMLTextAreaElement>("topic-premise-input");
  memo.placeholder = "司会と参加者に共有する前提（任意）";
  create.querySelector("summary")!.textContent = "前提メモ（任意）";
  const compose = byId<HTMLFormElement>("post-form");
  const body = byId<HTMLTextAreaElement>("post-body-input");
  const submit = byId<HTMLButtonElement>("btn-submit-post");
  const next = document.createElement("select");
  next.setAttribute("aria-label", "次の指名");
  byId("human-target-chips").replaceChildren(next);
  const saved = new Map<string, string>();
  let current: { auth: Session; data: Snapshot } | undefined;
  let turn: Turn | undefined;
  let draftKey: { thread: string; text: string; key: string } | undefined;
  let busy = false;

  function clear() {
    current = undefined;
    turn = draftKey = undefined;
    saved.clear();
    compose.reset();
    create.reset();
    history.clear();
    notice.textContent = "";
  }

  // Every mutation uses the session and thread for which the controls were
  // rendered. Only the server decides who the caller is and what they can do.
  async function send<T = unknown>(action: string, args: object = {}, done?: (value: T) => void) {
    const view = current;
    if (!view || busy) return;
    const { auth, data } = view;
    const id = data.stage?.thread_id ?? "";
    busy = true;
    notice.textContent = "";
    document.body.classList.add("web-sending");
    try {
      const result = await call<T>(action, { ...scope(auth, id), ...args });
      if (current?.auth !== auth) return;
      if (action === "leave" || action === "logout") return exit();
      if (done) done(result);
      else refresh();
    } catch (e) {
      if (current?.auth !== auth) return;
      if (e instanceof RequestError && e.status === 401) return exit();
      if (e instanceof RequestError && [403, 409].includes(e.status)) {
        if (action === "post" && turn?.thread_id === id) turn = undefined;
        notice.textContent = "権限または進行状況が変わりました。最新の状態を確認してください。";
        refresh();
      } else {
        notice.textContent = e instanceof RequestError ? "操作できません。入力と指名先を確認してください。" :
          "通信を確認して「更新」で結果を確認してください。";
      }
    } finally {
      busy = false;
      document.body.classList.remove("web-sending");
    }
  }

  create.onsubmit = e => {
    e.preventDefault();
    if (!current || !permissions(current.auth, current.data).full || !topic.value.trim()) return;
    void send<Thread>("create_thread", {
      topic: topic.value.trim(), memo: memo.value, moderator_id: moderator.value,
    }, t => {
      create.reset();
      select(t.thread_id);
    });
  };
  compose.onsubmit = e => {
    e.preventDefault();
    const t = current?.data.stage;
    if (!current || !t || !permissions(current.auth, current.data).canPost) return;
    const text = body.value.trim();
    if (!text) return;
    const active = turn?.thread_id === t.thread_id ? turn : undefined;
    if (!active && (draftKey?.thread !== t.thread_id || draftKey.text !== text)) {
      draftKey = { thread: t.thread_id, text, key: crypto.randomUUID() };
    }
    const reply = next.value === "close" ? { relay_action: "close" }
      : next.value ? { next_speaker: next.value } : {};
    void send("post", {
      body: text, ...(active ? { turn_id: active.turn_id, ...reply } : { idempotency_key: draftKey!.key }),
    }, () => {
      if (active) turn = undefined;
      draftKey = undefined;
      if (current?.data.stage?.thread_id === t.thread_id && body.value.trim() === text) body.value = "";
      if (saved.get(t.thread_id)?.trim() === text) saved.delete(t.thread_id);
      refresh();
    });
  };
  body.onkeydown = e => {
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && !e.isComposing) {
      e.preventDefault();
      compose.requestSubmit();
    }
  };

  function checkTurn() {
    if (turn) return select(turn.thread_id);
    void send<Turn>("wait_for_turn", { wait_seconds: 1 }, result => {
      if (!result.turn_id) {
        notice.textContent = "現在、指名はありません。";
        return refresh();
      }
      turn = result;
      if (current?.data.stage?.thread_id === result.thread_id) refresh();
      else select(result.thread_id);
    });
  }

  function render(auth: Session, data: Snapshot) {
    const previous = current?.data.stage?.thread_id;
    const t = data.stage;
    if (previous !== t?.thread_id) {
      if (previous) saved.set(previous, body.value);
      body.value = t ? saved.get(t.thread_id) ?? "" : "";
      notice.textContent = "";
      history.clear();
    }
    current = { auth, data };
    history.sync(t, auth, refresh);
    const { full, me, control, joined, open, canPost } = permissions(auth, data);
    const name = me?.display_name ?? "";
    if (turn && !data.threads.some(s => s.thread_id === turn?.thread_id && s.state === "running")) {
      turn = undefined;
    }
    account.replaceChildren();
    const label = document.createElement("strong");
    label.textContent = name + (full ? "（参加）" : "（見学）");
    account.append(label);
    if (data.manager) {
      const manage = document.createElement("a");
      manage.href = location.pathname + "?view=classic#manage";
      manage.textContent = "会場管理";
      account.append(manage);
    }
    account.append(button("退出", () => void send("leave")), button("ログアウト", () => void send("logout")));
    create.hidden = !full || !!t;
    options(moderator, data.moderator_candidates, moderator.value || auth.participant_id);
    const start = byId<HTMLButtonElement>("btn-create-and-relay");
    start.disabled = false;
    start.textContent = "スレッド作成";
    controls.replaceChildren();
    if (full && (turn || data.threads.some(s => s.state === "running"))) {
      const check = button(turn ? "指名先へ移動" : "指名を確認", checkTurn);
      if (!turn || turn.thread_id !== t?.thread_id) controls.append(check);
    }
    compose.hidden = !canPost;
    compose.classList.toggle("human-turn-active", !!turn && turn.thread_id === t?.thread_id);
    if (!t) return;
    const id = t.thread_id;
    if (t.memo) {
      const note = document.createElement("p");
      note.textContent = "前提　" + t.memo;
      byId("res-list").prepend(note);
    }
    byId("btn-export-html").textContent = "検索・HTML保存";
    byId("btn-export-html").onclick = history.openHistory;
    if (open && full) {
      controls.append(button(joined ? "降壇" : "登壇する",
        () => void send(joined ? "leave_thread" : "join_thread")));
    }
    if (control && t.state !== "running") {
      controls.append(button(t.archived ? "アーカイブ解除" : "アーカイブ",
        () => void send(t.archived ? "restore_thread" : "archive_thread")));
    }
    if (control && open) {
      if (t.state === "running") {
        controls.append(button("停止", () => void send("stop_relay")));
      } else {
        const sel = document.createElement("select");
        sel.setAttribute("aria-label", "司会を選択");
        const cast = t.participants.filter(p => data.moderator_candidates.some(m => m.participant_id === p.participant_id));
        options(sel, cast, t.moderator_id);
        const valid = cast.some(m => m.participant_id === t.moderator_id);
        if (!valid) sel.add(new Option("司会を選択", "", true, true), 0);
        sel.onchange = () => {
          if (sel.value) void send("assign_moderator", { moderator_id: sel.value });
        };
        const run = button(t.state === "ready" ? "開始" : "再開",
          () => void send(t.state === "ready" ? "start_relay" : "resume_relay"));
        run.disabled = !valid;
        controls.append("司会", sel, run);
      }
    }
    for (const post of t.posts) {
      if (post.participant_id !== auth.participant_id || post.withdrawn) continue;
      const header = byId("res-list").querySelector(`[data-post-id="${CSS.escape(post.post_id)}"] .res-head`);
      header?.append(button("撤回", () => {
        if (confirm("#" + post.res_no + " の発言を撤回しますか？")) void send("retract_post", { post_id: post.post_id });
      }));
    }
    const active = turn?.thread_id === id ? turn : undefined;
    byId("human-turn-bar").classList.toggle("hidden", !active);
    byId("human-turn-badge").textContent = "あなたの番です";
    byId("human-speaker-badge").textContent = name + (auth.participant_id === t.moderator_id ? "（司会）" : "");
    byId("human-speaker-badge").title = name;
    body.placeholder = active ? "指名への返答" : "発言を入力";
    body.disabled = submit.disabled = !canPost;
    submit.textContent = active ? "返答する" : "投稿する";
    if (!active) delete next.dataset.turn;
    if (active && next.dataset.turn !== active.turn_id) {
      next.dataset.turn = active.turn_id;
      options(next, active.available_targets, "");
      if (active.is_moderator) next.add(new Option("閉会する", "close"));
      else next.add(new Option("司会に戻す", "", true, true), 0);
    }
  }
  return { render, clear };
}
