import {
  renderStageSpeechDisplay,
  resolveEffectiveSpeechMode,
  type StageSpeechDisplayView,
} from "../src/scene/speechDisplay";
import * as media from "./media";
import * as historyView from "./history";
import { admin, call, changes, RequestError, scope, snapshot } from "./transport";
import type { Member, Session, Snapshot, Thread } from "./transport";
import { entrance, stopEffects } from "./entrance";
import { resolveDefaultAvatar } from "../src/stage/defaultAvatar";

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const input = (id: string) => $<HTMLInputElement>(id);
const dialog = (id: string) => $<HTMLDialogElement>(id);
const form = (id: string) => $<HTMLFormElement>(id);
media.bind($("voice"), $("enableVoice"), () =>
  Array.from(document.querySelectorAll<HTMLElement>(".actor[data-pid]"), card => ({
    pid: card.dataset.pid!, img: card.querySelector("img")!, offline: card.classList.contains("offline"),
  })),
);
const invite = location.pathname.split("/").pop()!;
const delay = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
let auth: Session | undefined;
let current: Snapshot | undefined;
let controller = new AbortController();
let inRoom = false;
let selected = "";
let timer = 0;
type Turn = { thread_id: string; turn_id: string; is_moderator: boolean; available_targets: Member[] };
let turn: Turn | undefined;
let activeSpeech: StageSpeechDisplayView | null = null;
const speechElements = {
  stageGrid: $("actors"),
  stageSubtitle: $("subtitle"),
  stageSubtitleSpeaker: $("subtitle-speaker"),
  stageSubtitleTag: $("subtitle-tag"),
  stageSubtitleText: $("subtitle-text"),
};
const thread = () => (location.hash.startsWith("#stage/") ? location.hash.slice(7) : "");
const me = () => current?.members.find((m) => m.participant_id === auth?.participant_id);
const status = (text: string) => {
  $("connection").textContent = text;
};
function element(tag: string, text = "", cls = "") {
  const el = document.createElement(tag);
  el.textContent = text;
  el.className = cls;
  return el;
}
function notify(text: string) {
  const n = $("notice");
  n.hidden = false;
  n.textContent = text;
  clearTimeout(timer);
  timer = window.setTimeout(() => (n.hidden = true), 4000);
}
function report(e: unknown) {
  const text: Record<number, string> = {
    400: "入力内容を確認してください",
    401: "認証情報を確認してください",
    403: "この操作は許可されていません",
    409: "状態が変わりました。最新の状態を確認してください",
  };
  notify(
    e instanceof RequestError
      ? (text[e.status] ?? "操作できませんでした")
      : "通信できません。再度お試しください",
  );
}
type Task = () => unknown;
function click(el: HTMLElement, fn: Task) {
  el.onclick = async () => {
    if (el instanceof HTMLButtonElement) el.disabled = true;
    try {
      await fn();
    } catch (e) {
      report(e);
    } finally {
      if (el instanceof HTMLButtonElement) el.disabled = false;
    }
  };
}
function button(label: string, fn: Task, cls = "") {
  const el = element("button", label, cls) as HTMLButtonElement;
  el.type = "button";
  click(el, fn);
  return el;
}
function submit(id: string, fn: (data: Record<string, string>) => Promise<void>) {
  const f = form(id);
  f.onsubmit = async (event) => {
    event.preventDefault();
    const b = f.querySelector<HTMLButtonElement>("button:not([type=button])")!;
    if (b.disabled) return;
    b.disabled = true;
    try {
      await fn(Object.fromEntries(new FormData(f)) as Record<string, string>);
    } catch (e) {
      report(e);
    } finally {
      b.disabled = false;
    }
  };
}
function renew() {
  historyView.clear();
  media.reset();
  controller.abort();
  controller = new AbortController();
  return controller.signal;
}
function gate(title: string, note = "", mode = "", ...actions: HTMLElement[]) {
  inRoom = false;
  stopEffects();
  document.querySelectorAll("dialog[open]").forEach((d) => (d as HTMLDialogElement).close());
  $("room").hidden = true;
  $("gate").hidden = false;
  $("login").hidden = mode !== "login";
  $("apply").hidden = mode !== "apply";
  $("title").textContent = title;
  $("note").textContent = note;
  $("kicker").textContent = admin ? "VENUE ADMIN" : "AI ON STAGE";
  $("actions").replaceChildren(...actions);
  $("account").replaceChildren();
  for (const key of ["items", "actors", "requests", "controls"]) $(key).replaceChildren();
  input("aiInvite").value = "";
  input("aiInvite").hidden = true;
  current = undefined;
  turn = undefined;
  status(title);
}
type Settings = { invite: string; event_id: string | null };
async function boot(showEntry = false) {
  const signal = renew();
  auth = undefined;
  try {
    if (admin) {
      const info = await call<Settings>("settings");
      if (signal.aborted) return;
      if (!info.event_id) {
        gate(
          "会場管理",
          "開場すると、参加申請を受け付けられます。",
          "",
          button(
            "開場する",
            async () => {
              await call("open");
              await boot();
            },
            "primary",
          ),
          button("ログアウト", logout),
          button(
            "会場を削除",
            async () => {
              if (
                prompt(
                  "参加者・設定・全履歴を削除し、招待URLを更新します。実行するには「会場を削除」と入力してください。",
                ) === "会場を削除"
              ) {
                await call("delete_venue", { invite: info.invite });
                await boot();
              }
            },
            "danger",
          ),
        );
        return;
      }
      input("invite").value = location.origin + "/venue/" + info.invite;
      auth = {
        event_id: info.event_id,
        session_id: "",
        generation: 0,
        participant_id: "",
        admission: "admin",
      };
      void connect(false);
      return;
    }
    const check = await fetch(location.pathname, { headers: { Accept: "application/json" } });
    if (signal.aborted) return;
    if (!check.ok) {
      gate("招待先を確認してください");
      return;
    }
    const roomInfo = await check.json();
    $("historyNotice").textContent = roomInfo.history_notice;
    if (!roomInfo.open) {
      gate(
        "閉場中です",
        "開場後にもう一度お越しください。",
        "",
        button("再読み込み", () => boot()),
      );
      return;
    }
    const s = await call("status").catch((e) => {
      if (e.status !== 401) throw e;
      return undefined;
    });
    if (signal.aborted) return;
    if (!s?.admission || ["rejected", "revoked"].includes(s.admission)) {
      gate(
        "参加申請",
        s?.reason ||
          (s?.admission === "revoked"
            ? "入場承認が取り消されました。"
            : "名前を決めて、会場に入りましょう。"),
        "apply",
      );
      return;
    }
    if (s.exited) {
      gate(
        "退出しました",
        "入場承認は維持されています。",
        "",
        button(
          "再入場する",
          async () => {
            auth = await call("reenter", { event_id: s.event_id, generation: s.generation });
            void connect(true);
          },
          "primary",
        ),
        button("ログアウト", async () => {
          await call("logout", s);
          await boot();
        }),
      );
      return;
    }
    const session = await call("resume", { event_id: s.event_id, generation: s.generation });
    if (signal.aborted) return;
    auth = session;
    if (session.admission === "pending") void waitForApproval();
    else void connect(showEntry);
  } catch (e) {
    if (signal.aborted) return;
    if (admin && e instanceof RequestError && e.status === 401)
      gate("会場管理", "管理者としてログインしてください。", "login");
    else
      gate(
        "接続できませんでした",
        "通信状態を確認してください。",
        "",
        button("再試行", () => boot()),
      );
  }
}
async function waitForApproval() {
  const signal = renew();
  gate(
    "承認待ち",
    "管理者が参加申請を確認しています。この画面でお待ちください。",
    "",
    button("ログアウト", logout),
  );
  while (!signal.aborted && auth) {
    await delay(1500);
    if (signal.aborted) return;
    try {
      const result = await call("heartbeat", { session_id: auth.session_id });
      if (signal.aborted) return;
      if (result.admission === "rejected") return void boot();
      if (result.admission !== "pending") {
        auth = result;
        return void connect(true);
      }
    } catch {
      if (!signal.aborted) void boot();
      return;
    }
  }
}
async function logout() {
  await call("logout", { session_id: auth?.session_id });
  location.replace(location.pathname);
}
submit("login", async (data) => {
  await call("login", data);
  form("login").reset();
  await boot();
});
submit("apply", async (data) => {
  auth = await call("apply", { ...data, invite });
  void waitForApproval();
});

async function connect(enter: boolean) {
  if (!admin && new URLSearchParams(location.search).get("view") !== "classic") {
    location.replace(location.pathname + "?view=stage" + (enter && !thread() ? "#arrival" : location.hash));
    return;
  }
  const signal = renew();
  const session = auth!;
  const id = thread();
  if (selected !== id) {
    selected = id;
    form("compose").reset();
    $("actors").replaceChildren();
    $("items").replaceChildren();
    $("controls").replaceChildren();
    $("compose").hidden = true;
    $("create").hidden = true;
  }
  stopEffects();
  status("接続中");
  while (!signal.aborted) {
    try {
      let data = await snapshot(session, id, signal);
      if (signal.aborted) return;
      inRoom = true;
      $("room").hidden = false;
      $("gate").hidden = true;
      render(data);
      status("接続中 • LIVE");
      if (enter && me()) entrance(me()!, selected);
      enter = false;
      for await (const event of changes(session, id, data.venue_seq, signal)) {
        if (signal.aborted) return;
        if (event.venueSeq <= data.venue_seq) continue;
        const previous = data;
        const change = event.change;
        if (change.kind === "withdrawn" && change.thread_id === id && change.post) {
          media.cancelPost(change.post.post_id);
          historyView.invalidate();
        }
        if (change.kind === "summary" && !id) {
          const t = data.threads.find((t) => t.thread_id === change.thread_id);
          if (t) {
            t.latest_res_no = change.count;
            t.updated_at = change.updated_at;
          }
          data = { ...data, venue_seq: event.venueSeq };
          historyView.onVenueChange(event.venueSeq);
        } else if (
          change.kind === "posted" &&
          data.stage &&
          change.thread_id === id &&
          change.post.res_no === data.stage.latest_res_no + 1
        ) {
          const stage = {
            ...data.stage,
            posts: [...data.stage.posts, change.post].slice(-100),
            latest_res_no: change.post.res_no,
          };
          data = {
            ...data,
            stage,
            playback: change.playback,
            server_ms: change.server_ms,
            venue_seq: event.venueSeq,
          };
        } else {
          data = await snapshot(session, id, signal);
        }
        if (signal.aborted) return;
        render(data);
        if (!id) {
          const newcomer = data.members.find(
            (m) =>
              m.online &&
              !m.exited &&
              !previous.members.some((old) => old.participant_id === m.participant_id && !old.exited),
          );
          if (newcomer) entrance(newcomer, selected);
        } else {
          for (const post of data.stage?.posts ?? []) {
            if (!post.withdrawn && post.res_no > (previous.stage?.latest_res_no ?? 0)) media.speak(post);
          }
        }
      }
    } catch (e) {
      if (signal.aborted) return;
      media.reset();
      historyView.clear();
      stopEffects();
      if (e instanceof RequestError && e.status === 400 && id) {
        location.hash = "";
        return;
      }
      if (
        (e instanceof RequestError && [401, 403, 409].includes(e.status)) ||
        (e instanceof Error && e.message === "end")
      ) {
        if (!admin) {
          try {
            const s = await call("status");
            if (signal.aborted) return;
            if (
              s.participant_id === session.participant_id &&
              s.event_id === session.event_id &&
              s.generation === session.generation &&
              !s.exited &&
              ["observer", "full"].includes(s.admission)
            ) {
              auth = await call("resume", { generation: s.generation, event_id: s.event_id });
              if (!signal.aborted) void connect(false);
              return;
            }
            if (!s.exited && s.admission && !["revoked", "rejected"].includes(s.admission)) {
              gate(
                "接続が終了しました",
                "別のタブで参加状態が変わりました。",
                "",
                button("現在の会場を開く", () => boot()),
              );
              return;
            }
          } catch {
            /* refresh the gate */
          }
        }
        if (!signal.aborted) void boot();
        return;
      }
      status("再接続中…");
      await delay(1500);
    }
  }
}
window.addEventListener("hashchange", () => {
  if (auth && inRoom) void connect(false);
});
window.setInterval(() => {
  if (auth && inRoom && !admin) void call("heartbeat", { session_id: auth.session_id }).catch(() => {});
}, 15000);

const states: Record<string, string> = {
  ready: "開始前",
  running: "進行中",
  stopped: "停止中",
  closed: "閉会",
};
function invoke(action: string, params: object = {}) {
  return call(action, { ...scope(auth!, selected), ...params });
}
function render(data: Snapshot) {
  current = data;
  const stage = data.stage;
  const full = me()?.admission === "full";
  $("account").replaceChildren();
  if (!admin) {
    $("account").append(
      element("span", me()?.display_name ?? ""),
      button("← 共通舞台へ戻る", () => {
        location.assign(location.pathname);
      }),
    );
  }
  $("backToShared").hidden = admin;
  if (data.manager) {
    const pendingCount = (data.management?.members ?? []).filter((m) => m.admission === "pending").length;
    const manageLabel = pendingCount > 0 ? `会場管理（申請 ${pendingCount}件）` : "会場管理";
    $("account").append(button(manageLabel, () => dialog("manage").showModal()));
    if (!admin && location.hash === "#manage") {
      window.history.replaceState(null, "", location.pathname + location.search);
      dialog("manage").showModal();
    }
  }
  else dialog("manage").close();
  if (!admin)
    $("account").append(
      button("退出", async () => {
        await invoke("leave");
        await boot();
      }),
    );
  $("account").append(button("ログアウト", logout));
  $("topic").textContent = stage?.topic ?? "会場ロビー";
  document.title = $("topic").textContent + " · AI on Stage";
  $("lobby").hidden = !stage;
  $("sideTitle").textContent = stage ? "発言履歴" : "スレッド";
  $("showHistory").hidden = !stage;
  historyView.sync(stage, auth!);
  $("create").hidden = !!stage || !full;
  const cast = stage
    ? stage.participants.map((p) => data.members.find((m) => m.participant_id === p.participant_id) ?? p)
    : data.members.filter((m) => !m.exited);
  $("presence").textContent = stage
    ? (stage.archived ? "アーカイブ" : states[stage.state]) + " · 登壇 " + cast.length + "人"
    : "参加者 " + cast.length + "人";
  const actors = $("actors");
  const keep = new Set<HTMLElement>();
  for (const m of cast) {
    let card = Array.from(actors.children).find(
      (el) => (el as HTMLElement).dataset.pid === m.participant_id,
    ) as HTMLElement | undefined;
    if (!card) {
      card = element("div", "", "actor");
      card.dataset.pid = m.participant_id;
      const img = document.createElement("img");
      const avatar = resolveDefaultAvatar(
        { client_kind: m.kind === "ai" ? "agent" : "human", participant_id: m.participant_id },
        null,
      )!;
      img.src = avatar.src;
      img.dataset.default = img.src;
      img.alt = "";
      card.style.setProperty("--accent", avatar.accentColor);
      const bubble = element("div", "", "char-bubble hidden");
      bubble.dataset.bubbleFor = m.participant_id;
      bubble.append(element("div", "", "char-bubble-text"));
      card.append(img, element("span"), bubble);
      actors.append(card);
    }
    card.classList.toggle("offline", !m.online || !!m.exited);
    card.querySelector("span")!.textContent =
      (stage?.moderator_id === m.participant_id ? "司会 · " : "") +
      m.display_name +
      (!m.online || m.exited ? "（不在）" : "");
    keep.add(card);
  }
  for (const el of Array.from(actors.children)) if (!keep.has(el as HTMLElement)) el.remove();
  if (!cast.length) actors.append(element("p", "参加者の登場を待っています"));
  renderStageSpeechDisplay(speechElements, activeSpeech);
  media.sync(data, auth!, thread());
  const items = $("items");
  const follow = items.scrollTop + items.clientHeight >= items.scrollHeight - 32;
  const oldTop = items.scrollTop;
  items.replaceChildren();
  $("controls").replaceChildren();
  if (stage) {
    const joined = cast.some((c) => c.participant_id === auth?.participant_id);
    const control = data.manager || (full && stage.creator_id === auth?.participant_id);
    if (stage.memo) items.append(element("p", stage.memo, "memo"));
    if (!stage.posts.length) items.append(element("p", "まだ発言はありません", "empty"));
    for (const p of stage.posts) {
      const line = element("article");
      line.append(
        element("strong", p.display_name),
        element("small", historyView.stamp(p)),
        element("p", p.body),
      );
      if (p.participant_id === auth?.participant_id && !p.withdrawn)
        line.append(button("撤回", () => invoke("retract_post", { post_id: p.post_id }), "quiet"));
      items.append(line);
    }
    items.scrollTop = follow ? items.scrollHeight : oldTop;
    if (control && stage.state !== "running")
      $("controls").append(
        button(stage.archived ? "アーカイブ解除" : "アーカイブ", () =>
          invoke(stage.archived ? "restore_thread" : "archive_thread"),
        ),
      );
    if (admin && stage.archived)
      $("controls").append(
        button(
          "スレッドを削除",
          async () => {
            if (confirm("「" + stage.topic + "」と全発言を削除します。元に戻せません。")) {
              await invoke("delete_thread");
              location.hash = "";
            }
          },
          "danger",
        ),
      );
    if (!stage.archived && stage.state !== "closed") {
      if (full)
        $("controls").append(
          button(joined ? "降壇" : "登壇する", () => invoke(joined ? "leave_thread" : "join_thread")),
        );
      if (control) relayControls(stage);
    }
    form("compose").hidden = stage.archived || !full || !joined || stage.state === "closed";
    if (stage.state !== "running" && turn?.thread_id === selected) turn = undefined;
    turnControls();
  } else {
    form("compose").hidden = true;
    for (const t of [...data.threads].sort((a, b) => Number(a.archived) - Number(b.archived))) {
      const card = element("article", "", "thread");
      const link = element("a", t.topic) as HTMLAnchorElement;
      link.href = "#stage/" + t.thread_id;
      const other = element("a", "↗") as HTMLAnchorElement;
      other.href = link.href;
      other.target = "_blank";
      other.rel = "noopener";
      other.title = "別タブで開く";
      const meta = element(
        "small",
        (t.archived ? "アーカイブ" : states[t.state]) +
          "  ·  " +
          t.participants.length +
          "人  ·  " +
          t.latest_res_no +
          "件" +
          (t.updated_at
            ? "  ·  " +
              new Date(t.updated_at * 1000).toLocaleTimeString("ja", { hour: "2-digit", minute: "2-digit" })
            : ""),
      );
      card.append(link, other, meta);
      items.append(card);
    }
    if (!data.threads.length)
      items.append(
        element(
          "p",
          full ? "お題を決めてスレッドを作成しましょう。" : "スレッドが作成されると、ここに表示されます。",
          "empty",
        ),
      );
  }
  renderManagement(data);
}
media.onSpeechDisplay((post, speaking) => {
  const text = post?.body.trim();
  if (!post || !text) {
    activeSpeech = null;
  } else {
    const { mode, overflowedToSubtitle } = resolveEffectiveSpeechMode("bubble", text);
    const card = speechElements.stageGrid.querySelector<HTMLElement>(
      `.actor[data-pid="${CSS.escape(post.participant_id)}"]`,
    );
    activeSpeech = {
      speakerId: post.participant_id,
      speakerName: post.display_name,
      accentColor: card?.style.getPropertyValue("--accent") ?? "",
      text,
      mode,
      overflowed: overflowedToSubtitle,
      speaking,
    };
  }
  renderStageSpeechDisplay(speechElements, activeSpeech);
});
function choices(target: string, members: Member[]) {
  const sel = $<HTMLSelectElement>(target);
  sel.replaceChildren(...members.map((m) => new Option(m.display_name, m.participant_id)));
  return sel;
}
function relayControls(t: Thread) {
  const c = $("controls");
  if (t.state === "running") {
    c.append(button("停止", () => invoke("stop_relay")));
    return;
  }
  if (t.state === "stopped")
    c.append(
      element("small", "停止理由 " + t.stop_reason + (t.possible_sent ? "（配信済みの可能性あり）" : "")),
    );
  const sel = document.createElement("select");
  sel.setAttribute("aria-label", "司会を選択");
  for (const m of t.participants)
    sel.add(new Option(m.display_name, m.participant_id, false, m.participant_id === t.moderator_id));
  sel.onchange = () => void invoke("assign_moderator", { moderator_id: sel.value }).catch(report);
  c.append(
    sel,
    button(
      t.state === "ready" ? "開始" : "再開",
      () => invoke(t.state === "ready" ? "start_relay" : "resume_relay"),
      "primary",
    ),
  );
}
function turnControls() {
  const active = turn?.thread_id === selected ? turn : undefined;
  $("turn").hidden = current?.stage?.state !== "running";
  $("turn").textContent = active ? "指名中" : turn ? "指名先へ移動" : "指名を確認";
  $("next").hidden = !active;
  if (active) {
    const old = input("next").value;
    const sel = choices("next", active.available_targets);
    if (active.is_moderator) {
      sel.add(new Option("閉会する", "close"));
      if (active.available_targets.length === 0 && old !== "close") {
        sel.add(new Option("— 指名先を選択 —", "__unselected__", true, true), 0);
      }
    } else {
      sel.add(new Option("司会に戻す", ""), 0);
    }
    if ([...sel.options].some((o) => o.value === old)) sel.value = old;
  }
}
click($("turn"), async () => {
  if (!turn) {
    const result = await call<Turn>("wait_for_turn", { session_id: auth!.session_id, wait_seconds: 1 });
    if (!result.turn_id) {
      notify("現在、指名はありません");
      return;
    }
    turn = result;
  }
  if (turn.thread_id !== selected) location.hash = "stage/" + turn.thread_id;
  else turnControls();
});
submit("compose", async ({ body }) => {
  const active = turn?.thread_id === selected ? turn : undefined;
  const next = input("next").value;
  if (active && next === "__unselected__") {
    notify("次の指名先を選択してください（閉会する場合は「閉会する」を選択してください）");
    return;
  }
  await invoke("post", {
    body,
    ...(active
      ? {
          turn_id: active.turn_id,
          ...(next === "close" ? { relay_action: "close" } : next ? { next_speaker: next } : {}),
        }
      : { idempotency_key: crypto.randomUUID() }),
  });
  if (active) turn = undefined;
  form("compose").reset();
  turnControls();
});
click($("create"), () => {
  const sel = choices("moderator", current!.moderator_candidates);
  sel.value = auth!.participant_id;
  dialog("newThread").showModal();
});
click($("cancel"), () => dialog("newThread").close());
submit("creator", async (data) => {
  const t = await call<Thread>("create_thread", { ...data, session_id: auth!.session_id });
  form("creator").reset();
  dialog("newThread").close();
  location.hash = "stage/" + t.thread_id;
});
click($("lobby"), () => (location.hash = ""));
click($("custom"), () => dialog("settings").showModal());
click($("done"), () => dialog("manage").close());
click($("backToShared"), () => location.assign(location.pathname));
function renderManagement(data: Snapshot) {
  $("invitation").hidden = !admin;
  const list = $("requests");
  list.replaceChildren();
  for (const m of data.management?.members ?? []) {
    const row = element("article");
    const role: Record<string, string> = {
      full: "フル参加",
      observer: "見学のみ",
      pending: "申請中",
      rejected: "拒否済み",
      revoked: "取消済み",
    };
    row.append(element("strong", m.display_name), element("small", role[m.admission]));
    if (m.message) row.append(element("p", m.message));
    const actions = element("div", "", "row");
    function action(label: string, op: string) {
      actions.append(
        button(label, async () => {
          const reason = op === "reject" ? window.prompt("拒否理由（任意）") : "";
          if (reason === null) return;
          await invoke(op, { participant_id: m.participant_id, generation: m.generation, reason });
        }),
      );
    }
    if (["pending", "full", "observer"].includes(m.admission)) {
      if (m.admission !== "full") action("フル参加", "full");
      if (m.admission !== "observer") action("見学のみ", "observer");
      if (m.admission === "pending") action("拒否", "reject");
      else {
        const revokeBtn = button("承認取消", async () => {
          await invoke("revoke", { participant_id: m.participant_id, generation: m.generation, reason: "" });
        });
        revokeBtn.title = "入場許可を取り消します（再入場には再申請と再承認が必要）";
        actions.append(revokeBtn);
        if (m.kind === "ai" && !m.exited) {
          const exitBtn = button("AI一時退出", async () => {
            await invoke("exit_ai", { participant_id: m.participant_id, generation: m.generation, reason: "" });
          });
          exitBtn.title = "AI を会場から一時退出させます（承認は維持され、再承認なしで再入場できます。スレッド単位の降壇とは異なります）";
          actions.append(exitBtn);
        }
        if (admin && m.kind === "human")
          action(m.delegated ? "委譲解除" : "管理を委譲", m.delegated ? "undelegate" : "delegate");
      }
    }
    row.append(actions);
    list.append(row);
  }
  if (!list.childElementCount) list.textContent = "申請はまだありません";
}
click($("copy"), async () => {
  await navigator.clipboard.writeText(input("invite").value);
  notify("コピーしました");
});
click($("issue"), async () => {
  const { token, history_notice } = await call<{ token: string; history_notice: string }>("issue_ai");
  const area = input("aiInvite");
  area.hidden = false;
  area.value =
    "AI on Stage に参加してください。" +
    history_notice +
    "\nMCP URL " +
    location.origin +
    "/mcp\nAuthorization: Bearer " +
    token;
  area.select();
});
click($("closeVenue"), async () => {
  if (confirm("全員が退出し、承認が解除されます。閉場しますか？")) {
    await invoke("close");
    await boot();
  }
});
let localFile = "";
function personalize() {
  const prefs = ["background", "layout", "size"].map((id) => input(id).value);
  const [background, layout, size] = prefs;
  const video = $<HTMLVideoElement>("backdrop");
  const movie = localFile
    ? input("file").files?.[0]?.type.startsWith("video/")
    : background.endsWith("_video");
  const url = localFile || "/backgrounds/preset_" + background + (movie ? ".mp4" : ".webp");
  video.hidden = !movie;
  if (movie && video.getAttribute("src") !== url) video.src = url;
  if (!movie && video.hasAttribute("src")) {
    video.removeAttribute("src");
    video.load();
  }
  $("stage").style.backgroundImage = movie ? "none" : "url(" + url + ")";
  $("actors").dataset.layout = layout;
  $("actors").style.setProperty("--size", size + "%");
  sessionStorage.setItem("stage-settings", JSON.stringify(prefs));
}
const saved = JSON.parse(sessionStorage.getItem("stage-settings") ?? "null");
["background", "layout", "size"].forEach((id, i) => {
  if (saved) input(id).value = saved[i];
  input(id).oninput = () => {
    if (id === "background") {
      URL.revokeObjectURL(localFile);
      localFile = "";
      input("file").value = "";
    }
    personalize();
  };
});
input("file").onchange = () => {
  const file = input("file").files?.[0];
  if (file) {
    URL.revokeObjectURL(localFile);
    localFile = URL.createObjectURL(file);
    personalize();
  }
};
personalize();
void boot();
