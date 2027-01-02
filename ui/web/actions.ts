import { call, scope, RequestError, type MyTurn, type Session, type Snapshot, type Thread } from "./transport";
import * as history from "./history";

type Person = { participant_id: string; display_name: string };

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
  const createStartBtn = byId<HTMLButtonElement>("btn-create-and-relay");
  const createOnlyBtn = byId<HTMLButtonElement>("btn-create-thread-only");
  const returnRunningBtn = byId<HTMLButtonElement>("btn-return-running-thread");
  const passBtn = byId<HTMLButtonElement>("btn-human-pass");
  const closeTurnBtn = byId<HTMLButtonElement>("btn-human-close");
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
  let turn: MyTurn | undefined;
  let lastRunningThreadId: string | undefined;
  let chosenModerator = "";
  let draftKey: { thread: string; text: string; key: string } | undefined;
  let busy = false;
  moderator.onchange = () => { chosenModerator = moderator.value; };

  function clear() {
    current = undefined;
    turn = draftKey = lastRunningThreadId = undefined;
    chosenModerator = "";
    saved.clear();
    compose.reset();
    create.reset();
    history.clear();
    notice.textContent = "";
    returnRunningBtn.classList.add("hidden");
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
        if ((action === "post" || action === "pass_turn" || action === "close_thread") && turn?.thread_id === id) {
          turn = undefined;
        }
        notice.textContent =
          action === "pass_turn" || action === "close_thread"
            ? "この順番はすでに処理済みか、権限・進行状況が変わりました。"
            : "権限または進行状況が変わりました。最新の状態を確認してください。";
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

  function submitCreate(startImmediately: boolean) {
    if (!current || !permissions(current.auth, current.data).full || !topic.value.trim()) return;
    if (startImmediately && !moderator.value) {
      notice.textContent = "司会を選択できないため「スレッド作成」のみ実行できます。";
      return;
    }
    void send<Thread>(
      "create_thread",
      {
        topic: topic.value.trim(),
        memo: memo.value,
        moderator_id: moderator.value,
        start_immediately: startImmediately,
      },
      t => {
        create.reset();
        chosenModerator = "";
        moderator.value = "";
        select(t.thread_id);
      },
    );
  }

  create.onsubmit = e => {
    e.preventDefault();
    submitCreate(true);
  };
  createOnlyBtn.onclick = () => submitCreate(false);

  compose.onsubmit = e => {
    e.preventDefault();
    const t = current?.data.stage;
    if (!current || !t || !permissions(current.auth, current.data).canPost) return;
    const text = body.value.trim();
    if (!text) return;
    const active = turn?.thread_id === t.thread_id ? turn : undefined;
    if (active && next.value === "__missing__") {
      notice.textContent = "選択していた指名先が離席しました。指名先を選び直してください。";
      return;
    }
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

  passBtn.onclick = () => {
    const t = current?.data.stage;
    if (!current || !t) return;
    const active = turn?.thread_id === t.thread_id ? turn : undefined;
    if (!active) return;
    if (next.value === "__missing__") {
      notice.textContent = "選択していた指名先が離席しました。パス先を選び直してください。";
      return;
    }
    // Never pass "close" sentinel as a participant ID; preserve composer draft untouched.
    const chosen = next.value && next.value !== "close" ? next.value : "";
    if (active.is_moderator && !chosen && active.available_targets.length > 1) {
      notice.textContent = "パス先の登壇者を選択してください。";
      return;
    }
    const target = chosen || (active.is_moderator && active.available_targets.length === 1
      ? active.available_targets[0].participant_id
      : "");
    void send("pass_turn", {
      turn_id: active.turn_id,
      ...(target ? { next_speaker: target } : {}),
    }, () => {
      turn = undefined;
      refresh();
    });
  };

  closeTurnBtn.onclick = () => {
    const t = current?.data.stage;
    if (!current || !t) return;
    const active = turn?.thread_id === t.thread_id ? turn : undefined;
    if (!active || !active.is_moderator) return;
    if (!window.confirm("発言を追加せずにこの会話を閉会しますか？")) return;
    void send("close_thread", { turn_id: active.turn_id }, () => {
      turn = undefined;
      refresh();
    });
  };

  function checkTurn() {
    if (turn) return select(turn.thread_id);
    void send<MyTurn>("wait_for_turn", { wait_seconds: 1 }, result => {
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

    // Always synchronize active turn from authoritative snapshot.my_turn (read-only across tabs).
    turn = data.my_turn ?? undefined;
    if (t?.state === "running") {
      lastRunningThreadId = t.thread_id;
    } else if (lastRunningThreadId && !data.threads.some(th => th.thread_id === lastRunningThreadId && th.state === "running")) {
      lastRunningThreadId = undefined;
    }
    const returnTargetId =
      (lastRunningThreadId && lastRunningThreadId !== t?.thread_id ? lastRunningThreadId : undefined) ??
      data.threads.find(th => th.state === "running" && th.thread_id !== t?.thread_id)?.thread_id;
    returnRunningBtn.classList.toggle("hidden", !returnTargetId);
    returnRunningBtn.onclick = () => {
      if (returnTargetId) select(returnTargetId);
    };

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
    if (chosenModerator && !data.moderator_candidates.some(m => m.participant_id === chosenModerator)) {
      chosenModerator = "";
    }
    options(moderator, data.moderator_candidates, chosenModerator || auth.participant_id);
    const hasModerator = data.moderator_candidates.length > 0 && !!moderator.value;
    createStartBtn.disabled = !hasModerator;
    createStartBtn.textContent = "▶ 会話を始める";
    createOnlyBtn.disabled = false;
    createOnlyBtn.textContent = "スレッド作成";

    controls.replaceChildren();
    if (full && turn && turn.thread_id !== t?.thread_id) {
      const jump = button(`🔔 あなたの番です（${turn.topic.slice(0, 14)}へ移動）`, () => select(turn!.thread_id));
      jump.classList.add("btn-primary");
      controls.append(jump);
    } else if (full && !turn && data.threads.some(s => s.state === "running")) {
      controls.append(button("指名を確認", checkTurn));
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
        const valid = cast.some(p => p.participant_id === t.moderator_id);
        if (!valid) sel.add(new Option("司会を選択", "", true, true), 0);
        sel.onchange = () => {
          if (sel.value) void send("assign_moderator", { moderator_id: sel.value });
        };
        const run = button(t.state === "ready" ? "開始" : "再開",
          () => void send(t.state === "ready" ? "start_relay" : "resume_relay"));
        run.disabled = !valid;
        controls.append("司会", sel, run);
        if (t.state === "stopped") {
          controls.append(button("この会議を閉会する", () => {
            if (window.confirm("停止中のこの会議を閉会しますか？")) {
              void send("close_thread", {});
            }
          }));
        }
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
    byId("human-turn-badge").textContent = "🟢 あなたの番です";
    closeTurnBtn.classList.toggle("hidden", !active?.is_moderator);
    byId("human-speaker-badge").textContent = name + (auth.participant_id === t.moderator_id ? "（司会）" : "");
    byId("human-speaker-badge").title = name;
    body.placeholder = active ? "指名への返答" : "発言を入力";
    body.disabled = submit.disabled = !canPost;
    submit.textContent = active ? "返答する" : "投稿する";
    if (!active) {
      delete next.dataset.turn;
      next.replaceChildren();
    } else {
      const sameTurn = next.dataset.turn === active.turn_id;
      const prevVal = sameTurn ? next.value : "";
      const prevMissing =
        sameTurn &&
        (prevVal === "__missing__" ||
          (prevVal !== "" &&
            prevVal !== "close" &&
            !active.available_targets.some(p => p.participant_id === prevVal)));
      next.dataset.turn = active.turn_id;
      options(next, active.available_targets, prevMissing ? "" : prevVal);
      if (active.is_moderator) {
        next.add(new Option("閉会する", "close"));
        if (prevVal === "close") next.value = "close";
      } else {
        next.add(new Option("司会に戻す", "", prevVal === "", prevVal === ""), 0);
      }
      if (prevMissing) {
        next.add(new Option("指名先を選び直してください", "__missing__", true, true), 0);
        notice.textContent = "選択していた指名先が離席しました。指名先を選び直してください。";
      }
    }
  }
  return { render, clear };
}
