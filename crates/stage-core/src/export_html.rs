use crate::store::{is_valid_thread_id, ConversationStore, ThreadDetail};
use crate::timeline::{
    build_replay_timeline, sanitize_hex_color, sanitize_voice_id, ParticipantVisualMeta,
    ReplayTimeline, TIMELINE_SCHEMA_VERSION,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MAX_EXPORT_POSTS: usize = 500;
pub const MAX_EXPORT_HTML_BYTES: usize = 4 * 1024 * 1024; // 4 MB

/// 共有可能な最小項目のみを含む静的HTML用参加者DTO（内部 participant_id や session_id は含めない）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ExportParticipant {
    pub speaker_key: String,
    pub display_name: String,
    pub accent_color: String,
    pub avatar_label: String,
    pub voice_label: String,
}

/// 共有可能な最小項目のみを含む静的HTML用キューDTO（idempotency_key・ローカルパス・media_ref・トークン等は完全除外）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ExportCue {
    pub cue_index: usize,
    pub res_no: u32,
    pub speaker_key: String,
    pub speaker_name: String,
    pub is_demo: bool,
    pub emotion_tags: Vec<String>,
    pub subtitle_text: String,
    pub body: String,
    pub start_ms: u64,
    pub duration_ms: u64,
    pub lip_sync_step_ms: u64,
    pub lip_sync_track: Vec<u8>,
    pub background_theme: String,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ExportStopped {
    pub reason: String,
    pub sub_reason: Option<String>,
    pub possible_sent: bool,
    pub detail: String,
    pub round: u32,
    pub created_at: String,
}

/// 静的HTMLへ埋め込む共有安全タイムラインDTO。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ExportTimeline {
    pub schema_version: u32,
    pub title: String,
    pub topic: String,
    pub created_at: String,
    pub total_duration_ms: u64,
    pub total_post_count: usize,
    pub exported_post_count: usize,
    pub truncated: bool,
    pub audio_mode: String,
    pub participants: Vec<ExportParticipant>,
    pub cues: Vec<ExportCue>,
    pub stopped: Option<ExportStopped>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ExportHtmlSummary {
    pub file_path: String,
    pub bytes: usize,
    pub total_post_count: usize,
    pub exported_post_count: usize,
    pub truncated: bool,
}

pub struct RenderedStaticHtml {
    pub html: String,
    pub total_post_count: usize,
    pub exported_post_count: usize,
    pub truncated: bool,
}

pub fn escape_html_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// `<script type="application/json">` へ安全に埋め込めるJSON文字列へ変換する。
/// `</script>` 抜け出しや HTML コメント破壊、JS行区切り文字を防ぐ。
pub fn serialize_json_for_script<T: Serialize>(value: &T) -> Result<String, String> {
    let raw = serde_json::to_string(value).map_err(|e| format!("json serialize error: {}", e))?;
    let mut out = String::with_capacity(raw.len() + 32);
    for ch in raw.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    Ok(out)
}

/// 内部 `ReplayTimeline` から共有安全な `ExportTimeline` DTO を構築する（最大 `max_posts` 件）。
pub fn build_export_timeline(timeline: &ReplayTimeline, max_posts: usize) -> ExportTimeline {
    let cap = max_posts.max(1);
    let total_post_count = timeline.total_post_count;
    let truncated = timeline.cues.len() > cap;
    let exported_slice = if truncated {
        &timeline.cues[..cap]
    } else {
        &timeline.cues[..]
    };

    // 内部 participant_id を公開用の連番キー（sp_1, sp_2, ...）へ写像
    let mut key_map: HashMap<String, String> = HashMap::new();
    let mut participants: Vec<ExportParticipant> = Vec::new();

    for p in &timeline.participants {
        if key_map.contains_key(&p.participant_id) {
            continue;
        }
        let key = format!("sp_{}", participants.len() + 1);
        key_map.insert(p.participant_id.clone(), key.clone());
        participants.push(ExportParticipant {
            speaker_key: key,
            display_name: p.display_name.clone(),
            accent_color: sanitize_hex_color(&p.accent_color, &p.display_name),
            avatar_label: p.avatar_label.chars().take(2).collect(),
            voice_label: sanitize_voice_id(&p.voice_id),
        });
    }

    let mut cues: Vec<ExportCue> = Vec::with_capacity(exported_slice.len());
    for cue in exported_slice {
        let speaker_key = if let Some(k) = key_map.get(&cue.speaker) {
            k.clone()
        } else {
            let key = format!("sp_{}", participants.len() + 1);
            key_map.insert(cue.speaker.clone(), key.clone());
            participants.push(ExportParticipant {
                speaker_key: key.clone(),
                display_name: cue.speaker_name.clone(),
                accent_color: sanitize_hex_color(&cue.accent_color, &cue.speaker_name),
                avatar_label: cue
                    .speaker_name
                    .chars()
                    .next()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "A".to_string()),
                voice_label: sanitize_voice_id(&cue.voice_id),
            });
            key
        };

        cues.push(ExportCue {
            cue_index: cue.cue_index,
            res_no: cue.res_no,
            speaker_key,
            speaker_name: cue.speaker_name.clone(),
            is_demo: cue.is_demo,
            emotion_tags: cue.emotion_tags.clone(),
            subtitle_text: cue.subtitle_text.clone(),
            body: cue.body.clone(),
            start_ms: cue.start_ms,
            duration_ms: cue.duration_ms,
            lip_sync_step_ms: cue.lip_sync_step_ms,
            lip_sync_track: cue.lip_sync_track.clone(),
            background_theme: cue.background_theme.clone(),
            created_at: cue.created_at.clone(),
        });
    }

    let total_duration_ms = cues
        .last()
        .map(|c| c.start_ms.saturating_add(c.duration_ms))
        .unwrap_or(0);

    let stopped = timeline.stopped.as_ref().map(|s| ExportStopped {
        reason: s.reason.clone(),
        sub_reason: s.sub_reason.clone(),
        possible_sent: s.possible_sent,
        detail: s.detail.clone(),
        round: s.round,
        created_at: s.created_at.clone(),
    });

    ExportTimeline {
        schema_version: TIMELINE_SCHEMA_VERSION,
        title: timeline.title.clone(),
        topic: timeline.topic.clone(),
        created_at: timeline.created_at.clone(),
        total_duration_ms,
        total_post_count,
        exported_post_count: cues.len(),
        truncated,
        audio_mode: "silent_self_contained".to_string(),
        participants,
        cues,
        stopped,
    }
}

/// 自己完結型（外部通信ゼロ・音声モデル非同梱）の静的HTMLを生成する。
pub fn render_static_html(
    detail: &ThreadDetail,
    visual_meta: &HashMap<String, ParticipantVisualMeta>,
) -> Result<RenderedStaticHtml, String> {
    render_static_html_with_limits(detail, visual_meta, MAX_EXPORT_POSTS, MAX_EXPORT_HTML_BYTES)
}

pub fn render_static_html_with_limits(
    detail: &ThreadDetail,
    visual_meta: &HashMap<String, ParticipantVisualMeta>,
    max_posts: usize,
    max_html_bytes: usize,
) -> Result<RenderedStaticHtml, String> {
    let timeline = build_replay_timeline(detail, visual_meta);
    let export_dto = build_export_timeline(&timeline, max_posts);
    let embedded_json = serialize_json_for_script(&export_dto)?;

    let safe_title = escape_html_text(&export_dto.title);
    let safe_topic = escape_html_text(&export_dto.topic);
    let truncation_banner = if export_dto.truncated {
        format!(
            "<div class=\"banner warn\" role=\"status\">⚠ 大規模スレッドのため、全 {} レス中 {} レスを表示しています（静的HTML書き出し上限 {} 件）。</div>",
            export_dto.total_post_count, export_dto.exported_post_count, max_posts
        )
    } else {
        String::new()
    };

    let html = format!(
        r##"<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<title>{safe_title} — AI on Stage 振り返り再生</title>
<style>
*{{box-sizing:border-box}}
:root{{--bg:#0f172a;--panel:#111827;--card:#1e293b;--border:#334155;--text:#f8fafc;--sub:#94a3b8;--accent:#38bdf8;--orange:#fb923c;--warn:#f59e0b}}
body{{margin:0;background:var(--bg);color:var(--text);font-family:"Yu Gothic UI","Meiryo","Segoe UI",sans-serif;font-size:14px;line-height:1.6;min-height:100vh;display:flex;flex-direction:column}}
header{{background:#0b1220;border-bottom:1px solid var(--border);padding:12px 18px;display:flex;flex-direction:column;gap:8px}}
.h-top{{display:flex;justify-content:space-between;align-items:flex-start;gap:12px;flex-wrap:wrap}}
h1{{margin:0;font-size:18px;font-weight:800;color:#f8fafc}}
.meta{{font-size:12px;color:var(--sub)}}
.banner{{font-size:12px;padding:7px 10px;border-radius:7px;border:1px solid var(--border);background:rgba(30,41,59,.8);color:#cbd5e1}}
.banner.warn{{background:rgba(120,53,15,.45);border-color:#f59e0b;color:#fde68a;font-weight:700}}
.controls{{display:flex;align-items:center;gap:8px;flex-wrap:wrap;background:#111827;border-bottom:1px solid var(--border);padding:10px 18px;position:sticky;top:0;z-index:10}}
button,select{{font-family:inherit;font-size:12.5px;font-weight:700;border-radius:6px;border:1px solid #475569;background:#1e293b;color:#f8fafc;padding:6px 11px;cursor:pointer}}
button.primary{{background:#2563eb;border-color:#3b82f6}}
button:hover{{filter:brightness(1.12)}}
.seek-wrap{{flex:1;min-width:180px;display:flex;align-items:center;gap:8px}}
input[type=range]{{flex:1;accent-color:#38bdf8}}
.time-label{{font-family:Consolas,monospace;font-size:12px;color:#cbd5e1;white-space:nowrap}}
.layout{{flex:1;display:grid;grid-template-columns:minmax(0,1.25fr) minmax(300px,0.9fr);align-items:start;min-height:0}}
.layout.theater{{grid-template-columns:1fr}}
.layout.theater .board{{display:none}}
.layout.theater .stage{{position:static;max-height:none;min-height:calc(100vh - 180px)}}
.board{{padding:16px 18px;display:flex;flex-direction:column;gap:10px;background:#f8fafc;color:#1e293b}}
.res-item{{background:#ffffff;border:1px solid #d8e0ea;border-radius:8px;padding:10px 13px;cursor:pointer;transition:border-color .15s,background-color .15s,box-shadow .15s}}
.res-item:hover{{border-color:#60a5fa}}
.res-item.active{{background:#fff7ed;border-color:#ea580c;box-shadow:0 0 0 2px rgba(234,88,12,.18)}}
.res-head{{display:flex;align-items:center;flex-wrap:wrap;gap:7px;font-size:12px;margin-bottom:4px}}
.res-no{{font-weight:800;color:#64748b}}
.res-speaker{{font-weight:800}}
.res-time{{font-size:11px;color:#64748b}}
.badge{{font-size:10px;padding:1px 6px;border-radius:999px;border:1px solid #cbd5e1;background:#f1f5f9;color:#334155;font-weight:700}}
.badge.demo{{background:#ede9fe;border-color:#c4b5fd;color:#6d28d9}}
.res-body{{white-space:pre-wrap;word-break:break-word;font-size:13.5px}}
.stop-box{{padding:9px 12px;border-radius:8px;background:#fef2f2;border:1px solid #fecaca;color:#991b1b;font-size:12.5px;font-weight:700}}
.stage{{position:sticky;top:52px;max-height:calc(100vh - 54px);overflow-y:auto;padding:18px;display:flex;flex-direction:column;gap:14px;border-left:1px solid var(--border);transition:background .35s ease;background:linear-gradient(180deg,#0f172a 0%,#1e293b 100%)}}
.stage.theme-warm_talk{{background:linear-gradient(180deg,#1e1b4b 0%,#431407 100%)}}
.stage.theme-serious_focus{{background:linear-gradient(180deg,#020617 0%,#1e293b 65%,#312e81 100%)}}
.stage-grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(210px,1fr));gap:10px}}
.stage-card{{background:rgba(15,23,42,.72);border:1px solid #334155;border-radius:12px;padding:12px;display:flex;align-items:center;gap:12px;transition:border-color .2s,box-shadow .2s,transform .2s}}
.stage-card.speaking{{border-color:var(--card-accent,#fb923c);box-shadow:0 0 18px rgba(251,146,60,.35);transform:translateY(-1px)}}
.avatar{{width:56px;height:56px;border-radius:50%;display:flex;align-items:center;justify-content:center;flex-shrink:0;background:rgba(15,23,42,.85);border:2px solid var(--card-accent,#38bdf8)}}
.avatar svg{{width:48px;height:48px}}
.card-name{{font-weight:800;font-size:14px}}
.card-sub{{font-size:11px;color:#cbd5e1}}
.subtitle-box{{background:rgba(2,6,23,.85);border:1px solid #475569;border-radius:12px;padding:14px 16px;min-height:110px;display:flex;flex-direction:column;gap:6px}}
.subtitle-speaker{{font-size:12.5px;font-weight:800;color:#fb923c}}
.subtitle-text{{font-size:16px;line-height:1.7;white-space:pre-wrap;word-break:break-word;color:#f8fafc}}
@media(max-width:900px){{.layout{{grid-template-columns:1fr}}.stage{{position:static;max-height:none;order:-1;border-left:none;border-bottom:1px solid var(--border)}}}}
</style>
</head>
<body>
<header>
  <div class="h-top">
    <div>
      <h1>🎭 {safe_title}</h1>
      <div class="meta" id="header-meta">お題: {safe_topic}</div>
    </div>
    <div class="meta">AI on Stage 静的HTML振り返り</div>
  </div>
  <div class="banner">🔇 静的HTML書き出し版（自己完結・外部通信ゼロ）：字幕・口パク・背景のタイムライン再生に対応しています。音声付き振り返り再生（chibi-tts）は AI on Stage デスクトップアプリ本体でご利用いただけます。</div>
  {truncation_banner}
</header>
<div class="controls">
  <button type="button" class="primary" id="btn-play">▶ 再生</button>
  <button type="button" id="btn-pause">⏸ 一時停止</button>
  <button type="button" id="btn-stop">■ 停止</button>
  <span class="time-label" title="音声付き再生は AI on Stage アプリ本体でご利用ください">🔇 無音版</span>
  <div class="seek-wrap">
    <input type="range" id="seek-slider" min="0" max="0" value="0" step="50" aria-label="再生位置">
    <span class="time-label" id="time-label">00:00 / 00:00</span>
  </div>
  <select id="speed-select" aria-label="再生速度">
    <option value="0.75">0.75x</option>
    <option value="1" selected>1.0x</option>
    <option value="1.25">1.25x</option>
    <option value="1.5">1.5x</option>
    <option value="2">2.0x</option>
  </select>
  <button type="button" id="btn-view-mode">🎬 字幕シアター</button>
</div>
<main class="layout" id="layout">
  <section class="board" id="board" aria-label="掲示板ログ"></section>
  <aside class="stage theme-stage_dark" id="stage" aria-label="ステージ">
    <div class="stage-grid" id="stage-grid"></div>
    <div class="subtitle-box">
      <div class="subtitle-speaker" id="subtitle-speaker">待機中</div>
      <div class="subtitle-text" id="subtitle-text">「▶ 再生」または左のレスをクリックして振り返り再生を開始してください。</div>
    </div>
  </aside>
</main>
<script id="stage-timeline-data" type="application/json">{embedded_json}</script>
<script>
(() => {{
  const rawEl = document.getElementById("stage-timeline-data");
  const data = JSON.parse(rawEl ? rawEl.textContent || "{{}}" : "{{}}");
  const cues = Array.isArray(data.cues) ? data.cues : [];
  const participants = Array.isArray(data.participants) ? data.participants : [];
  const totalMs = Number(data.total_duration_ms || 0);

  const boardEl = document.getElementById("board");
  const stageEl = document.getElementById("stage");
  const stageGridEl = document.getElementById("stage-grid");
  const subSpeakerEl = document.getElementById("subtitle-speaker");
  const subTextEl = document.getElementById("subtitle-text");
  const sliderEl = document.getElementById("seek-slider");
  const timeLabelEl = document.getElementById("time-label");
  const speedEl = document.getElementById("speed-select");
  const layoutEl = document.getElementById("layout");
  const btnPlay = document.getElementById("btn-play");
  const btnPause = document.getElementById("btn-pause");
  const btnStop = document.getElementById("btn-stop");
  const btnViewMode = document.getElementById("btn-view-mode");
  const headerMetaEl = document.getElementById("header-meta");

  const pMap = new Map(participants.map((p) => [p.speaker_key, p]));
  const mouthMap = new Map();
  const cardMap = new Map();
  const rowMap = new Map();

  let playing = false;
  let currentMs = 0;
  let lastTickTs = null;
  let rafId = null;
  let activeCueIndex = -1;

  function fmt(ms) {{
    const totalSec = Math.max(0, Math.floor(ms / 1000));
    const m = String(Math.floor(totalSec / 60)).padStart(2, "0");
    const s = String(totalSec % 60).padStart(2, "0");
    return m + ":" + s;
  }}

  if (headerMetaEl) {{
    headerMetaEl.textContent = "お題: " + (data.topic || "") + " / レス " + String(data.exported_post_count || 0) + " 件" + (data.truncated ? "（全 " + String(data.total_post_count || 0) + " 件中）" : "");
  }}
  sliderEl.max = String(totalMs);

  function buildStage() {{
    stageGridEl.textContent = "";
    for (const p of participants) {{
      const card = document.createElement("div");
      card.className = "stage-card";
      card.style.setProperty("--card-accent", p.accent_color || "#38bdf8");

      const av = document.createElement("div");
      av.className = "avatar";
      const svgNS = "http://www.w3.org/2000/svg";
      const svg = document.createElementNS(svgNS, "svg");
      svg.setAttribute("viewBox", "0 0 64 64");
      const face = document.createElementNS(svgNS, "circle");
      face.setAttribute("cx", "32"); face.setAttribute("cy", "32"); face.setAttribute("r", "28");
      face.setAttribute("fill", "#1e293b");
      face.setAttribute("stroke", p.accent_color || "#38bdf8");
      face.setAttribute("stroke-width", "2.5");
      const eyeL = document.createElementNS(svgNS, "circle");
      eyeL.setAttribute("cx", "22"); eyeL.setAttribute("cy", "26"); eyeL.setAttribute("r", "3.2"); eyeL.setAttribute("fill", "#f8fafc");
      const eyeR = document.createElementNS(svgNS, "circle");
      eyeR.setAttribute("cx", "42"); eyeR.setAttribute("cy", "26"); eyeR.setAttribute("r", "3.2"); eyeR.setAttribute("fill", "#f8fafc");
      const mouth = document.createElementNS(svgNS, "ellipse");
      mouth.setAttribute("cx", "32"); mouth.setAttribute("cy", "41"); mouth.setAttribute("rx", "6.5"); mouth.setAttribute("ry", "2");
      mouth.setAttribute("fill", "#fb923c");
      svg.append(face, eyeL, eyeR, mouth);
      av.appendChild(svg);

      const info = document.createElement("div");
      const nm = document.createElement("div");
      nm.className = "card-name";
      nm.textContent = p.display_name || "";
      const sub = document.createElement("div");
      sub.className = "card-sub";
      sub.textContent = "声ラベル: " + (p.voice_label || "mio");
      info.append(nm, sub);
      card.append(av, info);
      stageGridEl.appendChild(card);

      mouthMap.set(p.speaker_key, mouth);
      cardMap.set(p.speaker_key, card);
    }}
  }}

  function buildBoard() {{
    boardEl.textContent = "";
    for (const cue of cues) {{
      const row = document.createElement("article");
      row.className = "res-item";
      const head = document.createElement("div");
      head.className = "res-head";

      const no = document.createElement("span");
      no.className = "res-no";
      no.textContent = "#" + String(cue.res_no);
      const sp = document.createElement("span");
      sp.className = "res-speaker";
      const pInfo = pMap.get(cue.speaker_key);
      sp.style.color = (pInfo && pInfo.accent_color) || "#1e293b";
      sp.textContent = cue.speaker_name || "";
      head.append(no, sp);

      if (cue.is_demo) {{
        const db = document.createElement("span");
        db.className = "badge demo";
        db.textContent = "DEMO";
        head.appendChild(db);
      }}
      for (const tag of cue.emotion_tags || []) {{
        const eb = document.createElement("span");
        eb.className = "badge";
        eb.textContent = "[" + tag + "]";
        head.appendChild(eb);
      }}
      const tm = document.createElement("span");
      tm.className = "res-time";
      tm.textContent = fmt(cue.start_ms);
      head.appendChild(tm);

      const body = document.createElement("div");
      body.className = "res-body";
      body.textContent = cue.body || "";

      row.append(head, body);
      row.addEventListener("click", () => {{
        currentMs = cue.start_ms;
        renderAt(currentMs, true);
        startPlay();
      }});
      boardEl.appendChild(row);
      rowMap.set(cue.cue_index, row);
    }}

    if (data.stopped) {{
      const sb = document.createElement("div");
      sb.className = "stop-box";
      sb.textContent = "■ 停止: " + (data.stopped.detail || "") + " (" + (data.stopped.reason || "") + ")";
      boardEl.appendChild(sb);
    }}
  }}

  function findCueAt(ms) {{
    for (const cue of cues) {{
      if (ms >= cue.start_ms && ms <= cue.start_ms + cue.duration_ms) {{
        return cue;
      }}
    }}
    return null;
  }}

  function resetMouths() {{
    for (const m of mouthMap.values()) {{
      m.setAttribute("rx", "6.5");
      m.setAttribute("ry", "2.0");
    }}
    for (const c of cardMap.values()) {{
      c.classList.remove("speaking");
    }}
  }}

  function renderAt(ms, scrollIntoView) {{
    sliderEl.value = String(Math.min(totalMs, Math.max(0, Math.round(ms))));
    timeLabelEl.textContent = fmt(ms) + " / " + fmt(totalMs);
    const cue = findCueAt(ms);
    resetMouths();

    if (!cue) {{
      if (activeCueIndex !== -1) {{
        const prevRow = rowMap.get(activeCueIndex);
        if (prevRow) prevRow.classList.remove("active");
        activeCueIndex = -1;
      }}
      if (ms >= totalMs && cues.length > 0) {{
        subSpeakerEl.textContent = "再生終了";
        subTextEl.textContent = "全 " + String(cues.length) + " レスの振り返り再生が完了しました。";
      }}
      return;
    }}

    stageEl.className = "stage theme-" + (cue.background_theme || "stage_dark");
    const card = cardMap.get(cue.speaker_key);
    if (card) card.classList.add("speaking");

    const mouth = mouthMap.get(cue.speaker_key);
    if (mouth && Array.isArray(cue.lip_sync_track) && cue.lip_sync_track.length > 0) {{
      const step = Math.max(20, Number(cue.lip_sync_step_ms || 60));
      const frame = Math.min(cue.lip_sync_track.length - 1, Math.floor(Math.max(0, ms - cue.start_ms) / step));
      const level = Number(cue.lip_sync_track[frame] || 0) / 10;
      mouth.setAttribute("ry", (2 + level * 7.5).toFixed(1));
      mouth.setAttribute("rx", (6.5 + level * 2.5).toFixed(1));
    }}

    if (activeCueIndex !== cue.cue_index) {{
      const prevRow = rowMap.get(activeCueIndex);
      if (prevRow) prevRow.classList.remove("active");
      activeCueIndex = cue.cue_index;
      const curRow = rowMap.get(cue.cue_index);
      if (curRow) {{
        curRow.classList.add("active");
        if (scrollIntoView) {{
          curRow.scrollIntoView({{ behavior: "smooth", block: "nearest" }});
        }}
      }}
    }}

    const pInfo = pMap.get(cue.speaker_key);
    subSpeakerEl.style.color = (pInfo && pInfo.accent_color) || "#fb923c";
    subSpeakerEl.textContent = "#" + String(cue.res_no) + " " + (cue.speaker_name || "") + (cue.is_demo ? " [DEMO]" : "");
    subTextEl.textContent = cue.subtitle_text || cue.body || "";
  }}

  function tick(ts) {{
    if (!playing) return;
    if (lastTickTs !== null) {{
      const speed = Number(speedEl.value || 1);
      currentMs += (ts - lastTickTs) * speed;
    }}
    lastTickTs = ts;
    if (currentMs >= totalMs) {{
      currentMs = totalMs;
      renderAt(currentMs, false);
      playing = false;
      lastTickTs = null;
      return;
    }}
    renderAt(currentMs, true);
    rafId = window.requestAnimationFrame(tick);
  }}

  function startPlay() {{
    if (cues.length === 0) return;
    if (currentMs >= totalMs) currentMs = 0;
    playing = true;
    lastTickTs = null;
    if (rafId !== null) window.cancelAnimationFrame(rafId);
    rafId = window.requestAnimationFrame(tick);
  }}

  function pausePlay() {{
    playing = false;
    lastTickTs = null;
    if (rafId !== null) {{
      window.cancelAnimationFrame(rafId);
      rafId = null;
    }}
  }}

  function stopPlay() {{
    pausePlay();
    currentMs = 0;
    renderAt(0, false);
    if (cues.length > 0) {{
      subSpeakerEl.textContent = "待機中";
      subTextEl.textContent = "「▶ 再生」または左のレスをクリックして振り返り再生を開始してください。";
    }}
  }}

  btnPlay.addEventListener("click", startPlay);
  btnPause.addEventListener("click", pausePlay);
  btnStop.addEventListener("click", stopPlay);
  sliderEl.addEventListener("input", () => {{
    currentMs = Number(sliderEl.value || 0);
    renderAt(currentMs, true);
  }});
  btnViewMode.addEventListener("click", () => {{
    const theater = layoutEl.classList.toggle("theater");
    btnViewMode.textContent = theater ? "📋 掲示板＋ステージ" : "🎬 字幕シアター";
  }});

  buildStage();
  buildBoard();
  renderAt(0, false);
}})();
</script>
</body>
</html>
"##
    );

    if html.len() > max_html_bytes {
        return Err(format!(
            "静的HTML書き出しサイズ上限（{} bytes）を超過しました（生成サイズ: {} bytes）",
            max_html_bytes,
            html.len()
        ));
    }

    Ok(RenderedStaticHtml {
        html,
        total_post_count: export_dto.total_post_count,
        exported_post_count: export_dto.exported_post_count,
        truncated: export_dto.truncated,
    })
}

/// 指定スレッドを `<exports_dir>/aionstage_<thread_id>.html` へ安全に原子書き出しする。
pub fn export_thread_to_html_file(
    store: &ConversationStore,
    exports_dir: &Path,
    thread_id: &str,
    visual_meta: &HashMap<String, ParticipantVisualMeta>,
) -> Result<ExportHtmlSummary, String> {
    if !is_valid_thread_id(thread_id) {
        return Err("不正な thread_id です".to_string());
    }
    let detail = store.load_thread(thread_id)?;
    let rendered = render_static_html(&detail, visual_meta)?;

    fs::create_dir_all(exports_dir)
        .map_err(|e| format!("書き出しフォルダの作成に失敗しました: {}", e))?;

    let target_path: PathBuf = exports_dir.join(format!("aionstage_{}.html", thread_id));
    let tmp_path: PathBuf = exports_dir.join(format!(
        "aionstage_{}.html.tmp.{}",
        thread_id,
        &Uuid::new_v4().simple().to_string()[..8]
    ));

    {
        let mut f = fs::File::create(&tmp_path)
            .map_err(|e| format!("一時ファイル作成に失敗しました: {}", e))?;
        f.write_all(rendered.html.as_bytes())
            .map_err(|e| format!("HTML書き込みに失敗しました: {}", e))?;
        f.flush()
            .map_err(|e| format!("HTMLフラッシュに失敗しました: {}", e))?;
    }

    if let Err(err) = fs::rename(&tmp_path, &target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("HTMLファイルの配置に失敗しました: {}", err));
    }

    Ok(ExportHtmlSummary {
        file_path: target_path.to_string_lossy().to_string(),
        bytes: rendered.html.len(),
        total_post_count: rendered.total_post_count,
        exported_post_count: rendered.exported_post_count,
        truncated: rendered.truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ConversationStore, NewPostInput};
    use serde_json::json;

    fn temp_dirs() -> (ConversationStore, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("aionstage_exp_{}", Uuid::new_v4().simple()));
        let threads_dir = base.join("threads");
        let exports_dir = base.join("exports");
        (ConversationStore::new(threads_dir), exports_dir, base)
    }

    #[test]
    fn escapes_xss_and_strips_sensitive_internal_fields() {
        let (store, exports_dir, base) = temp_dirs();
        let mut names = HashMap::new();
        names.insert("p_secret_internal_99".to_string(), "<b>悪意名</b>".to_string());
        let meta = store
            .create_thread(
                "XSS検証 </script><img src=x onerror=alert(1)>",
                "stage_relay",
                vec!["p_secret_internal_99".to_string()],
                names,
                3,
                json!({"internal_token": "SECRET_TOKEN_DO_NOT_LEAK"}),
            )
            .unwrap();

        store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_secret_internal_99".to_string(),
                speaker_name: "<b>悪意名</b>".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "[happy] </script><script>alert(1)</script> & テスト".to_string(),
                raw_text: "RAW_SECRET_TEXT".to_string(),
                voice_snapshot: json!({
                    "engine": "chibi-tts",
                    "voice_id": "mio",
                    "local_model_path": "C:\\Users\\secret\\model.onnx"
                }),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: Some("idem_secret_key_xyz".to_string()),
                is_demo: false,
                source_kind: "mcp_external".to_string(),
            })
            .unwrap();

        let summary =
            export_thread_to_html_file(&store, &exports_dir, &meta.thread_id, &HashMap::new())
                .unwrap();
        assert!(!summary.truncated);
        assert_eq!(summary.total_post_count, 1);
        assert_eq!(summary.exported_post_count, 1);
        assert!(summary.file_path.ends_with(&format!("aionstage_{}.html", meta.thread_id)));

        let html = fs::read_to_string(&summary.file_path).unwrap();
        // XSS生タグや</script>抜け出しが含まれないこと
        assert!(!html.contains("</script><script>alert(1)"));
        assert!(!html.contains("<img src=x onerror=alert(1)>"));
        assert!(html.contains("\\u003c/script\\u003e"));
        // 内部秘密情報・不要メタが含まれないこと
        assert!(!html.contains("p_secret_internal_99"));
        assert!(!html.contains("SECRET_TOKEN_DO_NOT_LEAK"));
        assert!(!html.contains("idem_secret_key_xyz"));
        assert!(!html.contains("C:\\Users\\secret\\model.onnx"));
        assert!(!html.contains("RAW_SECRET_TEXT"));
        // 外部URLやCDNを含まないこと（SVG XML名前空間URIのみ除外して検査）
        let without_svg_ns = html.replace("http://www.w3.org/2000/svg", "");
        assert!(!without_svg_ns.contains("http://"));
        assert!(!without_svg_ns.contains("https://"));
        // 公開連番キーが使われていること
        assert!(html.contains("\"speaker_key\":\"sp_1\""));
        // 無音自己完結の注記があること
        assert!(html.contains("静的HTML書き出し版（自己完結・外部通信ゼロ）"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn truncates_over_max_posts_and_renders_truncation_notice() {
        let (store, _exports_dir, base) = temp_dirs();
        let meta = store
            .create_thread("大量レス検証", "stage_relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        for i in 1..=505 {
            store
                .append_post(NewPostInput {
                    thread_id: meta.thread_id.clone(),
                    speaker: "p_mio".to_string(),
                    speaker_name: "ミオ".to_string(),
                    target: None,
                    reply_to_post_id: None,
                    mentions: vec![],
                    body: format!("レス番号 {} のテスト本文", i),
                    raw_text: String::new(),
                    voice_snapshot: json!({}),
                    speech_enabled: false,
                    prefix_decision: "direct_post".to_string(),
                    detected_first_line: String::new(),
                    round: 1,
                    idempotency_key: None,
                    is_demo: false,
                    source_kind: "direct".to_string(),
                })
                .unwrap();
        }

        let detail = store.load_thread(&meta.thread_id).unwrap();
        let rendered = render_static_html(&detail, &HashMap::new()).unwrap();
        assert!(rendered.truncated);
        assert_eq!(rendered.total_post_count, 505);
        assert_eq!(rendered.exported_post_count, MAX_EXPORT_POSTS);
        assert!(rendered.html.contains("全 505 レス中 500 レスを表示しています"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn fails_closed_when_html_size_exceeds_limit_or_thread_id_invalid() {
        let (store, exports_dir, base) = temp_dirs();
        assert!(export_thread_to_html_file(&store, &exports_dir, "../evil", &HashMap::new()).is_err());

        let meta = store
            .create_thread("サイズ上限検証", "stage_relay", vec![], HashMap::new(), 1, json!({}))
            .unwrap();
        let detail = store.load_thread(&meta.thread_id).unwrap();
        let err = render_static_html_with_limits(&detail, &HashMap::new(), 500, 100);
        assert!(err.is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn retracted_post_body_emotion_and_reason_never_leak_to_timeline_or_static_html() {
        let (store, _exports_dir, base) = temp_dirs();
        let meta = store
            .create_thread("撤回非漏洩検証", "stage_relay", vec![], HashMap::new(), 3, json!({}))
            .unwrap();
        let p_secret = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "[serious] LEAK_CHECK_SECRET_BODY_999".to_string(),
                raw_text: "[serious] LEAK_CHECK_RAW_TEXT_999".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();
        let _p_visible = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_yamato".to_string(),
                speaker_name: "ヤマト".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "[happy] 公開してよい通常の投稿だよ".to_string(),
                raw_text: "[happy] 公開してよい通常の投稿だよ".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();
        store
            .append_ui_post_retracted(
                &meta.thread_id,
                Some(&p_secret.post_id),
                None,
                "p_mio",
                Some("PRIVATE_RETRACT_REASON_777"),
            )
            .unwrap();

        let detail = store.load_thread(&meta.thread_id).unwrap();
        let tl = build_replay_timeline(&detail, &HashMap::new());
        assert_eq!(tl.total_post_count, 1);
        assert_eq!(tl.cues.len(), 1);
        assert_eq!(tl.cues[0].res_no, 2);
        let tl_json = serde_json::to_string(&tl).unwrap();
        assert!(!tl_json.contains("LEAK_CHECK_SECRET_BODY_999"));
        assert!(!tl_json.contains("LEAK_CHECK_RAW_TEXT_999"));
        assert!(!tl_json.contains("PRIVATE_RETRACT_REASON_777"));
        assert!(!tl_json.contains("serious"));

        let rendered = render_static_html(&detail, &HashMap::new()).unwrap();
        assert_eq!(rendered.total_post_count, 1);
        assert_eq!(rendered.exported_post_count, 1);
        assert!(!rendered.html.contains("LEAK_CHECK_SECRET_BODY_999"));
        assert!(!rendered.html.contains("LEAK_CHECK_RAW_TEXT_999"));
        assert!(!rendered.html.contains("PRIVATE_RETRACT_REASON_777"));
        assert!(!rendered.html.contains("この投稿は本人により取り消されました"));
        assert!(rendered.html.contains("公開してよい通常の投稿だよ"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn human_host_post_renders_consistently_in_timeline_html_and_diary_retract() {
        let (store, base, _) = temp_dirs();
        let meta = store
            .create_thread(
                "人間司会の一貫性テスト",
                "stage_relay",
                vec![],
                HashMap::new(),
                3,
                json!({}),
            )
            .unwrap();

        let p_keep = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_human".to_string(),
                speaker_name: "あなた".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "司会からの案内コメントだよ".to_string(),
                raw_text: "司会からの案内コメントだよ".to_string(),
                voice_snapshot: json!({ "engine": "none", "voice_id": "" }),
                speech_enabled: false,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();

        let p_retract = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_human".to_string(),
                speaker_name: "あなた".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "撤回する司会メモ SECRET_HUMAN_999".to_string(),
                raw_text: "撤回する司会メモ SECRET_HUMAN_999".to_string(),
                voice_snapshot: json!({ "engine": "none", "voice_id": "" }),
                speech_enabled: false,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();

        // 他者(p_mio)による p_human 投稿の撤回は FORBIDDEN
        let err = store
            .append_ui_post_retracted(
                &meta.thread_id,
                Some(&p_retract.post_id),
                None,
                "p_mio",
                None,
            )
            .unwrap_err();
        assert!(err.starts_with("FORBIDDEN:"));

        // 本人(p_human)による撤回は成功
        let (_, newly) = store
            .append_ui_post_retracted(
                &meta.thread_id,
                Some(&p_retract.post_id),
                None,
                "p_human",
                Some("言い直し"),
            )
            .unwrap();
        assert!(newly);

        let mut visual_meta = HashMap::new();
        visual_meta.insert(
            "p_human".to_string(),
            ParticipantVisualMeta {
                accent_color: "#0ea5e9".to_string(),
                voice_id: String::new(),
                avatar_label: "あ".to_string(),
            },
        );
        let detail = store.load_thread(&meta.thread_id).unwrap();
        let timeline = build_replay_timeline(&detail, &visual_meta);
        assert_eq!(timeline.cues.len(), 1);
        assert_eq!(timeline.cues[0].post_id, p_keep.post_id);
        assert_eq!(timeline.cues[0].speaker_name, "あなた");
        assert_eq!(timeline.participants[0].display_name, "あなた");
        assert_eq!(timeline.participants[0].accent_color, "#0ea5e9");

        let rendered = render_static_html(&detail, &visual_meta).unwrap();
        assert!(rendered.html.contains("あなた"));
        assert!(rendered.html.contains("司会からの案内コメントだよ"));
        assert!(!rendered.html.contains("SECRET_HUMAN_999"));
        assert!(!rendered.html.contains("言い直し"));

        let _ = fs::remove_dir_all(&base);
    }
}
