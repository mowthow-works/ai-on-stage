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
  const maxRoundsInput = byId<HTMLInputElement>("relay-max-rounds");
  const waitSpeechInput = byId<HTMLInputElement>("relay-wait-speech-checkbox");
  const advancedSummary = byId<HTMLElement>("relay-advanced-summary");
  const createStartBtn = byId<HTMLButtonElement>("btn-create-and-relay");
  const createOnlyBtn = byId<HTMLButtonElement>("btn-create-thread-only");
  const returnRunningBtn = byId<HTMLButtonElement>("btn-return-running-thread");
  const passBtn = byId<HTMLButtonElement>("btn-human-pass");
  const closeTurnBtn = byId<HTMLButtonElement>("btn-human-close");
  memo.placeholder = "司会と参加者に共有する前提（任意）";
  create.querySelector("summary")!.textContent = "前提メモ（任意）";

  // Inline custom relay prompt inside the create form's advanced details.
  const createPromptWrap = document.createElement("div");
  createPromptWrap.className = "web-relay-prompt-wrap";
  const createPromptLabel = document.createElement("label");
  createPromptLabel.className = "field-label";
  createPromptLabel.htmlFor = "web-create-relay-prompt";
  createPromptLabel.textContent = "💬 会話ルール（話題・進行・文体の指定、任意・最大1000文字）";
  const createPromptInput = document.createElement("textarea");
  createPromptInput.id = "web-create-relay-prompt";
  createPromptInput.rows = 2;
  createPromptInput.placeholder = "例：1〜2文で簡潔に、親しみやすい口調で掛け合う";
  const createPromptCount = document.createElement("div");
  createPromptCount.className = "web-char-count";
  createPromptCount.textContent = "0 / 1000";
  const syncCreateAdvanced = () => {
    const rounds = Math.min(50, Math.max(1, Number(maxRoundsInput.value) || 20));
    const len = Array.from(createPromptInput.value.trim()).length;
    createPromptCount.textContent = `${len} / 1000`;
    advancedSummary.textContent = `⚙ 会話設定（上限 ${rounds} 回${waitSpeechInput.checked ? "" : "・高速"}${len > 0 ? "・ルール有" : ""}）`;
  };
  maxRoundsInput.oninput = waitSpeechInput.onchange = createPromptInput.oninput = syncCreateAdvanced;
  createPromptWrap.append(createPromptLabel, createPromptInput, createPromptCount);
  byId("relay-advanced-details").querySelector(".relay-advanced-body")?.append(createPromptWrap);
  syncCreateAdvanced();

  // Thread settings dialog for existing ready/stopped threads (control only).
  const settingsDialog = document.createElement("dialog");
  settingsDialog.id = "web-thread-settings";
  settingsDialog.innerHTML = `
    <form method="dialog" id="web-thread-settings-form">
      <div class="toolbar">
        <strong>⚙ スレッドの会話設定</strong>
        <button type="button" id="web-ts-close">閉じる</button>
      </div>
      <label class="field-label">各参加者の発言上限（1〜50回）
        <input type="number" id="web-ts-max-rounds" min="1" max="50" value="20">
      </label>
      <div class="web-char-count" id="web-ts-rounds-hint"></div>
      <label class="inline-label" style="margin-top:8px">
        <input type="checkbox" id="web-ts-wait-speech" checked>
        <span>鑑賞モード（前の音声再生に合わせて次ターンへ進む）</span>
      </label>
      <label class="field-label" style="margin-top:8px">💬 会話ルール（話題・進行・文体の指定、任意・最大1000文字）
        <textarea id="web-ts-prompt" rows="4" placeholder="例：1〜2文で簡潔に話す"></textarea>
      </label>
      <div class="web-char-count" id="web-ts-prompt-count">0 / 1000</div>
      <div class="form-error hidden" id="web-ts-error" role="alert"></div>
      <div class="row" style="margin-top:12px;justify-content:flex-end">
        <button type="submit" class="btn-primary" id="web-ts-save">設定を保存</button>
      </div>
    </form>
  `;
  document.body.append(settingsDialog);
  const tsForm = settingsDialog.querySelector<HTMLFormElement>("#web-thread-settings-form")!;
  const tsMaxRounds = settingsDialog.querySelector<HTMLInputElement>("#web-ts-max-rounds")!;
  const tsRoundsHint = settingsDialog.querySelector<HTMLElement>("#web-ts-rounds-hint")!;
  const tsWaitSpeech = settingsDialog.querySelector<HTMLInputElement>("#web-ts-wait-speech")!;
  const tsPrompt = settingsDialog.querySelector<HTMLTextAreaElement>("#web-ts-prompt")!;
  const tsPromptCount = settingsDialog.querySelector<HTMLElement>("#web-ts-prompt-count")!;
  const tsError = settingsDialog.querySelector<HTMLElement>("#web-ts-error")!;
  const setTsError = (msg: string | null) => {
    tsError.textContent = msg ?? "";
    tsError.classList.toggle("hidden", !msg);
  };
  settingsDialog.querySelector<HTMLButtonElement>("#web-ts-close")!.onclick = () => settingsDialog.close();
  tsPrompt.oninput = () => {
    tsPromptCount.textContent = `${Array.from(tsPrompt.value.trim()).length} / 1000`;
  };
  tsForm.onsubmit = (e) => {
    e.preventDefault();
    setTsError(null);
    const rounds = Number(tsMaxRounds.value);
    if (!Number.isInteger(rounds) || rounds < 1 || rounds > 50) {
      setTsError("発言上限は 1〜50 の整数で指定してください。");
      return;
    }
    const promptVal = tsPrompt.value.trim();
    if (Array.from(promptVal).length > 1000) {
      setTsError("会話ルールは 1000 文字以内（Unicode文字数）で入力してください。");
      return;
    }
    void send(
      "update_thread_settings",
      {
        max_rounds: rounds,
        wait_for_speech: tsWaitSpeech.checked,
        relay_prompt: promptVal,
      },
      () => {
        setTsError(null);
        settingsDialog.close();
        refresh();
      },
      (msg) => {
        setTsError(msg);
      },
    );
  };
  function openThreadSettings(t: NonNullable<Snapshot["stage"]>) {
    setTsError(null);
    tsMaxRounds.value = String(t.max_rounds ?? 20);
    const maxTurns = t.max_speaker_turns ?? 0;
    tsRoundsHint.textContent =
      maxTurns >= 50
        ? `現在の最多リレー発言数: ${maxTurns} 回（上限 50 回に達しているため再開できません）`
        : maxTurns > 0
          ? `現在の最多リレー発言数: ${maxTurns} 回（再開には ${maxTurns + 1} 回以上が必要・撤回済みも累計に含みます）`
          : "※ 各参加者（司会含む）の確定リレー発言数でカウントされます（撤回済みも累計に含みます）";
    tsWaitSpeech.checked = t.wait_for_speech !== false;
    tsPrompt.value = t.relay_prompt ?? "";
    tsPromptCount.textContent = `${Array.from(tsPrompt.value.trim()).length} / 1000`;
    settingsDialog.showModal();
  }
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
  async function send<T = unknown>(
    action: string,
    args: object = {},
    done?: (value: T) => void,
    onError?: (msg: string) => void,
  ) {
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
      let msg: string;
      if (e instanceof RequestError && [403, 409].includes(e.status)) {
        if ((action === "post" || action === "pass_turn" || action === "close_thread") && turn?.thread_id === id) {
          turn = undefined;
        }
        msg =
          action === "update_thread_settings" && e.status === 409
            ? "音声の再生保留中またはスレッド進行中のため設定を変更できません。少し待ってから再度お試しください。"
            : action === "pass_turn" || action === "close_thread"
              ? "この順番はすでに処理済みか、権限・進行状況が変わりました。"
              : "権限または進行状況が変わりました。最新の状態を確認してください。";
        refresh();
      } else {
        msg = e instanceof RequestError
          ? "操作できません。入力と指名先を確認してください。"
          : "通信を確認して「更新」で結果を確認してください。";
      }
      if (onError) onError(msg);
      else notice.textContent = msg;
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
    const rounds = Number(maxRoundsInput.value) || 20;
    if (!Number.isInteger(rounds) || rounds < 1 || rounds > 50) {
      notice.textContent = "発言上限は 1〜50 の整数で指定してください。";
      return;
    }
    const promptVal = createPromptInput.value.trim();
    if (Array.from(promptVal).length > 1000) {
      notice.textContent = "会話ルールは 1000 文字以内で入力してください。";
      return;
    }
    void send<Thread>(
      "create_thread",
      {
        topic: topic.value.trim(),
        memo: memo.value,
        moderator_id: moderator.value,
        start_immediately: startImmediately,
        max_rounds: rounds,
        wait_for_speech: waitSpeechInput.checked,
        relay_prompt: promptVal,
      },
      t => {
        create.reset();
        chosenModerator = "";
        moderator.value = "";
        createPromptInput.value = "";
        syncCreateAdvanced();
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
        const maxRounds = t.max_rounds ?? 20;
        const maxTurns = t.max_speaker_turns ?? 0;
        const needsRaise = maxRounds <= maxTurns;
        const run = button(t.state === "ready" ? "開始" : "再開",
          () => void send(t.state === "ready" ? "start_relay" : "resume_relay"));
        run.disabled = !valid || needsRaise;
        controls.append("司会", sel, run, button("⚙ 会話設定", () => openThreadSettings(t)));
        if (needsRaise) {
          const hint = document.createElement("span");
          hint.className = "web-limit-hint";
          hint.textContent =
            maxTurns >= 50
              ? "上限50回到達（再開不可）"
              : `上限到達（再開は ${maxTurns + 1} 回以上へ）`;
          controls.append(hint);
        }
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
