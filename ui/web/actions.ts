import { call, scope, RequestError, type MyTurn, type Session, type Snapshot, type Thread } from "./transport";
import * as history from "./history";
import * as media from "./media";
import {
  CHIBI_VOICE_OPTIONS,
  clearAllParticipantPrefsForScope,
  clearCustomAvatar,
  getParticipantAudioPref,
  hasCustomAvatar,
  saveCustomAvatar,
  saveParticipantAudioPref,
  type ChibiVoiceId,
  type ParticipantPrefScope,
} from "./participantPrefs";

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

  let prevThreadIdForJoin: string | undefined;
  let prevJoined = false;
  let selfLeavingThreadId: string | undefined;

  // Hidden file picker shared for per-participant local custom avatars (never uploaded to server).
  const avatarFileInput = document.createElement("input");
  avatarFileInput.type = "file";
  avatarFileInput.accept = "image/png,image/jpeg,image/webp";
  avatarFileInput.hidden = true;
  document.body.appendChild(avatarFileInput);
  let pendingAvatarTarget: { scope: ParticipantPrefScope; targetId: string; displayName: string } | null = null;
  avatarFileInput.onchange = () => {
    const file = avatarFileInput.files?.[0];
    avatarFileInput.value = "";
    const req = pendingAvatarTarget;
    pendingAvatarTarget = null;
    if (!file || !req) return;
    void saveCustomAvatar(req.scope, req.targetId, file).then((res) => {
      if (!res.ok) {
        notice.textContent = res.error;
        return;
      }
      notice.textContent = `${req.displayName} の表示画像をこの端末専用で差し替えました。`;
      media.repaint();
      if (current) renderParticipantControls(current.auth, current.data);
    });
  };

  function clear() {
    current = undefined;
    turn = draftKey = lastRunningThreadId = undefined;
    prevThreadIdForJoin = undefined;
    prevJoined = false;
    selfLeavingThreadId = undefined;
    pendingAvatarTarget = null;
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
    targetOverride?: { auth: Session; threadId: string },
  ) {
    const view = current;
    if (!view || busy) return;
    const auth = targetOverride?.auth ?? view.auth;
    const id = targetOverride?.threadId ?? view.data.stage?.thread_id ?? "";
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
            : action === "clear_thread_cast" && e.status === 409
              ? "会話進行中・閉会済み・アーカイブ済みのスレッドでは全員降壇できません。"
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
    if (active && next.value === "__unselected__") {
      notice.textContent = "次の指名先を選択してください（閉会する場合は「閉会する」または「会話を締める」を選択してください）。";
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
    // Never pass "close" / "__unselected__" sentinel as a participant ID; preserve composer draft untouched.
    const chosen =
      next.value && next.value !== "close" && next.value !== "__unselected__" ? next.value : "";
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

  function renderParticipantControls(auth: Session, data: Snapshot) {
    const list = document.getElementById("participant-list");
    if (!list) return;
    const visibleMembers = data.members.filter(m => !m.exited);
    const rows = list.querySelectorAll<HTMLElement>(".participant-row");
    const prefScope: ParticipantPrefScope = {
      venueId: data.venue_id ?? "",
      eventId: auth.event_id,
      viewerId: auth.participant_id,
    };
    const { control, open } = permissions(auth, data);
    const stage = data.stage;
    const onStageIds = new Set(stage?.participants.map(p => p.participant_id) ?? []);

    visibleMembers.forEach((m, index) => {
      const row = rows[index];
      if (!row) return;
      row.dataset.webParticipantId = m.participant_id;

      // Inject factual kind / server-verified manager badges without relying on display_name.
      const mainRow = row.querySelector<HTMLElement>(".participant-row-main");
      if (mainRow) {
        mainRow.querySelectorAll(".web-member-badge").forEach(el => el.remove());
        const kindBadge = document.createElement("span");
        kindBadge.className = "perm-badge web-member-badge " + (m.kind === "ai" ? "approved" : "observer");
        kindBadge.textContent = m.kind === "ai" ? "🤖 AI" : "👤 人間";
        mainRow.append(kindBadge);
        if (m.delegated) {
          const mgrBadge = document.createElement("span");
          mgrBadge.className = "perm-badge web-member-badge web-manager-badge";
          mgrBadge.textContent = "👑 管理";
          mgrBadge.title = "サーバーにより管理権限が委譲されている参加者です";
          mainRow.append(mgrBadge);
        }
      }

      row.querySelector(".web-participant-controls")?.remove();
      const wrap = document.createElement("div");
      wrap.className = "web-participant-controls";

      // 1) Personal mute toggle (localStorage, viewer-only).
      const pref = getParticipantAudioPref(prefScope, m.participant_id);
      const muteBtn = button(pref.muted ? "🔇 ミュート中" : "🔊 音声ON", () => {
        const nextMuted = !getParticipantAudioPref(prefScope, m.participant_id).muted;
        const savedRes = saveParticipantAudioPref(prefScope, m.participant_id, { muted: nextMuted });
        if (!savedRes.ok && savedRes.error) {
          notice.textContent = savedRes.error;
          return;
        }
        if (nextMuted) media.onParticipantMuted(m.participant_id);
        window.dispatchEvent(new CustomEvent("web:participant-prefs-changed"));
        renderParticipantControls(auth, data);
      });
      muteBtn.dataset.webMute = m.participant_id;
      muteBtn.classList.toggle("active", pref.muted);
      muteBtn.setAttribute("aria-pressed", String(pref.muted));
      muteBtn.title = "この参加者の音声をこの端末のみミュート切替します（録画音声にも反映）";
      wrap.append(muteBtn);

      // 2) Personal chibi-tts fallback voice selector (localStorage, viewer-only).
      const voiceSel = document.createElement("select");
      voiceSel.className = "web-voice-select";
      voiceSel.dataset.webVoice = m.participant_id;
      voiceSel.setAttribute("aria-label", `${m.display_name}の代替音声`);
      voiceSel.title = "chibi-tts 代替音声の話者（この端末のみ保存・次の読み上げから反映）";
      for (const opt of CHIBI_VOICE_OPTIONS) {
        voiceSel.add(new Option(opt.label, opt.id, false, opt.id === pref.chibiVoiceId));
      }
      voiceSel.onchange = () => {
        const savedRes = saveParticipantAudioPref(prefScope, m.participant_id, {
          chibiVoiceId: voiceSel.value as ChibiVoiceId,
        });
        if (!savedRes.ok && savedRes.error) {
          notice.textContent = savedRes.error;
          voiceSel.value = savedRes.pref.chibiVoiceId;
        }
      };
      wrap.append(voiceSel);

      // 3) Personal custom avatar replace / reset (IndexedDB, never uploaded to server).
      const imgBtn = button("🖼 画像", () => {
        pendingAvatarTarget = {
          scope: prefScope,
          targetId: m.participant_id,
          displayName: m.display_name,
        };
        avatarFileInput.click();
      });
      imgBtn.dataset.webCustomAvatar = m.participant_id;
      imgBtn.title = "この参加者の立ち絵をこの端末のみ差し替えます（PNG/WebP/JPG・最大4MB・サーバー未送信）";
      wrap.append(imgBtn);

      if (hasCustomAvatar(m.participant_id)) {
        const resetImgBtn = button("↺ 既定", () => {
          void clearCustomAvatar(prefScope, m.participant_id).then((res) => {
            if (!res.ok) {
              notice.textContent = res.error;
              return;
            }
            notice.textContent = `${m.display_name} の表示画像を既定へ戻しました。`;
            media.repaint();
            if (current) renderParticipantControls(current.auth, current.data);
          });
        });
        resetImgBtn.dataset.webResetAvatar = m.participant_id;
        resetImgBtn.title = "個人用カスタム画像を解除して元のアバターへ戻します";
        wrap.append(resetImgBtn);
      }

      // 4) Control-only cast management (other participants): stage if can_stage, unstage if currently on_stage.
      if (control && open && stage) {
        const isOnStage = onStageIds.has(m.participant_id);
        const isSelf = m.participant_id === auth.participant_id;
        if (!isSelf && isOnStage) {
          const leaveOtherBtn = button("客席へ戻る", () => {
            void send("leave_thread", { participant_id: m.participant_id });
          });
          leaveOtherBtn.dataset.webLeaveOther = m.participant_id;
          leaveOtherBtn.title = "会場参加を維持したまま、このスレッドから降壇させます";
          wrap.append(leaveOtherBtn);
        } else if (!isSelf && !isOnStage && m.can_stage) {
          const joinOtherBtn = button("＋ 登壇", () => {
            void send("join_thread", { participant_id: m.participant_id });
          });
          joinOtherBtn.dataset.webJoinOther = m.participant_id;
          joinOtherBtn.title = "この参加者を現在のスレッドへ登壇させます";
          wrap.append(joinOtherBtn);
        }
      }

      row.append(wrap);
    });

    // Render control-only unstage rows for exited/revoked members still occupying on_stage slots.
    list.querySelectorAll(".web-orphan-cast-row, .web-local-prefs-foot").forEach(el => el.remove());
    if (control && open && stage) {
      const visibleIds = new Set(visibleMembers.map(m => m.participant_id));
      for (const sp of stage.participants) {
        if (visibleIds.has(sp.participant_id)) continue;
        const orphan = document.createElement("div");
        orphan.className = "participant-row web-orphan-cast-row";
        const label = document.createElement("span");
        label.textContent = `${sp.display_name}（退出・取消済／登壇枠残存）`;
        const leaveOrphanBtn = button("客席へ戻る", () => {
          void send("leave_thread", { participant_id: sp.participant_id });
        });
        leaveOrphanBtn.dataset.webLeaveOther = sp.participant_id;
        const ctrl = document.createElement("div");
        ctrl.className = "web-participant-controls";
        ctrl.append(leaveOrphanBtn);
        orphan.append(label, ctrl);
        list.append(orphan);
      }
    }

    // Footer hint + one-click reset of device-local personal prefs (for shared browsers).
    const foot = document.createElement("div");
    foot.className = "web-local-prefs-foot";
    const footNote = document.createElement("span");
    footNote.textContent = "※ 音声・画像設定はこの端末のみ保存";
    const clearLocalBtn = button("端末設定を消去", () => {
      if (!window.confirm("この端末に保存されたあなたの個人ミュート・話者・カスタム画像をすべて消去しますか？")) {
        return;
      }
      void clearAllParticipantPrefsForScope(prefScope).then((res) => {
        // Always resync UI with actual remaining storage state, even on partial failure.
        media.repaint();
        window.dispatchEvent(new CustomEvent("web:participant-prefs-changed"));
        if (current) renderParticipantControls(current.auth, current.data);
        notice.textContent = res.ok
          ? "この端末の個人音声・画像設定をすべて消去しました。"
          : res.error ?? "端末の個人設定消去に失敗しました。";
      });
    });
    const footWrap = document.createElement("div");
    footWrap.className = "web-participant-controls";
    footWrap.append(footNote, clearLocalBtn);
    foot.append(footWrap);
    list.append(foot);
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
    history.sync(t, auth, refresh, data.venue_seq);
    const { full, me, control, joined, open, canPost } = permissions(auth, data);
    const name = me?.display_name ?? "";

    // Notify participant when removed from stage by another control user (not self-initiated).
    const curTid = t?.thread_id;
    if (curTid && prevThreadIdForJoin === curTid && prevJoined && !joined) {
      if (selfLeavingThreadId === curTid) {
        selfLeavingThreadId = undefined;
      } else {
        notice.textContent = "管理者または作成者の操作により、このスレッドから降壇しました。";
      }
    }
    if (prevThreadIdForJoin !== curTid) {
      selfLeavingThreadId = undefined;
    }
    prevThreadIdForJoin = curTid;
    prevJoined = joined;

    renderParticipantControls(auth, data);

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
    if (!t) {
      controls.append(
        button("📚 履歴・検索", () => history.openHistory({ scope: "all", onSelectThread: select })),
      );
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
    byId("btn-export-html").onclick = () =>
      history.openHistory({ scope: "thread", onSelectThread: select });
    if (open && full) {
      controls.append(button(joined ? "降壇" : "登壇する", () => {
        if (joined) selfLeavingThreadId = id;
        void send(joined ? "leave_thread" : "join_thread");
      }));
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
        if (t.participants.length > 0 && (t.state === "ready" || t.state === "stopped")) {
          const targetAuth = auth;
          const targetThreadId = id;
          const clearCastBtn = button("全員降壇", () => {
            if (
              window.confirm(
                "会場への参加を維持したまま、このスレッドの登壇メンバー全員を客席へ戻しますか？",
              )
            ) {
              selfLeavingThreadId = targetThreadId;
              void send("clear_thread_cast", {}, undefined, undefined, {
                auth: targetAuth,
                threadId: targetThreadId,
              });
            }
          });
          clearCastBtn.title = "会場を閉じずに、このスレッドの登壇者全員を客席へ戻します";
          controls.append(clearCastBtn);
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
      const itemEl = byId("res-list").querySelector(`[data-post-id="${CSS.escape(post.post_id)}"]`);
      if (post.withdrawn && post.withdraw_reason?.trim()) {
        const bodyEl = itemEl?.querySelector(".res-body");
        if (bodyEl) {
          bodyEl.textContent = history.formatPostDisplayBody(post);
        }
      }
      if (post.participant_id !== auth.participant_id || post.withdrawn) continue;
      const header = itemEl?.querySelector(".res-head");
      header?.append(button("撤回", () => {
        const reasonInput = window.prompt(
          "#" + post.res_no + " の発言を撤回しますか？\n撤回理由（任意・最大120文字・承認済み参加者に公開）:",
          "",
        );
        if (reasonInput === null) return;
        const trimmed = reasonInput.trim();
        if (Array.from(trimmed).length > 120) {
          notice.textContent = "撤回理由は 120 文字以内にしてください。";
          return;
        }
        void send("retract_post", { post_id: post.post_id, reason: trimmed });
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
            prevVal !== "__unselected__" &&
            !active.available_targets.some(p => p.participant_id === prevVal)));
      next.dataset.turn = active.turn_id;
      options(next, active.available_targets, prevMissing ? "" : prevVal);
      if (active.is_moderator) {
        next.add(new Option("閉会する", "close"));
        if (prevVal === "close") {
          next.value = "close";
        } else if (active.available_targets.length === 0 && !prevMissing) {
          // Never auto-select "閉会する" when no other speaker is available; require explicit choice.
          next.add(new Option("— 指名先を選択 —", "__unselected__", true, true), 0);
        }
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
