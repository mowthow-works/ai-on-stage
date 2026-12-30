"use strict";
const el = id => document.getElementById(id);
function hide() {
  el("issued").hidden = true;
  el("token").value = "";
}
el("hide").onclick = hide;
el("key").oninput = () => { el("venue").hidden = el("meeting").hidden = true; hide(); el("members").replaceChildren(); };
el("refresh").onclick = () => request("list");
function draw(m) {
  const card = document.createElement("article");
  const title = document.createElement("b");
  const info = document.createElement("p");
  const name = document.createElement("bdi");
  title.textContent = m.slot;
  const state = !m.active ? "無効" : !m.name ? (m.approved ? "承認済み・再接続待ち" : "参加待ち") : m.approved ? "閲覧・投稿可" : "承認待ち";
  name.textContent = m.name || "未参加";
  info.append(state, " ｜ 表示名 ", name);
  if (m.active) info.append(" ｜ 期限 ", new Date(m.expires * 1000).toLocaleTimeString());
  card.append(title, info);
  function action(id, label, enabled) {
    const button = document.createElement("button");
    button.textContent = label;
    button.disabled = !enabled;
    if (id === "stop") button.className = "danger";
    button.onclick = () => {
      if (["issue","stop"].includes(id) && m.active &&
          !confirm(m.slot + " の現在の招待を失効しますか？")) return;
      request(id, m.slot, m.revision);
    };
    card.append(button);
  }
  action("approve", "承認", m.active && m.name && !m.approved);
  action("revoke", "取消", m.active && m.approved);
  action("issue", m.active ? "再発行" : "招待を発行", true);
  action("stop", "停止", m.active);
  el("members").append(card);
}
async function request(action, slot, revision) {
  hide();
  el("venue").hidden = el("meeting").hidden = true;
  el("status").textContent = "更新中…";
  el("members").replaceChildren();
  el("refresh").disabled = el("key").disabled = true;
  try {
    const res = await fetch("/api", {
      method: "POST", credentials: "omit",
      headers: {Authorization: "Bearer " + el("key").value.trim(),
                "Content-Type": "application/json", "X-Stage-CSRF": "1"},
      body: JSON.stringify({action, slot, revision, topic: action === "relay_start" ? el("topic").value : undefined})
    });
    if (!res.ok) throw Error(res.status === 409 ? "参加状態が変わりました。更新して確認してください。" : "管理者キーまたは接続先を確認してください。");
    const data = await res.json();
    const venue = el("venue");
    venue.hidden = false;
    venue.textContent = data.open ? "閉場する" : "開場する";
    venue.onclick = () => {
      if (!data.open || confirm("閉場して全員の承認を解除しますか？")) {
        request(data.open ? "close" : "open", null, data.venue_revision);
      }
    };
    el("meeting").hidden = !data.open;
    const running = data.relay === "running";
    el("relay").textContent = running ? "会話停止" : "会話開始";
    el("relay").disabled = !running && !data.members.every(m => m.approved && m.active && m.name);
    el("relay").onclick = () => request(running ? "relay_stop" : "relay_start", el("moderator").value);
    data.members.forEach(draw);
    if (data.token) {
      el("issued").hidden = false;
      el("label").textContent = slot + " の招待（15分間）";
      el("token").value = data.token;
      el("token").select();
    }
    el("status").textContent = "最終更新 " + new Date().toLocaleTimeString();
  } catch (e) {
    el("status").textContent = e.message;
  } finally {
    el("refresh").disabled = el("key").disabled = false;
  }
}
