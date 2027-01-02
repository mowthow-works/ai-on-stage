/// <reference types="vite/client" />
import {
  admin,
  call,
  scope,
  type Post,
  type SearchPostItem,
  type SearchPostsResponse,
  type Session,
  type Thread,
} from "./transport";
import markup from "./history-dialog.html?raw";

const MAX_WITHDRAW_REASON_CHARS = 120;
const PAGE_SIZE = 100;

document.body.insertAdjacentHTML("beforeend", markup);
const dialog = document.querySelector<HTMLDialogElement>("#history")!;
const topicEl = document.getElementById("historyTopic")!;
const scopeThreadBtn = document.getElementById("historyScopeThread") as HTMLButtonElement;
const scopeAllBtn = document.getElementById("historyScopeAll") as HTMLButtonElement;
const query = dialog.querySelector<HTMLInputElement>("#historyQuery")!;
const mineCheck = document.getElementById("historyMine") as HTMLInputElement;
const participantSel = document.getElementById("historyParticipant") as HTMLSelectElement;
const emotionSel = document.getElementById("historyEmotion") as HTMLSelectElement;
const includeWithdrawnCheck = document.getElementById("historyIncludeWithdrawn") as HTMLInputElement;
const datePresets = document.getElementById("historyDatePresets")!;
const dateFromInput = document.getElementById("historyDateFrom") as HTMLInputElement;
const dateToInput = document.getElementById("historyDateTo") as HTMLInputElement;
const rows = document.getElementById("historyRows")!;
const count = document.getElementById("historyCount")!;
const save = dialog.querySelector<HTMLButtonElement>("#saveHistory")!;
const more = dialog.querySelector<HTMLButtonElement>("#moreHistory")!;

const retractPanel = document.getElementById("historyRetractPanel")!;
const retractMeta = document.getElementById("historyRetractMeta")!;
const retractReasonInput = document.getElementById("historyRetractReason") as HTMLInputElement;
const retractCount = document.getElementById("historyRetractCount")!;
const retractError = document.getElementById("historyRetractError")!;
const retractExecuteBtn = document.getElementById("historyRetractExecute") as HTMLButtonElement;
const retractCancelBtn = document.getElementById("historyRetractCancel") as HTMLButtonElement;

type SearchScope = "thread" | "all";
type DatePreset = "all" | "today" | "7d" | "30d" | "custom";

let stage: Thread | undefined;
let session: Session;
let searchScope: SearchScope = "thread";
let datePreset: DatePreset = "all";
let items: SearchPostItem[] = [];
let totalCount = 0;
let hasMore = false;
let version = 0;
let exportVersion = 0;
let needsRefresh = false;
let lastVenueSeq: number | undefined;
let debounceTimer: number | null = null;
let afterWithdrawal: (() => void) | undefined;
let onSelectThread: ((threadId: string) => void) | undefined;
let pendingRetract: { item: SearchPostItem; isAdminDelete: boolean } | null = null;

export function formatPostDisplayBody(p: {
  body: string;
  withdrawn: boolean;
  withdraw_reason?: string;
}): string {
  const reason = p.withdraw_reason?.trim();
  if (p.withdrawn && reason) {
    return `${p.body}（理由: ${reason}）`;
  }
  return p.body;
}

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
  line.append(
    node("strong", p.display_name),
    node("small", stamp(p)),
    node("p", formatPostDisplayBody(p)),
  );
  return line;
}

function toYmd(d: Date): string {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

function parseDateBounds(): { from_ts?: number; to_ts?: number; error?: string } {
  const fromStr = dateFromInput.value.trim();
  const toStr = dateToInput.value.trim();
  let from_ts: number | undefined;
  let to_ts: number | undefined;
  if (fromStr) {
    const [y, m, d] = fromStr.split("-").map(Number);
    if (y && m && d) {
      from_ts = Math.floor(new Date(y, m - 1, d, 0, 0, 0, 0).getTime() / 1000);
    }
  }
  if (toStr) {
    const [y, m, d] = toStr.split("-").map(Number);
    if (y && m && d) {
      to_ts = Math.floor(new Date(y, m - 1, d, 23, 59, 59, 999).getTime() / 1000);
    }
  }
  if (from_ts !== undefined && to_ts !== undefined && from_ts > to_ts) {
    return { error: "開始日は終了日以前を指定してください。" };
  }
  return { from_ts, to_ts };
}

function applyDatePreset(preset: DatePreset) {
  datePreset = preset;
  for (const btn of datePresets.querySelectorAll<HTMLButtonElement>("[data-preset]")) {
    btn.classList.toggle("active", btn.dataset.preset === preset);
  }
  if (preset === "all") {
    dateFromInput.value = "";
    dateToInput.value = "";
  } else if (preset !== "custom") {
    const now = new Date();
    const end = new Date(now.getFullYear(), now.getMonth(), now.getDate());
    const start = new Date(end);
    if (preset === "7d") start.setDate(start.getDate() - 6);
    else if (preset === "30d") start.setDate(start.getDate() - 29);
    dateFromInput.value = toYmd(start);
    dateToInput.value = toYmd(end);
  }
}

function syncScopeUi() {
  const hasStage = !!stage;
  scopeThreadBtn.disabled = !hasStage;
  if (!hasStage) searchScope = "all";
  scopeThreadBtn.classList.toggle("active", searchScope === "thread");
  scopeThreadBtn.setAttribute("aria-selected", String(searchScope === "thread"));
  scopeAllBtn.classList.toggle("active", searchScope === "all");
  scopeAllBtn.setAttribute("aria-selected", String(searchScope === "all"));
  topicEl.textContent =
    searchScope === "thread" && stage
      ? `スレッド: ${stage.topic}`
      : "会場内の全スレッド横断検索";
  save.disabled = !hasStage;
  save.title = hasStage
    ? `「${stage!.topic}」の全件を静的 HTML で保存します`
    : "HTML保存はスレッドを開いた状態で実行できます";
  participantSel.disabled = mineCheck.checked;
}

function closeRetractPanel() {
  pendingRetract = null;
  retractPanel.hidden = true;
  retractReasonInput.value = "";
  retractCount.textContent = `0 / ${MAX_WITHDRAW_REASON_CHARS}`;
  retractError.hidden = true;
  retractError.textContent = "";
  retractExecuteBtn.disabled = false;
}

function openRetractPanel(item: SearchPostItem, isAdminDelete: boolean) {
  pendingRetract = { item, isAdminDelete };
  const label = isAdminDelete ? "管理者削除" : "撤回";
  retractMeta.textContent = `${item.topic} #${item.res_no}（${item.display_name}）を${label}します`;
  retractReasonInput.value = "";
  retractCount.textContent = `0 / ${MAX_WITHDRAW_REASON_CHARS}`;
  retractError.hidden = true;
  retractError.textContent = "";
  retractExecuteBtn.disabled = false;
  retractPanel.hidden = false;
  retractReasonInput.focus();
}

function populateParticipants(list: SearchPostsResponse["participants"]) {
  const prev = participantSel.value;
  participantSel.replaceChildren(new Option("参加者: すべて", ""));
  for (const p of list) {
    participantSel.add(new Option(`${p.display_name} (${p.count}件)`, p.participant_id));
  }
  if (prev && list.some((p) => p.participant_id === prev)) {
    participantSel.value = prev;
  }
}

function renderList() {
  rows.replaceChildren();
  count.textContent =
    totalCount > items.length
      ? `${items.length} 件表示 / 一致 ${totalCount} 件`
      : `${totalCount} 件一致`;
  more.hidden = !hasMore;
  for (const p of items) {
    const line = article(p);
    if (searchScope === "all") {
      const threadChip = document.createElement("span");
      threadChip.className = "history-thread-chip";
      threadChip.textContent = p.archived ? `【アーカイブ】${p.topic}` : p.topic;
      line.prepend(threadChip);
      if (onSelectThread && p.thread_id !== stage?.thread_id) {
        const jumpBtn = document.createElement("button");
        jumpBtn.type = "button";
        jumpBtn.className = "btn-mini history-jump-btn";
        jumpBtn.textContent = "スレッドへ移動";
        jumpBtn.onclick = () => {
          dialog.close();
          onSelectThread?.(p.thread_id);
        };
        line.append(jumpBtn);
      }
    }
    if (!p.withdrawn && (admin || session.participant_id === p.participant_id)) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "btn-mini";
      btn.textContent = admin ? "発言を削除" : "撤回";
      btn.onclick = () => openRetractPanel(p, admin);
      line.append(btn);
    }
    rows.append(line);
  }
}

async function runSearch(append = false) {
  if (!dialog.open || !session) return;
  const reqVer = ++version;
  syncScopeUi();
  const bounds = parseDateBounds();
  if (bounds.error) {
    items = [];
    totalCount = 0;
    hasMore = false;
    count.textContent = bounds.error;
    rows.replaceChildren();
    more.hidden = true;
    return;
  }
  const offset = append ? items.length : 0;
  if (!append) {
    items = [];
    rows.replaceChildren();
    more.hidden = true;
    count.textContent = "検索中…";
  } else {
    more.disabled = true;
  }

  const targetThreadId = searchScope === "thread" ? stage?.thread_id ?? "" : "";
  try {
    const res = await call<SearchPostsResponse>("search_posts", {
      ...scope(session, targetThreadId),
      query: query.value.trim(),
      mine: mineCheck.checked,
      participant_id: mineCheck.checked ? "" : participantSel.value,
      emotion: emotionSel.value,
      include_withdrawn: includeWithdrawnCheck.checked,
      from_ts: bounds.from_ts,
      to_ts: bounds.to_ts,
      limit: PAGE_SIZE,
      offset,
    });
    if (reqVer !== version || !dialog.open) return;
    populateParticipants(res.participants);
    totalCount = res.total;
    hasMore = res.has_more;
    items = append ? [...items, ...res.items] : res.items;
    more.disabled = false;
    renderList();
  } catch {
    if (reqVer !== version) return;
    more.disabled = false;
    count.textContent = "履歴を取得できませんでした。閉じて開き直してください。";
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

async function exportCurrentThreadHtml() {
  if (!stage || !dialog.open) return;
  const t = stage;
  const reqVer = ++exportVersion;
  save.disabled = true;
  const prevCountText = count.textContent;
  count.textContent = "HTML 保存用に全件を取得中…";
  const all: Post[] = [];
  let after = 0;
  let revision: number | undefined;
  let end = 0;
  try {
    do {
      const page = await call<Thread>("read_thread", {
        ...scope(session, t.thread_id),
        after_res_no: after,
      });
      if (reqVer !== exportVersion) return;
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
    download(t, all);
    count.textContent = prevCountText;
  } catch {
    if (reqVer === exportVersion) {
      count.textContent = "保存中に履歴が更新されたか取得に失敗しました。再度お試しください。";
    }
  } finally {
    if (reqVer === exportVersion) syncScopeUi();
  }
}

export function invalidate() {
  version++;
  exportVersion++;
  needsRefresh = true;
  items = [];
  totalCount = 0;
  hasMore = false;
  rows.replaceChildren();
  more.hidden = true;
  closeRetractPanel();
}

export function clear() {
  dialog.close();
  invalidate();
  stage = undefined;
  query.value = "";
}

export function onVenueChange(venueSeq: number) {
  if (lastVenueSeq !== undefined && venueSeq <= lastVenueSeq) return;
  lastVenueSeq = venueSeq;
  if (!dialog.open || searchScope !== "all") return;
  // Immediately clear displayed text & cancel any in-flight export/search so withdrawn text cannot linger.
  exportVersion++;
  items = [];
  rows.replaceChildren();
  void runSearch(false);
}

export function sync(
  next: Thread | undefined,
  auth: Session,
  refresh?: () => void,
  venueSeq?: number,
) {
  afterWithdrawal = refresh;
  const previous = stage;
  const prevSeq = lastVenueSeq;
  stage = next;
  session = auth;
  if (venueSeq !== undefined) lastVenueSeq = venueSeq;
  if (!dialog.open) return;
  if (searchScope === "thread" && (!next || previous?.thread_id !== next.thread_id)) {
    clear();
    return;
  }
  const stageRevisionChanged = previous?.history_revision !== next?.history_revision;
  const stagePostsChanged = previous?.latest_res_no !== next?.latest_res_no;
  const venueChanged = venueSeq !== undefined && prevSeq !== undefined && venueSeq !== prevSeq;
  if (stageRevisionChanged) {
    exportVersion++;
  }
  if (needsRefresh || stageRevisionChanged || stagePostsChanged || (searchScope === "all" && venueChanged)) {
    needsRefresh = false;
    // Reload from page 1 so withdrawn text is immediately removed and page boundaries stay consistent.
    items = [];
    rows.replaceChildren();
    void runSearch(false);
  }
}

export function openHistory(opts?: {
  scope?: SearchScope;
  onSelectThread?: (threadId: string) => void;
}) {
  if (!session) return;
  if (opts?.onSelectThread) onSelectThread = opts.onSelectThread;
  searchScope = opts?.scope ?? (stage ? "thread" : "all");
  if (searchScope === "thread" && !stage) searchScope = "all";
  query.value = "";
  mineCheck.checked = false;
  participantSel.value = "";
  emotionSel.value = "";
  includeWithdrawnCheck.checked = true;
  applyDatePreset("all");
  closeRetractPanel();
  syncScopeUi();
  if (!dialog.open) dialog.showModal();
  void runSearch(false);
}

document.getElementById("showHistory")?.addEventListener("click", () => openHistory());
scopeThreadBtn.onclick = () => {
  if (!stage || searchScope === "thread") return;
  searchScope = "thread";
  participantSel.value = "";
  void runSearch(false);
};
scopeAllBtn.onclick = () => {
  if (searchScope === "all") return;
  searchScope = "all";
  participantSel.value = "";
  void runSearch(false);
};
query.oninput = () => {
  // Invalidate any in-flight response immediately on keystroke before debouncing the next request.
  version++;
  if (debounceTimer !== null) window.clearTimeout(debounceTimer);
  debounceTimer = window.setTimeout(() => {
    debounceTimer = null;
    void runSearch(false);
  }, 180);
};
mineCheck.onchange = () => {
  syncScopeUi();
  void runSearch(false);
};
participantSel.onchange = () => void runSearch(false);
emotionSel.onchange = () => void runSearch(false);
includeWithdrawnCheck.onchange = () => void runSearch(false);
datePresets.addEventListener("click", (ev) => {
  const btn = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-preset]");
  if (!btn) return;
  applyDatePreset(btn.dataset.preset as DatePreset);
  void runSearch(false);
});
dateFromInput.onchange = () => {
  applyDatePreset("custom");
  void runSearch(false);
};
dateToInput.onchange = () => {
  applyDatePreset("custom");
  void runSearch(false);
};
more.onclick = () => void runSearch(true);
save.onclick = () => void exportCurrentThreadHtml();
retractReasonInput.oninput = () => {
  const len = Array.from(retractReasonInput.value.trim()).length;
  retractCount.textContent = `${len} / ${MAX_WITHDRAW_REASON_CHARS}`;
  if (len <= MAX_WITHDRAW_REASON_CHARS) {
    retractError.hidden = true;
    retractError.textContent = "";
  }
};
retractCancelBtn.onclick = () => closeRetractPanel();
retractExecuteBtn.onclick = async () => {
  const target = pendingRetract;
  if (!target) return;
  const reason = retractReasonInput.value.trim();
  if (Array.from(reason).length > MAX_WITHDRAW_REASON_CHARS) {
    retractError.textContent = `撤回理由は ${MAX_WITHDRAW_REASON_CHARS} 文字以内にしてください。`;
    retractError.hidden = false;
    return;
  }
  retractExecuteBtn.disabled = true;
  retractError.hidden = true;
  try {
    await call(target.isAdminDelete ? "delete_post" : "retract_post", {
      ...scope(session, target.item.thread_id),
      post_id: target.item.post_id,
      reason,
    });
    // Cancel any in-flight HTML export so pre-withdrawal text cannot be downloaded after retraction.
    exportVersion++;
    closeRetractPanel();
    afterWithdrawal?.();
    await runSearch(false);
  } catch {
    retractError.textContent = "操作できませんでした。履歴を開き直してください。";
    retractError.hidden = false;
    retractExecuteBtn.disabled = false;
  }
};
document.getElementById("hideHistory")!.onclick = () => dialog.close();
dialog.onclose = () => {
  if (debounceTimer !== null) {
    window.clearTimeout(debounceTimer);
    debounceTimer = null;
  }
  invalidate();
  query.value = "";
};
