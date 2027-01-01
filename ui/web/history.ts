/// <reference types="vite/client" />
import { admin, call, scope, type Post, type Session, type Thread } from "./transport";
import markup from "./history-dialog.html?raw";

document.body.insertAdjacentHTML("beforeend", markup);
const dialog = document.querySelector<HTMLDialogElement>("#history")!;
const query = dialog.querySelector<HTMLInputElement>("#historyQuery")!;
const rows = document.getElementById("historyRows")!;
const count = document.getElementById("historyCount")!;
const save = dialog.querySelector<HTMLButtonElement>("#saveHistory")!;
const more = dialog.querySelector<HTMLButtonElement>("#moreHistory")!;
let stage: Thread | undefined;
let session: Session;
let posts: Post[] = [];
let version = 0;
let refreshNeeded = false;
let limit = 100;
let afterWithdrawal: (() => void) | undefined;

export function stamp(p: Post) {
  return "#" + p.res_no + " · " + new Date(p.created_at * 1000).toLocaleString("ja-JP");
}
function node(tag: string, text: string) {
  const el = document.createElement(tag);
  el.textContent = text;
  return el;
}
function article(p: Post) {
  const line = document.createElement("article");
  line.append(node("strong", p.display_name), node("small", stamp(p)), node("p", p.body));
  return line;
}

function render() {
  const term = query.value.trim().toLocaleLowerCase();
  const matches = term
    ? posts.filter((p) => [p.display_name, p.body].some((t) => t.toLocaleLowerCase().includes(term)))
    : posts;
  rows.replaceChildren();
  count.textContent = matches.length + " 件 / 全 " + posts.length + " 件";
  more.hidden = matches.length <= limit;
  for (const p of matches.slice(0, limit)) {
    const line = article(p);
    if (!p.withdrawn && (admin || session.participant_id === p.participant_id)) {
      const button = document.createElement("button");
      button.textContent = admin ? "発言を削除" : "撤回";
      button.onclick = async () => {
        if (!stage || !confirm("#" + p.res_no + " の発言を" + button.textContent + "しますか？")) return;
        button.disabled = true;
        try {
          await call(admin ? "delete_post" : "retract_post", {
            ...scope(session, stage.thread_id),
            post_id: p.post_id,
          });
          if (afterWithdrawal) {
            invalidate();
            afterWithdrawal();
          }
        } catch {
          count.textContent = "操作できませんでした。履歴を開き直してください。";
          button.disabled = false;
        }
      };
      line.append(button);
    }
    rows.append(line);
  }
}

function download(t: Thread, all: Post[]) {
  // Build a static document exclusively from text nodes. No scripts, credentials,
  // participant identifiers or live resource URLs are part of the export.
  const doc = document.implementation.createHTMLDocument(t.topic);
  doc.documentElement.lang = "ja";
  const charset = doc.createElement("meta");
  charset.setAttribute("charset", "utf-8");
  doc.head.prepend(charset);
  doc.head.append(
    node(
      "style",
      "body{font:16px/1.7 system-ui;max-width:48rem;margin:auto;padding:1rem;color:#16233a;overflow-wrap:anywhere}article{border-top:1px solid #ccd5e4;padding:1rem 0}small{margin-left:1rem;color:#526580}p{white-space:pre-wrap}",
    ),
  );
  doc.body.append(node("h1", t.topic), node("p", t.memo));
  for (const p of all) doc.body.append(article(p));
  const blob = new Blob(["<!doctype html>\n", doc.documentElement.outerHTML], {
    type: "text/html;charset=utf-8",
  });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = "AI-on-Stage-" + t.thread_id + ".html";
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 60000);
}

export function invalidate() {
  refreshNeeded = true;
  version++;
  posts = [];
  rows.replaceChildren();
  more.hidden = true;
  save.disabled = true;
  query.disabled = true;
  count.textContent = "履歴を読み込み中…";
}
export function clear() {
  dialog.close();
  invalidate();
  stage = undefined;
  query.value = "";
}
async function load(exporting = false) {
  if (!stage || !dialog.open) return;
  const t = stage;
  invalidate();
  refreshNeeded = false;
  const request = version;
  const all: Post[] = [];
  let after = 0;
  let revision: number | undefined;
  let end = 0;
  try {
    do {
      const page = await call<Thread>("read_thread", { ...scope(session, t.thread_id), after_res_no: after });
      if (request !== version) return;
      if (revision === undefined) {
        revision = page.history_revision;
        end = page.latest_res_no;
      }
      // A withdrawal between pages invalidates the entire export.
      if (page.history_revision !== revision) throw Error("history changed");
      all.push(...page.posts.filter((p) => p.res_no <= end));
      const next = page.posts.at(-1)?.res_no ?? 0;
      if (after < end && next <= after) throw Error("no progress");
      after = next;
    } while (after < end);
    posts = all;
    query.disabled = false;
    save.disabled = false;
    if (exporting) download(t, all);
    // A download has a fixed upper bound. Catch up the open dialog separately.
    appendRecent();
  } catch {
    if (request === version) count.textContent = "履歴を取得できませんでした。閉じて開き直してください。";
  }
}
function appendRecent() {
  if (!stage) return;
  const after = posts.at(-1)?.res_no ?? 0;
  if (stage.latest_res_no > after) {
    const recent = stage.posts.filter((p) => p.res_no > after);
    if (recent[0]?.res_no !== after + 1) {
      void load();
      return;
    }
    posts.push(...recent);
  }
  render();
}
export function sync(next: Thread | undefined, auth: Session, refresh?: () => void) {
  afterWithdrawal = refresh;
  const previous = stage;
  stage = next;
  session = auth;
  if (!dialog.open) return;
  if (!next || previous?.thread_id !== next.thread_id) {
    clear();
    return;
  }
  if (refreshNeeded || previous.history_revision !== next.history_revision) void load();
  else if (!query.disabled && previous.latest_res_no !== next.latest_res_no) appendRecent();
}
export function openHistory() {
  if (!stage) return;
  document.getElementById("historyTopic")!.textContent = stage.topic;
  query.value = "";
  limit = 100;
  dialog.showModal();
  void load();
}
document.getElementById("showHistory")?.addEventListener("click", openHistory);
query.oninput = () => {
  limit = 100;
  render();
  rows.scrollTop = 0;
};
more.onclick = () => {
  limit += 100;
  render();
};
save.onclick = () => void load(true);
document.getElementById("hideHistory")!.onclick = () => dialog.close();
dialog.onclose = () => {
  invalidate();
  query.value = "";
};
