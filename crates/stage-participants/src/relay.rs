//! 動的参加者対応リレー調停コア（`RelayCoordinator`）
//!
//! 安全不変条件：
//! - 人間の明示的開始操作のみで動作する（投稿だけではリレーを自動開始しない）。
//! - `can_relay == true` かつアダプタ接続済みの参加者配列から動的に Prefix テーブルを構築し、開始前に一意性を検証する。
//! - 各ターン送信前および次宛先決定時に `can_relay`・`presence != Offline`・アダプタ生存を再検査し、変化があれば安全停止する。
//! - 送信結果不明時は `possible_sent = true` とし絶対自動再送しない。
//! - 先読みパイプライン（深さ 1）の保留返答はメモリ上に最大 1 件のみ保持し、前話者の読み上げ完了前に停止またはアプリ異常終了した場合は JSONL 未確定のまま破棄される（非再送原則を維持）。
//! - 終了理由 8 分類を画面と JSONL へ確実に残す。

use crate::adapter::{
    AdapterSendFailure, AdapterStore, ParticipantAdapter, MCP_REPLY_TOTAL_TIMEOUT_SECS,
};
use crate::membership::{AutoJoinPolicy, ThreadMembershipStore};
use crate::turn_hub::{
    PullTurnHub, PullTurnPrompt, PullTurnRecentPost, PullTurnTarget, TurnCommitOutcome,
    TurnRoutingDirective,
};
use crate::{ClientKind, Participant, ParticipantRegistry, PresenceState};
use serde::{Deserialize, Serialize};
use serde_json::json;
use stage_core::prefix::{
    build_moderated_relay_prompt_with_style, parse_relay_reply, trim_broadcast_snippets_for_prompt,
    validate_unique_prefix_targets, BroadcastPostSnippet, PrefixTarget, RelayParseOutcome,
    DEFAULT_BROADCAST_MAX_CHARS, DEFAULT_BROADCAST_MAX_POSTS,
};
use stage_core::pushed_audio::PushedAudioSegment;
use stage_core::rate_pacer::{ParticipantRatePacer, RatePacerConfig};
use stage_core::stop_reason::StopReason;
use stage_core::store::{ConversationStore, NewPostInput, PostRecord, StoppedRecord};
use stage_core::{DEFAULT_MAX_ROUNDS, MAX_MAX_ROUNDS, MIN_MAX_ROUNDS};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayRuntimeStatus {
    pub running: bool,
    pub thread_id: Option<String>,
    pub moderator_id: Option<String>,
    pub moderator_name: Option<String>,
    pub active_speaker: Option<String>,
    pub active_speaker_name: Option<String>,
    pub phase: String,
    pub current_round: u32,
    pub max_rounds: u32,
    pub cooldown_remaining_secs: Option<u64>,
    pub waiting_elapsed_secs: Option<u64>,
    pub last_stop_reason: Option<String>,
    #[serde(default)]
    pub human_turn_active: bool,
    #[serde(default)]
    pub human_turn_id: Option<String>,
    #[serde(default)]
    pub human_turn_is_moderator: bool,
    #[serde(default)]
    pub human_turn_targets: Vec<PullTurnTarget>,
    #[serde(default)]
    pub prefetch_speaker_name: Option<String>,
}

impl Default for RelayRuntimeStatus {
    fn default() -> Self {
        Self {
            running: false,
            thread_id: None,
            moderator_id: None,
            moderator_name: None,
            active_speaker: None,
            active_speaker_name: None,
            phase: "idle".to_string(),
            current_round: 0,
            max_rounds: DEFAULT_MAX_ROUNDS,
            cooldown_remaining_secs: None,
            waiting_elapsed_secs: None,
            last_stop_reason: None,
            human_turn_active: false,
            human_turn_id: None,
            human_turn_is_moderator: false,
            human_turn_targets: Vec::new(),
            prefetch_speaker_name: None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum RelayEvent {
    Status(RelayRuntimeStatus),
    PostAdded {
        post: PostRecord,
        participant: Participant,
        pushed_audio: Option<Vec<PushedAudioSegment>>,
    },
    Stopped(StoppedRecord),
}

pub type RelayEventSink = Arc<dyn Fn(RelayEvent) + Send + Sync>;

/// 各ターン送信前に舞台参加リースの生存を厳密確認するためのフック（失効時は Err(理由) で安全停止）。
pub type PreTurnLeaseGuard = Arc<
    dyn Fn(String) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>
        + Send
        + Sync,
>;

/// 前の発言の読み上げ（TTS）完了まで待機するためのフック。
/// `stop_rx` が true になった場合やタイムアウト時は false を返す。
pub type SpeechIdleWaiter = Arc<
    dyn Fn(watch::Receiver<bool>) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>
        + Send
        + Sync,
>;

pub struct RelayCoordinator {
    store: ConversationStore,
    registry: Arc<Mutex<ParticipantRegistry>>,
    adapters: Arc<Mutex<AdapterStore>>,
    membership: Arc<Mutex<ThreadMembershipStore>>,
    turn_hub: PullTurnHub,
    pacer: Arc<Mutex<ParticipantRatePacer>>,
    pacer_config: RatePacerConfig,
    runtime: Arc<Mutex<RelayRuntimeStatus>>,
    stop_tx: Arc<Mutex<Option<watch::Sender<bool>>>>,
    stop_override: Arc<Mutex<Option<(StopReason, String, String)>>>,
    pre_turn_guard: Arc<Mutex<Option<PreTurnLeaseGuard>>>,
    speech_waiter: Arc<Mutex<Option<SpeechIdleWaiter>>>,
    wait_for_speech: Arc<AtomicBool>,
    prefetch_next_speaker: Arc<AtomicBool>,
    custom_style_prompt: Arc<Mutex<Option<String>>>,
    moderator_grace_cfg: Arc<Mutex<(u64, u64)>>,
    closing_grace_ms: Arc<std::sync::atomic::AtomicU64>,
    sink: RelayEventSink,
}

const DEFAULT_CLOSING_GRACE_MS: u64 = 2000;

impl RelayCoordinator {
    pub fn new(
        store: ConversationStore,
        registry: Arc<Mutex<ParticipantRegistry>>,
        adapters: Arc<Mutex<AdapterStore>>,
        pacer_config: RatePacerConfig,
        sink: RelayEventSink,
    ) -> Arc<Self> {
        Self::new_with_turn_hub(
            store,
            registry,
            adapters,
            PullTurnHub::new(),
            pacer_config,
            sink,
        )
    }

    pub fn new_with_turn_hub(
        store: ConversationStore,
        registry: Arc<Mutex<ParticipantRegistry>>,
        adapters: Arc<Mutex<AdapterStore>>,
        turn_hub: PullTurnHub,
        pacer_config: RatePacerConfig,
        sink: RelayEventSink,
    ) -> Arc<Self> {
        Self::new_with_turn_hub_and_membership(
            store,
            registry,
            adapters,
            Arc::new(Mutex::new(ThreadMembershipStore::new(
                AutoJoinPolicy::LocalAutoJoin,
            ))),
            turn_hub,
            pacer_config,
            sink,
        )
    }

    pub fn new_with_turn_hub_and_membership(
        store: ConversationStore,
        registry: Arc<Mutex<ParticipantRegistry>>,
        adapters: Arc<Mutex<AdapterStore>>,
        membership: Arc<Mutex<ThreadMembershipStore>>,
        turn_hub: PullTurnHub,
        pacer_config: RatePacerConfig,
        sink: RelayEventSink,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            registry,
            adapters,
            membership,
            turn_hub,
            pacer: Arc::new(Mutex::new(ParticipantRatePacer::default())),
            pacer_config,
            runtime: Arc::new(Mutex::new(RelayRuntimeStatus::default())),
            stop_tx: Arc::new(Mutex::new(None)),
            stop_override: Arc::new(Mutex::new(None)),
            pre_turn_guard: Arc::new(Mutex::new(None)),
            speech_waiter: Arc::new(Mutex::new(None)),
            wait_for_speech: Arc::new(AtomicBool::new(true)),
            prefetch_next_speaker: Arc::new(AtomicBool::new(true)),
            custom_style_prompt: Arc::new(Mutex::new(None)),
            moderator_grace_cfg: Arc::new(Mutex::new((30, 90))),
            closing_grace_ms: Arc::new(std::sync::atomic::AtomicU64::new(DEFAULT_CLOSING_GRACE_MS)),
            sink,
        })
    }

    pub fn membership(&self) -> Arc<Mutex<ThreadMembershipStore>> {
        Arc::clone(&self.membership)
    }

    /// テスト専用の閉会余韻ウェイト差し替え（本番の 2 秒固定を外部設定で 0 秒化させないよう `#[cfg(test)]` 限定）。
    #[cfg(test)]
    pub fn set_closing_grace_ms_for_test(&self, ms: u64) {
        self.closing_grace_ms.store(ms, Ordering::Relaxed);
    }

    pub fn turn_hub(&self) -> PullTurnHub {
        self.turn_hub.clone()
    }

    pub fn set_pre_turn_guard(&self, guard: PreTurnLeaseGuard) {
        if let Ok(mut slot) = self.pre_turn_guard.lock() {
            *slot = Some(guard);
        }
    }

    /// 司会一時オフライン時の復帰猶予（1ターン上限秒数, 累計上限秒数）を設定する。既定は (30, 90)。
    pub fn set_moderator_offline_grace(&self, per_turn_secs: u64, total_secs: u64) {
        if let Ok(mut slot) = self.moderator_grace_cfg.lock() {
            *slot = (per_turn_secs, total_secs);
        }
    }

    pub fn set_speech_waiter(&self, waiter: SpeechIdleWaiter) {
        if let Ok(mut slot) = self.speech_waiter.lock() {
            *slot = Some(waiter);
        }
    }

    pub fn set_wait_for_speech(&self, enabled: bool) {
        self.wait_for_speech.store(enabled, Ordering::Relaxed);
    }

    pub fn set_prefetch_next_speaker(&self, enabled: bool) {
        self.prefetch_next_speaker.store(enabled, Ordering::Relaxed);
    }

    pub fn set_custom_style_prompt(&self, prompt: Option<String>) {
        if let Ok(mut slot) = self.custom_style_prompt.lock() {
            *slot = prompt;
        }
    }

    pub fn status(&self) -> RelayRuntimeStatus {
        self.runtime
            .lock()
            .map(|r| r.clone())
            .unwrap_or_default()
    }

    pub fn is_running(&self) -> bool {
        self.runtime.lock().map(|r| r.running).unwrap_or(false)
    }

    pub fn request_stop(&self) -> bool {
        if let Ok(mut ov) = self.stop_override.lock() {
            *ov = None;
        }
        self.turn_hub
            .notify_all_stopped("human_stop", "停止ボタンによりリレー会話が停止されました");
        if let Ok(guard) = self.stop_tx.lock() {
            if let Some(ref tx) = *guard {
                let _ = tx.send(true);
                return true;
            }
        }
        false
    }

    /// 指定スレッドが現在リレー進行中であれば安全停止する（他スレッドには影響しない・Issue #56）。
    pub fn request_stop_for_thread(&self, thread_id: &str, reason: &str, detail: &str) -> bool {
        let is_target_running = self
            .runtime
            .lock()
            .map(|rt| rt.running && rt.thread_id.as_deref() == Some(thread_id))
            .unwrap_or(false);
        if !is_target_running {
            return false;
        }
        if let Ok(mut ov) = self.stop_override.lock() {
            *ov = Some((
                StopReason::HostError,
                reason.to_string(),
                detail.to_string(),
            ));
        }
        self.turn_hub.notify_all_stopped(reason, detail);
        if let Ok(guard) = self.stop_tx.lock() {
            if let Some(ref tx) = *guard {
                let _ = tx.send(true);
                return true;
            }
        }
        false
    }

    /// 人間の明示的操作でリレー会話を開始する。
    /// 開始前に `can_relay == true` かつアダプタ接続済み参加者が 2 名以上いること、および全 Prefix が一意であることを検証する。
    pub fn start_relay(
        self: &Arc<Self>,
        thread_id: String,
        topic: String,
        first_speaker_id: String,
        max_rounds: u32,
        spawn_fn: impl FnOnce(std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>),
    ) -> Result<(), String> {
        let trimmed_topic = topic.trim().to_string();
        if trimmed_topic.is_empty() {
            return Err("お題を入力してください".to_string());
        }
        let clamped_rounds = max_rounds.clamp(MIN_MAX_ROUNDS, MAX_MAX_ROUNDS);

        // 対象参加者の抽出（スレッド参加 ∩ 既存権限・接続条件）＆Prefix 一意性事前チェック（fail-closed）
        let eligible: Vec<Participant> = {
            let reg = self
                .registry
                .lock()
                .map_err(|_| "registry lock poisoned".to_string())?;
            let adp = self
                .adapters
                .lock()
                .map_err(|_| "adapters lock poisoned".to_string())?;
            let mem = self
                .membership
                .lock()
                .map_err(|_| "membership lock poisoned".to_string())?;
            if mem.is_thread_tracked(&thread_id) && mem.member_count(&thread_id) == 0 {
                return Err(
                    "このスレッドに参加者がいません。参加者をスレッドへ参加させてから開始してください。"
                        .to_string(),
                );
            }
            let venue = reg.list();
            mem.filter_nomination_candidates(&thread_id, &venue, |pid| adp.has_adapter(pid))
        };

        let prefix_targets: Vec<PrefixTarget> = eligible
            .iter()
            .map(|p| PrefixTarget::from_display_name(&p.participant_id, &p.display_name))
            .collect();
        validate_unique_prefix_targets(&prefix_targets)?;

        let first_participant = eligible
            .iter()
            .find(|p| p.participant_id == first_speaker_id)
            .cloned()
            .ok_or_else(|| {
                "司会に指定された参加者はリレー可能（can_relay=true・オンライン・アダプタ接続済み）ではありません".to_string()
            })?;

        let existing_detail = self.store.load_thread(&thread_id).ok();
        let prev_moderator_id = existing_detail
            .as_ref()
            .and_then(|d| d.meta.moderator_id.clone());
        let is_resuming = existing_detail
            .as_ref()
            .map(|d| !d.posts.is_empty() || d.stopped.is_some())
            .unwrap_or(false);

        if prev_moderator_id.as_deref() != Some(first_participant.participant_id.as_str()) {
            let _ = self.store.append_moderator_assigned(
                &thread_id,
                &first_participant.participant_id,
                &first_participant.display_name,
            );
        }
        if is_resuming {
            let _ = self.store.append_relay_resumed(
                &thread_id,
                &first_participant.participant_id,
                &first_participant.display_name,
            );
        }

        let (stop_tx, stop_rx) = watch::channel(false);
        {
            let mut rt = self
                .runtime
                .lock()
                .map_err(|_| "runtime lock poisoned".to_string())?;
            if rt.running {
                return Err("すでにリレー会話が進行中です。停止してから開始してください。".to_string());
            }
            if let Ok(mut slot) = self.stop_tx.lock() {
                *slot = Some(stop_tx);
            }
            if let Ok(mut ov) = self.stop_override.lock() {
                *ov = None;
            }
            rt.running = true;
            rt.thread_id = Some(thread_id.clone());
            rt.moderator_id = Some(first_participant.participant_id.clone());
            rt.moderator_name = Some(first_participant.display_name.clone());
            rt.active_speaker = Some(first_participant.participant_id.clone());
            rt.active_speaker_name = Some(first_participant.display_name.clone());
            rt.phase = "sending".to_string();
            rt.current_round = 1;
            rt.max_rounds = clamped_rounds;
            rt.cooldown_remaining_secs = None;
            rt.waiting_elapsed_secs = None;
            rt.last_stop_reason = None;
            rt.prefetch_speaker_name = None;
            (self.sink)(RelayEvent::Status(rt.clone()));
        }

        // 開始時のリレー参加人数 N をスナップショットとして固定（途中参加による巡目ぶれを防ぐ）
        let turns_per_round = (eligible.len().max(2)) as u32;
        let moderator_id = first_participant.participant_id.clone();
        let moderator_name = first_participant.display_name.clone();

        let coord = Arc::clone(self);
        spawn_fn(Box::pin(async move {
            coord
                .run_loop(
                    thread_id,
                    trimmed_topic,
                    moderator_id,
                    moderator_name,
                    clamped_rounds,
                    turns_per_round,
                    stop_rx,
                )
                .await;
        }));
        Ok(())
    }

    fn emit_status_update(&self, f: impl FnOnce(&mut RelayRuntimeStatus)) {
        if let Ok(mut rt) = self.runtime.lock() {
            f(&mut rt);
            (self.sink)(RelayEvent::Status(rt.clone()));
        }
    }

    fn check_participant_still_eligible(
        &self,
        thread_id: &str,
        participant_id: &str,
    ) -> Result<(Participant, ParticipantAdapter), (StopReason, &'static str, String)> {
        let participant = {
            let Ok(reg) = self.registry.lock() else {
                return Err((StopReason::HostError, "registry_poisoned", "参加者レジストリ異常".to_string()));
            };
            let Some(p) = reg.get(participant_id).cloned() else {
                return Err((
                    StopReason::HostError,
                    "participant_removed",
                    format!("参加者 {} が舞台から離脱したため安全停止しました", participant_id),
                ));
            };
            p
        };

        {
            let Ok(mem) = self.membership.lock() else {
                return Err((StopReason::HostError, "membership_poisoned", "スレッド参加管理異常".to_string()));
            };
            if mem.is_thread_tracked(thread_id) && !mem.is_member(thread_id, participant_id) {
                let sub = if mem.member_count(thread_id) == 0 {
                    "thread_empty"
                } else {
                    "participant_left_thread"
                };
                return Err((
                    StopReason::HostError,
                    sub,
                    format!(
                        "参加者 {} がこのスレッドから退出したため安全停止しました（履歴は保持され再開可能です）",
                        participant.display_name
                    ),
                ));
            }
        }

        if !participant.permissions.can_relay || !participant.permissions.can_post {
            return Err((
                StopReason::HumanStop,
                "relay_permission_revoked",
                format!(
                    "{} のリレー/投稿権限が OFF になったため次ターンへ進まず安全停止しました",
                    participant.display_name
                ),
            ));
        }
        if participant.presence == PresenceState::Offline {
            return Err((
                StopReason::HostError,
                "participant_offline",
                format!(
                    "{} が offline になったため次ターンへ進まず安全停止しました",
                    participant.display_name
                ),
            ));
        }
        let adapter = {
            let Ok(adp) = self.adapters.lock() else {
                return Err((StopReason::HostError, "adapters_poisoned", "アダプタ管理異常".to_string()));
            };
            let Some(a) = adp.get(participant_id) else {
                return Err((
                    StopReason::HostError,
                    "adapter_disconnected",
                    format!(
                        "{} のアダプタ接続が解除されたため次ターンへ進まず安全停止しました",
                        participant.display_name
                    ),
                ));
            };
            a
        };
        Ok((participant, adapter))
    }

    fn current_prefix_targets(&self, thread_id: &str) -> Vec<(String, String, PrefixTarget)> {
        let Ok(reg) = self.registry.lock() else {
            return Vec::new();
        };
        let Ok(adp) = self.adapters.lock() else {
            return Vec::new();
        };
        let Ok(mem) = self.membership.lock() else {
            return Vec::new();
        };
        let venue = reg.list();
        mem.filter_nomination_candidates(thread_id, &venue, |pid| adp.has_adapter(pid))
            .into_iter()
            .map(|p| {
                let pt = PrefixTarget::from_display_name(&p.participant_id, &p.display_name);
                (p.participant_id, p.display_name, pt)
            })
            .collect()
    }

    /// 最終発言（司会閉会・ターン上限・合図なし終了）の読み上げ完了を待つ。
    /// 待機中に停止ボタンが押されても、すでに確定した終了理由（例: `moderator_closed`）は呼び出し側で維持する。
    async fn wait_final_speech_if_needed(
        &self,
        recipient: &Participant,
        phase: &str,
        stop_rx: &watch::Receiver<bool>,
    ) {
        if !self.wait_for_speech.load(Ordering::Relaxed) || !recipient.permissions.tts_enabled {
            return;
        }
        let waiter_opt = self.speech_waiter.lock().ok().and_then(|g| g.clone());
        let Some(waiter) = waiter_opt else {
            return;
        };
        self.emit_status_update(|rt| {
            rt.phase = phase.to_string();
            rt.active_speaker = Some(recipient.participant_id.clone());
            rt.active_speaker_name = Some(recipient.display_name.clone());
            rt.prefetch_speaker_name = None;
            rt.waiting_elapsed_secs = None;
            rt.cooldown_remaining_secs = None;
        });
        let _ = waiter(stop_rx.clone()).await;

        // 閉会 TTS 完了後、強制終了感をなくすため 2 秒の余韻ウェイトを挟む（停止ボタン押下時は即終了・理由維持）
        let grace_ms = self.closing_grace_ms.load(Ordering::Relaxed);
        if grace_ms > 0 && !*stop_rx.borrow() {
            self.emit_status_update(|rt| {
                rt.phase = "closing_grace".to_string();
                rt.active_speaker = Some(recipient.participant_id.clone());
                rt.active_speaker_name = Some(recipient.display_name.clone());
                rt.prefetch_speaker_name = None;
                rt.waiting_elapsed_secs = None;
                rt.cooldown_remaining_secs = None;
            });
            let mut grace_stop_rx = stop_rx.clone();
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(grace_ms)) => {}
                _ = wait_for_stop_flag(&mut grace_stop_rx) => {}
            }
        }
    }

    /// 1 ターン分の適格性検査・クールダウン・プロンプト生成・返答取得を実行する。
    /// `is_prefetch == true` の場合は UI の `active_speaker` / `phase` を上書きせず、
    /// `PullTurn` の返答は即 ACK（`TurnCommitOutcome::QueuedForSpeech`）してメモリ上に 1 件保留する。
    #[allow(clippy::too_many_arguments)]
    async fn fetch_turn_for_speaker(
        self: &Arc<Self>,
        thread_id: &str,
        topic: &str,
        moderator_id: &str,
        moderator_name: &str,
        speaker_id: &str,
        turn_idx: u32,
        round: u32,
        max_rounds: u32,
        max_turns: u32,
        seen_res: u32,
        is_first: bool,
        is_prefetch: bool,
        mut stop_rx: watch::Receiver<bool>,
    ) -> Result<FetchedTurn, TurnFetchError> {
        if *stop_rx.borrow() {
            return Err(TurnFetchError::Stop {
                reason: StopReason::HumanStop,
                sub_reason: Some("user_stopped".to_string()),
                possible_sent: false,
                detail: "停止ボタンによりリレー会話を停止しました".to_string(),
                send_failed_record: None,
            });
        }

        // 先読み時は司会の生存も検査し、一時オフラインのみ通常ターン側の復帰猶予へ委譲する
        if is_prefetch {
            if let Err((reason, sub, _detail)) =
                self.check_participant_still_eligible(thread_id, moderator_id)
            {
                if sub == "participant_offline" {
                    return Err(TurnFetchError::DeferToNormalTurn);
                }
                return Err(TurnFetchError::Stop {
                    reason,
                    sub_reason: Some("moderator_unavailable".to_string()),
                    possible_sent: false,
                    detail: format!(
                        "司会「{}」が離脱（オフライン・退出または権限解除）したため安全停止しました。別の司会を選んで再開してください",
                        moderator_name
                    ),
                    send_failed_record: None,
                });
            }
        }

        // 対象話者の権限・presence・スレッド参加・アダプタ生存を再チェック
        let (recipient, adapter) = match self.check_participant_still_eligible(thread_id, speaker_id) {
            Ok(v) => v,
            Err((reason, sub, detail)) => {
                return Err(TurnFetchError::Stop {
                    reason,
                    sub_reason: Some(sub.to_string()),
                    possible_sent: false,
                    detail,
                    send_failed_record: None,
                });
            }
        };

        let is_human_turn = recipient.client_kind == ClientKind::Human;
        // 人間の番は前話者の読み上げ完了後に入力欄を開く（先読みしない）
        if is_prefetch && is_human_turn {
            return Err(TurnFetchError::DeferToNormalTurn);
        }

        // 舞台参加リース対応マスコットは送信直前にも厳密生存確認
        if adapter
            .mascot_adapter()
            .map(|m| m.config.supports_stage_participation)
            .unwrap_or(false)
        {
            let guard_opt = self.pre_turn_guard.lock().ok().and_then(|g| g.clone());
            if let Some(guard) = guard_opt {
                if let Err(detail) = guard(recipient.participant_id.clone()).await {
                    return Err(TurnFetchError::Stop {
                        reason: StopReason::HumanStop,
                        sub_reason: Some("mascot_manual_restore".to_string()),
                        possible_sent: false,
                        detail,
                        send_failed_record: None,
                    });
                }
            }
        }

        // ターン間レート制御クールダウン（人間ターンは待機なし、AI ターンは 1 秒刻み更新＆停止即応）
        let initial_wait = if is_human_turn {
            Duration::ZERO
        } else {
            self.pacer
                .lock()
                .map(|mut p| p.compute_wait(speaker_id, Instant::now(), self.pacer_config))
                .unwrap_or(Duration::ZERO)
        };
        if !initial_wait.is_zero() {
            let deadline = Instant::now() + initial_wait;
            let mut stopped_in_cd = false;
            loop {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                if !is_prefetch {
                    let rem_secs = (rem.as_millis() as u64).div_ceil(1000).max(1);
                    self.emit_status_update(|rt| {
                        rt.active_speaker = Some(recipient.participant_id.clone());
                        rt.active_speaker_name = Some(recipient.display_name.clone());
                        rt.prefetch_speaker_name = None;
                        rt.phase = "cooldown".to_string();
                        rt.current_round = round;
                        rt.cooldown_remaining_secs = Some(rem_secs);
                        rt.waiting_elapsed_secs = None;
                    });
                }
                let step = rem.min(Duration::from_secs(1));
                tokio::select! {
                    biased;
                    _ = wait_for_stop_flag(&mut stop_rx) => {
                        stopped_in_cd = true;
                        break;
                    }
                    _ = tokio::time::sleep(step) => {}
                }
            }
            if stopped_in_cd {
                return Err(TurnFetchError::Stop {
                    reason: StopReason::HumanStop,
                    sub_reason: Some("stopped_during_cooldown".to_string()),
                    possible_sent: false,
                    detail: "送信クールダウン待機中に停止ボタンで停止しました".to_string(),
                    send_failed_record: None,
                });
            }
        }

        let targets_now = self.current_prefix_targets(thread_id);
        let prefix_targets: Vec<PrefixTarget> =
            targets_now.iter().map(|(_, _, pt)| pt.clone()).collect();
        let other_targets: Vec<(String, String)> = targets_now
            .iter()
            .filter(|(pid, _, _)| pid != &recipient.participant_id)
            .map(|(pid, name, _)| (pid.clone(), name.clone()))
            .collect();

        if other_targets.is_empty() {
            return Err(TurnFetchError::Stop {
                reason: StopReason::HostError,
                sub_reason: Some("no_relay_partner".to_string()),
                possible_sent: false,
                detail: "返信可能な相手参加者が不在になったため安全停止しました".to_string(),
                send_failed_record: None,
            });
        }

        let is_moderator = recipient.participant_id == moderator_id;
        // Web チャット型マスコット（Push 含む）は MCP ツール引数を直接生成しないため、
        // 実績のある自然言語 1 行目合図ルール（合図あり＝指名、司会＋合図なし＝正常閉会）のプロンプトを渡す
        let supports_structured_routing = matches!(&adapter, ParticipantAdapter::PullTurn(_))
            && recipient.client_kind != ClientKind::Mascot;
        let remaining_turns = max_turns.saturating_sub(turn_idx);

        // ブロードキャスト未読発言まとめ取得（前回この参加者が読んだ連番より後の全員の有効発言・最大直近20件）
        let (all_recent_posts, unread_pull_posts, latest_res_no) = self
            .store
            .load_thread(thread_id)
            .map(|d| {
                let active: Vec<_> = d
                    .posts
                    .into_iter()
                    .filter(|post| !post.retracted)
                    .collect();
                let latest = active.last().map(|p| p.res_no).unwrap_or(0);
                let r_start = active.len().saturating_sub(10);
                let recent: Vec<PullTurnRecentPost> = active[r_start..]
                    .iter()
                    .map(|post| PullTurnRecentPost {
                        res_no: post.res_no,
                        post_id: post.post_id.clone(),
                        speaker: post.speaker.clone(),
                        speaker_name: post.speaker_name.clone(),
                        body: post.body.clone(),
                        created_at: post.created_at.clone(),
                    })
                    .collect();
                let unread_all: Vec<PullTurnRecentPost> = active
                    .iter()
                    .filter(|post| post.res_no > seen_res)
                    .map(|post| PullTurnRecentPost {
                        res_no: post.res_no,
                        post_id: post.post_id.clone(),
                        speaker: post.speaker.clone(),
                        speaker_name: post.speaker_name.clone(),
                        body: post.body.clone(),
                        created_at: post.created_at.clone(),
                    })
                    .collect();
                let u_start = unread_all.len().saturating_sub(20);
                (recent, unread_all[u_start..].to_vec(), latest)
            })
            .unwrap_or_default();

        let raw_unread_snippets: Vec<BroadcastPostSnippet> = unread_pull_posts
            .iter()
            .map(|p| BroadcastPostSnippet {
                res_no: p.res_no,
                speaker: p.speaker.clone(),
                speaker_name: p.speaker_name.clone(),
                body: p.body.clone(),
            })
            .collect();
        let unread_snippets = trim_broadcast_snippets_for_prompt(
            &raw_unread_snippets,
            DEFAULT_BROADCAST_MAX_POSTS,
            DEFAULT_BROADCAST_MAX_CHARS,
        );

        let custom_style = self
            .custom_style_prompt
            .lock()
            .ok()
            .and_then(|g| g.clone());
        let prompt = build_moderated_relay_prompt_with_style(
            &recipient.display_name,
            is_moderator,
            moderator_name,
            &other_targets,
            topic,
            &unread_snippets,
            is_first,
            round,
            max_rounds,
            remaining_turns,
            supports_structured_routing,
            custom_style.as_deref(),
        );

        // 送信前に保守的にレート履歴記録
        if let Ok(mut p) = self.pacer.lock() {
            p.record_send(&recipient.participant_id, Instant::now());
        }

        let available_pull_targets: Vec<PullTurnTarget> = other_targets
            .iter()
            .map(|(pid, name)| PullTurnTarget {
                participant_id: pid.clone(),
                display_name: name.clone(),
                reply_prefix: format!("{}に返信して", name),
            })
            .collect();
        let human_turn_id = if is_human_turn {
            Some(PullTurnHub::new_turn_id())
        } else {
            None
        };

        let mut timer_cleanup: Option<(watch::Sender<bool>, tokio::task::JoinHandle<()>)> = None;
        if !is_prefetch {
            self.emit_status_update(|rt| {
                rt.active_speaker = Some(recipient.participant_id.clone());
                rt.active_speaker_name = Some(recipient.display_name.clone());
                rt.prefetch_speaker_name = None;
                rt.phase = if is_human_turn {
                    "waiting_human".to_string()
                } else {
                    "waiting_reply".to_string()
                };
                rt.current_round = round;
                rt.cooldown_remaining_secs = None;
                rt.waiting_elapsed_secs = Some(0);
                rt.human_turn_active = is_human_turn;
                rt.human_turn_id = human_turn_id.clone();
                rt.human_turn_is_moderator = is_human_turn && is_moderator;
                rt.human_turn_targets = if is_human_turn {
                    available_pull_targets.clone()
                } else {
                    Vec::new()
                };
            });

            // 返信待ち経過秒数を 1 秒ごとに UI へ通知する裏タスク（人間ターン中は指名先候補も最新メンバーへ動的同期）
            let (elapsed_done_tx, mut elapsed_done_rx) = watch::channel(false);
            let coord_timer = Arc::clone(self);
            let self_pid_timer = recipient.participant_id.clone();
            let thread_id_timer = thread_id.to_string();
            let wait_started = Instant::now();
            let timer_handle = tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                loop {
                    tokio::select! {
                        _ = elapsed_done_rx.changed() => break,
                        _ = tick.tick() => {
                            let secs = wait_started.elapsed().as_secs();
                            let refreshed_targets: Option<Vec<PullTurnTarget>> = if is_human_turn {
                                Some(
                                    coord_timer
                                        .current_prefix_targets(&thread_id_timer)
                                        .into_iter()
                                        .filter(|(pid, _, _)| pid != &self_pid_timer)
                                        .map(|(pid, name, _)| PullTurnTarget {
                                            participant_id: pid,
                                            reply_prefix: format!("{}に返信して", name),
                                            display_name: name,
                                        })
                                        .collect(),
                                )
                            } else {
                                None
                            };
                            coord_timer.emit_status_update(|rt| {
                                if rt.phase == "waiting_reply" || rt.phase == "waiting_human" {
                                    rt.waiting_elapsed_secs = Some(secs);
                                    if let Some(ref targets) = refreshed_targets {
                                        rt.human_turn_targets = targets.clone();
                                    }
                                }
                            });
                        }
                    }
                }
            });
            timer_cleanup = Some((elapsed_done_tx, timer_handle));
        }

        let mut pull_result_tx: Option<tokio::sync::oneshot::Sender<Result<TurnCommitOutcome, String>>> =
            None;
        let mut pull_routing = TurnRoutingDirective::default();
        let mut pull_pushed_audio: Option<Vec<PushedAudioSegment>> = None;
        let pull_turn_id = human_turn_id
            .clone()
            .unwrap_or_else(PullTurnHub::new_turn_id);

        let reply_res = match &adapter {
            ParticipantAdapter::MascotMcp(m) => {
                let supports_wake = recipient
                    .manifest
                    .capabilities
                    .iter()
                    .any(|cap| cap == "wake_session");
                m.send_and_get_reply(&prompt, stop_rx.clone(), supports_wake)
                    .await
            }
            ParticipantAdapter::PullTurn(p) => {
                let turn_prompt = PullTurnPrompt {
                    turn_id: pull_turn_id.clone(),
                    thread_id: thread_id.to_string(),
                    topic: topic.to_string(),
                    round,
                    max_rounds,
                    prompt: prompt.clone(),
                    available_targets: available_pull_targets.clone(),
                    recent_posts: all_recent_posts,
                    is_moderator,
                    moderator_id: moderator_id.to_string(),
                    moderator_name: moderator_name.to_string(),
                    remaining_turns,
                    unread_posts: unread_pull_posts,
                    latest_res_no,
                };
                let total_timeout = if is_human_turn {
                    None
                } else {
                    Some(Duration::from_secs(MCP_REPLY_TOTAL_TIMEOUT_SECS))
                };
                match self
                    .turn_hub
                    .dispatch_and_await_reply_opt_timeout(
                        &p.participant_id,
                        &p.display_name,
                        turn_prompt,
                        total_timeout,
                        stop_rx.clone(),
                    )
                    .await
                {
                    Ok((raw, routing, pushed_audio, tx)) => {
                        pull_routing = routing;
                        pull_pushed_audio = pushed_audio;
                        if is_prefetch {
                            // 先読み時は受理（保留）と確定を明確に分離し、board_post 呼び出し元へ即 ACK を返す
                            let _ = tx.send(Ok(TurnCommitOutcome::QueuedForSpeech {
                                turn_id: pull_turn_id.clone(),
                            }));
                        } else {
                            pull_result_tx = Some(tx);
                        }
                        Ok(raw)
                    }
                    Err(e) => Err(e),
                }
            }
            ParticipantAdapter::LocalDemo(d) => {
                // 3人以上でも全員に順番が回るようラウンドロビンで次の参加者を指名する
                let next_partner = if turn_idx + 1 >= max_turns {
                    None
                } else {
                    let my_pos = targets_now
                        .iter()
                        .position(|(pid, _, _)| pid == &recipient.participant_id)
                        .unwrap_or(0);
                    let next_pos = (my_pos + 1) % targets_now.len();
                    targets_now
                        .get(next_pos)
                        .filter(|(pid, _, _)| pid != &recipient.participant_id)
                        .map(|(_, name, _)| name.as_str())
                        .or_else(|| other_targets.first().map(|(_, n)| n.as_str()))
                };
                d.generate_reply(next_partner, topic, round, max_rounds, stop_rx.clone())
                    .await
            }
        };

        if let Some((tx, handle)) = timer_cleanup {
            let _ = tx.send(true);
            handle.abort();
        }

        if is_human_turn && !is_prefetch {
            self.emit_status_update(|rt| {
                rt.human_turn_active = false;
                rt.human_turn_id = None;
                rt.human_turn_is_moderator = false;
                rt.human_turn_targets.clear();
            });
        }

        let reply_text = match reply_res {
            Ok(t) => t,
            Err(AdapterSendFailure::UserStopped) => {
                return Err(TurnFetchError::Stop {
                    reason: StopReason::HumanStop,
                    sub_reason: Some("user_stopped".to_string()),
                    possible_sent: false,
                    detail: "停止ボタンによりリレー会話を停止しました".to_string(),
                    send_failed_record: None,
                });
            }
            Err(AdapterSendFailure::UserStoppedDuringSend { target_name }) => {
                let sub = if is_prefetch {
                    "prefetch_stopped_during_send"
                } else {
                    "stopped_during_send"
                };
                let detail = if is_prefetch {
                    format!(
                        "{} への先読み送信／返信待ち中に停止したため破棄しました（相手へ送信済みの可能性があります・自動再送しません）",
                        target_name
                    )
                } else {
                    format!(
                        "{} への送信／返信待ち中に停止しました（相手へ送信済みの可能性があります・自動再送しません）",
                        target_name
                    )
                };
                return Err(TurnFetchError::Stop {
                    reason: StopReason::HumanStop,
                    sub_reason: Some(sub.to_string()),
                    possible_sent: true,
                    detail: detail.clone(),
                    send_failed_record: Some((
                        recipient.participant_id.clone(),
                        StopReason::HumanStop,
                        Some(sub),
                        true,
                        detail,
                        round,
                    )),
                });
            }
            Err(AdapterSendFailure::Classified {
                reason,
                sub_reason,
                possible_sent,
                detail,
            }) => {
                return Err(TurnFetchError::Stop {
                    reason,
                    sub_reason: sub_reason.map(|s| s.to_string()),
                    possible_sent,
                    detail: detail.clone(),
                    send_failed_record: Some((
                        recipient.participant_id.clone(),
                        reason,
                        sub_reason,
                        possible_sent,
                        detail,
                        round,
                    )),
                });
            }
        };

        Ok(FetchedTurn {
            recipient,
            adapter,
            is_human_turn,
            is_moderator,
            prefix_targets,
            other_targets,
            reply_text,
            pull_routing,
            pull_pushed_audio,
            pull_result_tx,
        })
    }

    async fn run_loop(
        self: Arc<Self>,
        thread_id: String,
        topic: String,
        moderator_id: String,
        moderator_name: String,
        max_rounds: u32,
        turns_per_round: u32,
        mut stop_rx: watch::Receiver<bool>,
    ) {
        let mut introduced: HashMap<String, bool> = HashMap::new();
        let mut last_seen_res_no: HashMap<String, u32> = HashMap::new();
        let mut current_speaker_id = moderator_id.clone();
        let mut last_post_id: Option<String> = None;
        let mut completed_rounds: u32 = 0;
        let mut moderator_grace_used_total_secs: u64 = 0;
        let (moderator_offline_grace_secs, moderator_offline_grace_total_secs) = self
            .moderator_grace_cfg
            .lock()
            .map(|g| *g)
            .unwrap_or((30, 90));

        // 既存スレッド再開時は現在の最新 res_no を初期既読ベースラインとして記録（今回のセッションからの新着を明確化）
        if let Ok(existing) = self.store.load_thread(&thread_id) {
            if let Some(last) = existing.posts.last() {
                last_post_id = Some(last.post_id.clone());
            }
        }

        let turns_per_round = turns_per_round.max(2);
        let max_turns = max_rounds.saturating_mul(turns_per_round);

        let mut final_reason = StopReason::MaxRounds;
        let mut final_sub: Option<String> = Some("max_rounds_reached".to_string());
        let mut final_possible_sent = false;
        let mut final_detail = format!(
            "各参加者 最大 {} 回（計 {} 発言）の上限に達したため会話を終了しました",
            max_rounds, max_turns
        );

        // 先読み深さ 1 の厳格保留スロット（最大 1 件のみ保持）
        let mut prefetched_next: Option<(String, Result<FetchedTurn, TurnFetchError>)> = None;

        for turn_idx in 0..max_turns {
            if *stop_rx.borrow() {
                final_reason = StopReason::HumanStop;
                final_sub = Some("user_stopped".to_string());
                final_possible_sent = false;
                final_detail = "停止ボタンによりリレー会話を停止しました".to_string();
                break;
            }

            let round = (turn_idx / turns_per_round) + 1;

            // 前話者の TTS 再生中に先読み完了していた保留スロットがあれば消費する
            let fetched_res = match prefetched_next.take() {
                Some((pid, res)) if pid == current_speaker_id => match res {
                    Err(TurnFetchError::DeferToNormalTurn) => None,
                    other => Some(other),
                },
                _ => None,
            };

            let fetched = match fetched_res {
                Some(Ok(f)) => {
                    introduced.insert(f.recipient.participant_id.clone(), true);
                    f
                }
                Some(Err(TurnFetchError::Stop {
                    reason,
                    sub_reason,
                    possible_sent,
                    detail,
                    send_failed_record,
                })) => {
                    if let Some((pid, r, sub, ps, det, rnd)) = send_failed_record {
                        let _ = self
                            .store
                            .append_send_failed(&thread_id, &pid, r, sub, ps, &det, rnd);
                    }
                    final_reason = reason;
                    final_sub = sub_reason;
                    final_possible_sent = possible_sent;
                    final_detail = detail;
                    break;
                }
                Some(Err(TurnFetchError::DeferToNormalTurn)) | None => {
                    // Muse レビュー案A＋Issue #35：
                    // 司会が明示退出・権限解除・アダプタ切断された場合は即時安全停止する。
                    // 一時的な Offline のみ TTL 相当（最大 30 秒、累計上限 90 秒）だけ復帰猶予を設け、復帰すれば続行する。
                    if let Err((reason, sub, _detail)) =
                        self.check_participant_still_eligible(&thread_id, &moderator_id)
                    {
                        let mut recovered = false;
                        if sub == "participant_offline"
                            && moderator_grace_used_total_secs < moderator_offline_grace_total_secs
                        {
                            let remaining_budget =
                                moderator_offline_grace_total_secs - moderator_grace_used_total_secs;
                            let grace_secs = moderator_offline_grace_secs.min(remaining_budget);
                            for elapsed in 0..grace_secs {
                                if *stop_rx.borrow() {
                                    break;
                                }
                                self.emit_status_update(|rt| {
                                    rt.phase = "waiting_moderator_reconnect".to_string();
                                    rt.cooldown_remaining_secs =
                                        Some(grace_secs.saturating_sub(elapsed));
                                    rt.active_speaker = Some(moderator_id.clone());
                                    rt.active_speaker_name = Some(moderator_name.clone());
                                    rt.prefetch_speaker_name = None;
                                });
                                tokio::select! {
                                    _ = stop_rx.changed() => {
                                        if *stop_rx.borrow() {
                                            break;
                                        }
                                    }
                                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                                }
                                moderator_grace_used_total_secs =
                                    moderator_grace_used_total_secs.saturating_add(1);
                                match self.check_participant_still_eligible(&thread_id, &moderator_id) {
                                    Ok(_) => {
                                        recovered = true;
                                        self.emit_status_update(|rt| {
                                            rt.phase = "sending".to_string();
                                            rt.cooldown_remaining_secs = None;
                                        });
                                        break;
                                    }
                                    Err((_, "participant_offline", _)) => continue,
                                    Err(_) => break,
                                }
                            }
                        }
                        if !recovered {
                            final_reason = if *stop_rx.borrow() {
                                StopReason::HumanStop
                            } else {
                                reason
                            };
                            final_sub = Some(if *stop_rx.borrow() {
                                "user_stopped".to_string()
                            } else {
                                "moderator_unavailable".to_string()
                            });
                            final_possible_sent = false;
                            final_detail = if *stop_rx.borrow() {
                                "停止ボタンによりリレー会話を停止しました".to_string()
                            } else {
                                format!(
                                    "司会「{}」が離脱（オフライン・退出または権限解除）したため安全停止しました。別の司会を選んで再開してください",
                                    moderator_name
                                )
                            };
                            break;
                        }
                    }

                    let seen_res = last_seen_res_no
                        .get(&current_speaker_id)
                        .copied()
                        .unwrap_or(0);
                    let is_first = !introduced
                        .get(&current_speaker_id)
                        .copied()
                        .unwrap_or(false);

                    match self
                        .fetch_turn_for_speaker(
                            &thread_id,
                            &topic,
                            &moderator_id,
                            &moderator_name,
                            &current_speaker_id,
                            turn_idx,
                            round,
                            max_rounds,
                            max_turns,
                            seen_res,
                            is_first,
                            false,
                            stop_rx.clone(),
                        )
                        .await
                    {
                        Ok(f) => {
                            introduced.insert(f.recipient.participant_id.clone(), true);
                            f
                        }
                        Err(TurnFetchError::Stop {
                            reason,
                            sub_reason,
                            possible_sent,
                            detail,
                            send_failed_record,
                        }) => {
                            if let Some((pid, r, sub, ps, det, rnd)) = send_failed_record {
                                let _ = self
                                    .store
                                    .append_send_failed(&thread_id, &pid, r, sub, ps, &det, rnd);
                            }
                            final_reason = reason;
                            final_sub = sub_reason;
                            final_possible_sent = possible_sent;
                            final_detail = detail;
                            break;
                        }
                        Err(TurnFetchError::DeferToNormalTurn) => unreachable!(),
                    }
                }
            };

            let FetchedTurn {
                recipient,
                adapter,
                is_human_turn,
                is_moderator,
                mut prefix_targets,
                mut other_targets,
                reply_text,
                pull_routing,
                pull_pushed_audio,
                mut pull_result_tx,
            } = fetched;

            // 人間ターンは無期限待機中に UI の指名先チップを動的同期しているため、受理時も最新メンバーで判定する。
            // AI ターンはプロンプトで提示済みのリストで判定し、権限変更時は次ターンの安全検査（relay_permission_revoked）へ正しく通す。
            if is_human_turn {
                let latest_targets = self.current_prefix_targets(&thread_id);
                prefix_targets = latest_targets.iter().map(|(_, _, pt)| pt.clone()).collect();
                other_targets = latest_targets
                    .iter()
                    .filter(|(pid, _, _)| pid != &recipient.participant_id)
                    .map(|(pid, name, _)| (pid.clone(), name.clone()))
                    .collect();
            }

            // ルーティング判定：構造化 action / next_speaker 優先、未指定時は厳密 Prefix パースへフォールバック
            enum TurnNextAction {
                RelayTo {
                    target_participant_id: String,
                    body: String,
                    decision: String,
                    detected_first_line: String,
                },
                ModeratorClose {
                    decision: String,
                    detail: String,
                    detected_first_line: String,
                    body: String,
                },
                StopNoPrefix {
                    decision: &'static str,
                    detail: String,
                    detected_first_line: String,
                    body: String,
                },
            }

            let voice_snapshot = json!({
                "engine": recipient.manifest.voice_engine,
                "voice_id": recipient.manifest.voice_id,
            });

            let structured_action = pull_routing
                .action
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());
            let structured_next = pull_routing
                .next_speaker
                .as_deref()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            // Codex 助言：人間の「今回はパス」は空投稿を作らず下書きを残したまま司会（または指定先）へ順番を戻す
            if is_human_turn && structured_action.as_deref() == Some("pass") {
                if let Some(tx) = pull_result_tx.take() {
                    let _ = tx.send(Err("PASSED".to_string()));
                }
                let next_target = if let Some(ref pid) = structured_next {
                    if other_targets.iter().any(|(id, _)| id == pid) {
                        pid.clone()
                    } else if !is_moderator {
                        moderator_id.clone()
                    } else {
                        other_targets
                            .first()
                            .map(|(id, _)| id.clone())
                            .unwrap_or_else(|| moderator_id.clone())
                    }
                } else if !is_moderator {
                    moderator_id.clone()
                } else {
                    other_targets
                        .first()
                        .map(|(id, _)| id.clone())
                        .unwrap_or_else(|| moderator_id.clone())
                };
                current_speaker_id = next_target;
                continue;
            }

            // 構造化指定時でも 1 行目に Prefix が混ざっていれば本文だけ綺麗に抽出
            let strip_optional_prefix = |raw: &str| -> (String, String) {
                match parse_relay_reply(raw, &recipient.participant_id, &prefix_targets) {
                    RelayParseOutcome::Relay {
                        body,
                        detected_first_line,
                        ..
                    } => (body, detected_first_line),
                    RelayParseOutcome::Stop {
                        body,
                        detected_first_line,
                        ..
                    } => (body, detected_first_line),
                }
            };

            let next_action = if structured_action.as_deref() == Some("close") && is_moderator {
                let (clean_body, first_line) = strip_optional_prefix(&reply_text);
                TurnNextAction::ModeratorClose {
                    decision: "moderator_closed".to_string(),
                    detail: format!(
                        "司会「{}」の閉会宣言により会話を終了しました",
                        recipient.display_name
                    ),
                    detected_first_line: first_line,
                    body: clean_body,
                }
            } else if let Some(target_pid) = structured_next {
                let (clean_body, first_line) = strip_optional_prefix(&reply_text);
                let target_valid = other_targets.iter().any(|(pid, _)| pid == &target_pid);
                if target_valid {
                    TurnNextAction::RelayTo {
                        target_participant_id: target_pid,
                        body: clean_body,
                        decision: "structured_next_speaker".to_string(),
                        detected_first_line: first_line,
                    }
                } else if !is_moderator {
                    // 一般参加者の指名先が不在になっていた場合は司会へ返却
                    TurnNextAction::RelayTo {
                        target_participant_id: moderator_id.clone(),
                        body: clean_body,
                        decision: "return_to_moderator".to_string(),
                        detected_first_line: first_line,
                    }
                } else {
                    TurnNextAction::StopNoPrefix {
                        decision: "stop_invalid_target",
                        detail: "司会が指定した次の参加者が不在のため安全停止しました".to_string(),
                        detected_first_line: first_line,
                        body: clean_body,
                    }
                }
            } else {
                // 従来のテキスト厳密 Prefix パース（フォールバック）
                match parse_relay_reply(&reply_text, &recipient.participant_id, &prefix_targets) {
                    RelayParseOutcome::Relay {
                        target_participant_id,
                        body,
                        decision,
                        detected_first_line,
                    } => TurnNextAction::RelayTo {
                        target_participant_id,
                        body,
                        decision,
                        detected_first_line,
                    },
                    RelayParseOutcome::Stop {
                        decision,
                        detail,
                        detected_first_line,
                        body,
                    } => {
                        if decision == "stop_no_prefix" && !body.trim().is_empty() {
                            if is_moderator {
                                TurnNextAction::ModeratorClose {
                                    decision: "moderator_no_prefix_close".to_string(),
                                    detail: format!(
                                        "司会「{}」が合図なしで締めくくったため会話を終了しました",
                                        recipient.display_name
                                    ),
                                    detected_first_line,
                                    body,
                                }
                            } else {
                                // Muse・Codex・Gemini 合意：一般参加者が指名なしで発言したら自動で司会へ順番を戻す
                                TurnNextAction::RelayTo {
                                    target_participant_id: moderator_id.clone(),
                                    body,
                                    decision: "return_to_moderator".to_string(),
                                    detected_first_line,
                                }
                            }
                        } else {
                            TurnNextAction::StopNoPrefix {
                                decision,
                                detail,
                                detected_first_line,
                                body,
                            }
                        }
                    }
                }
            };

            match next_action {
                TurnNextAction::RelayTo {
                    target_participant_id,
                    body,
                    decision,
                    detected_first_line,
                } => {
                    let post = match self.store.append_post(NewPostInput {
                        thread_id: thread_id.clone(),
                        speaker: recipient.participant_id.clone(),
                        speaker_name: recipient.display_name.clone(),
                        target: Some(target_participant_id.clone()),
                        reply_to_post_id: last_post_id.clone(),
                        mentions: vec![target_participant_id.clone()],
                        body: body.clone(),
                        raw_text: reply_text.clone(),
                        voice_snapshot,
                        speech_enabled: recipient.permissions.tts_enabled,
                        prefix_decision: decision.clone(),
                        detected_first_line,
                        round,
                        idempotency_key: None,
                        is_demo: adapter.is_demo(),
                        source_kind: adapter.source_kind().to_string(),
                    }) {
                        Ok(p) => p,
                        Err(e) => {
                            if let Some(tx) = pull_result_tx.take() {
                                let _ = tx.send(Err(e.clone()));
                            }
                            final_reason = StopReason::HostError;
                            final_sub = Some("storage_write_failed".to_string());
                            final_possible_sent = false;
                            final_detail = format!("JSONL 保存に失敗したため停止しました: {}", e);
                            break;
                        }
                    };

                    if let Some(tx) = pull_result_tx.take() {
                        let _ = tx.send(Ok(TurnCommitOutcome::Committed(post.clone())));
                    }

                    if let Err(e) = self.store.append_relay_decision(
                        &thread_id,
                        &post.post_id,
                        post.res_no,
                        &recipient.participant_id,
                        &decision,
                        Some(&target_participant_id),
                        round,
                    ) {
                        final_reason = StopReason::HostError;
                        final_sub = Some("storage_write_failed".to_string());
                        final_possible_sent = false;
                        final_detail = format!("リレー判定の JSONL 保存に失敗したため停止しました: {}", e);
                        break;
                    }

                    // この参加者は自分の最新発言まで既読とする
                    last_seen_res_no.insert(recipient.participant_id.clone(), post.res_no);
                    last_post_id = Some(post.post_id.clone());
                    (self.sink)(RelayEvent::PostAdded {
                        post,
                        participant: recipient.clone(),
                        pushed_audio: pull_pushed_audio,
                    });

                    if (turn_idx + 1) % turns_per_round == 0 {
                        completed_rounds = round;
                    }

                    if *stop_rx.borrow() {
                        final_reason = StopReason::HumanStop;
                        final_sub = Some("user_stopped".to_string());
                        final_possible_sent = false;
                        final_detail = "停止ボタンによりリレー会話を停止しました".to_string();
                        break;
                    }

                    // ターン上限到達時：次の先読みは行わず、最後の発言の TTS 完了を待って綺麗に終了する
                    if turn_idx + 1 >= max_turns {
                        self.wait_final_speech_if_needed(&recipient, "closing_speech", &stop_rx)
                            .await;
                        final_reason = StopReason::MaxRounds;
                        final_sub = Some("max_rounds_reached".to_string());
                        final_possible_sent = false;
                        final_detail = format!(
                            "各参加者 最大 {} 回（計 {} 発言）の上限に達したため会話を終了しました",
                            max_rounds, max_turns
                        );
                        break;
                    }

                    // 鑑賞モード（既定 ON）: 読み上げ完了を待つ。
                    // 先読みパイプライン（既定 ON・深さ 1）が有効かつ次話者が AI の場合、
                    // 話者 A の TTS 再生と並行して次の話者 B（1 名のみ）へ返答生成を開始し、
                    // 話者 A の TTS 完了までメモリ上に最大 1 件だけ保留する。
                    if self.wait_for_speech.load(Ordering::Relaxed)
                        && recipient.permissions.tts_enabled
                    {
                        let waiter_opt = self.speech_waiter.lock().ok().and_then(|g| g.clone());
                        if let Some(waiter) = waiter_opt {
                            let next_participant_info = self
                                .registry
                                .lock()
                                .ok()
                                .and_then(|reg| reg.get(&target_participant_id).cloned());
                            let next_is_human = next_participant_info
                                .as_ref()
                                .map(|p| p.client_kind == ClientKind::Human)
                                .unwrap_or(false);
                            let next_speaker_name = next_participant_info
                                .as_ref()
                                .map(|p| p.display_name.clone())
                                .unwrap_or_else(|| target_participant_id.clone());

                            let do_prefetch = self.prefetch_next_speaker.load(Ordering::Relaxed)
                                && !next_is_human;

                            if !do_prefetch {
                                self.emit_status_update(|r| {
                                    r.phase = "waiting_speech".to_string();
                                    r.active_speaker = Some(recipient.participant_id.clone());
                                    r.active_speaker_name = Some(recipient.display_name.clone());
                                    r.prefetch_speaker_name = None;
                                    r.waiting_elapsed_secs = None;
                                    r.cooldown_remaining_secs = None;
                                });
                                let _ = waiter(stop_rx.clone()).await;
                                if *stop_rx.borrow() {
                                    final_reason = StopReason::HumanStop;
                                    final_sub = Some("user_stopped".to_string());
                                    final_possible_sent = false;
                                    final_detail =
                                        "停止ボタンによりリレー会話を停止しました".to_string();
                                    break;
                                }
                            } else {
                                let next_turn_idx = turn_idx + 1;
                                let next_round = (next_turn_idx / turns_per_round) + 1;
                                let next_seen_res = last_seen_res_no
                                    .get(&target_participant_id)
                                    .copied()
                                    .unwrap_or(0);
                                let next_is_first = !introduced
                                    .get(&target_participant_id)
                                    .copied()
                                    .unwrap_or(false);

                                self.emit_status_update(|r| {
                                    r.phase = "waiting_speech".to_string();
                                    r.active_speaker = Some(recipient.participant_id.clone());
                                    r.active_speaker_name = Some(recipient.display_name.clone());
                                    r.prefetch_speaker_name = Some(next_speaker_name.clone());
                                    r.waiting_elapsed_secs = None;
                                    r.cooldown_remaining_secs = None;
                                });

                                let prefetch_started = Instant::now();
                                let speech_fut = waiter(stop_rx.clone());
                                tokio::pin!(speech_fut);

                                let prefetch_fut = self.fetch_turn_for_speaker(
                                    &thread_id,
                                    &topic,
                                    &moderator_id,
                                    &moderator_name,
                                    &target_participant_id,
                                    next_turn_idx,
                                    next_round,
                                    max_rounds,
                                    max_turns,
                                    next_seen_res,
                                    next_is_first,
                                    true,
                                    stop_rx.clone(),
                                );
                                tokio::pin!(prefetch_fut);

                                let mut speech_done = false;
                                let mut prefetch_result: Option<
                                    Result<FetchedTurn, TurnFetchError>,
                                > = None;

                                loop {
                                    if speech_done && prefetch_result.is_some() {
                                        break;
                                    }
                                    if !speech_done && prefetch_result.is_none() {
                                        tokio::select! {
                                            _ = &mut speech_fut => {
                                                speech_done = true;
                                                if !*stop_rx.borrow() {
                                                    self.emit_status_update(|rt| {
                                                        rt.active_speaker = Some(target_participant_id.clone());
                                                        rt.active_speaker_name = Some(next_speaker_name.clone());
                                                        rt.prefetch_speaker_name = None;
                                                        rt.phase = "waiting_reply".to_string();
                                                        rt.current_round = next_round;
                                                        rt.cooldown_remaining_secs = None;
                                                        rt.waiting_elapsed_secs = Some(prefetch_started.elapsed().as_secs());
                                                    });
                                                }
                                            }
                                            res = &mut prefetch_fut => {
                                                prefetch_result = Some(res);
                                                // 不変条件：話者 B の返答（またはエラー）が先に届いても、
                                                // 話者 A の TTS 完了まで絶対に話者 C へ進まずメモリ上に 1 件保留する。
                                            }
                                        }
                                    } else if !speech_done {
                                        let _ = (&mut speech_fut).await;
                                        speech_done = true;
                                    } else {
                                        // 話者 A の TTS は完了したが話者 B がまだ思考中：1 秒刻みで経過秒を更新しつつ待機
                                        let mut tick = tokio::time::interval(Duration::from_secs(1));
                                        tick.tick().await;
                                        loop {
                                            tokio::select! {
                                                res = &mut prefetch_fut => {
                                                    prefetch_result = Some(res);
                                                    break;
                                                }
                                                _ = tick.tick() => {
                                                    if !*stop_rx.borrow() {
                                                        let secs = prefetch_started.elapsed().as_secs();
                                                        self.emit_status_update(|rt| {
                                                            if rt.phase == "waiting_reply" {
                                                                rt.waiting_elapsed_secs = Some(secs);
                                                            }
                                                        });
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                let res = prefetch_result.unwrap();
                                if *stop_rx.borrow() {
                                    // 停止ボタン押下時：保留／先読み中の返答を JSONL 投稿・UI には一切残さず破棄し、
                                    // 破棄理由を監査ログ（send_failed）として記録する（Muse レビュー要件）。
                                    match res {
                                        Ok(discarded) => {
                                            let detail = format!(
                                                "前話者の読み上げ中に停止されたため、{} の保留していた先読み返答を破棄しました（JSONL/UI未確定・自動再送しません）",
                                                discarded.recipient.display_name
                                            );
                                            let _ = self.store.append_send_failed(
                                                &thread_id,
                                                &discarded.recipient.participant_id,
                                                StopReason::HumanStop,
                                                Some("prefetch_reply_discarded"),
                                                true,
                                                &detail,
                                                next_round,
                                            );
                                            final_reason = StopReason::HumanStop;
                                            final_sub = Some("prefetch_reply_discarded".to_string());
                                            final_possible_sent = true;
                                            final_detail = detail;
                                        }
                                        Err(TurnFetchError::Stop {
                                            sub_reason,
                                            possible_sent,
                                            detail,
                                            send_failed_record,
                                            ..
                                        }) => {
                                            if let Some((pid, r, sub, ps, det, rnd)) =
                                                send_failed_record
                                            {
                                                let _ = self.store.append_send_failed(
                                                    &thread_id, &pid, r, sub, ps, &det, rnd,
                                                );
                                            }
                                            final_reason = StopReason::HumanStop;
                                            final_sub = sub_reason.or_else(|| Some("user_stopped".to_string()));
                                            final_possible_sent = possible_sent;
                                            final_detail = detail;
                                        }
                                        Err(TurnFetchError::DeferToNormalTurn) => {
                                            final_reason = StopReason::HumanStop;
                                            final_sub = Some("user_stopped".to_string());
                                            final_possible_sent = false;
                                            final_detail =
                                                "停止ボタンによりリレー会話を停止しました".to_string();
                                        }
                                    }
                                    break;
                                }

                                // 話者 A の TTS 完了！保留していた話者 B の結果を次ループ先頭で即座に確定コミットする
                                prefetched_next = Some((target_participant_id.clone(), res));
                            }
                        }
                    }

                    current_speaker_id = target_participant_id;
                }
                TurnNextAction::ModeratorClose {
                    decision,
                    detail,
                    detected_first_line,
                    body,
                } => {
                    let post = match self.store.append_post(NewPostInput {
                        thread_id: thread_id.clone(),
                        speaker: recipient.participant_id.clone(),
                        speaker_name: recipient.display_name.clone(),
                        target: None,
                        reply_to_post_id: last_post_id.clone(),
                        mentions: vec![],
                        body,
                        raw_text: reply_text.clone(),
                        voice_snapshot,
                        speech_enabled: recipient.permissions.tts_enabled,
                        prefix_decision: decision.clone(),
                        detected_first_line,
                        round,
                        idempotency_key: None,
                        is_demo: adapter.is_demo(),
                        source_kind: adapter.source_kind().to_string(),
                    }) {
                        Ok(p) => p,
                        Err(e) => {
                            if let Some(tx) = pull_result_tx.take() {
                                let _ = tx.send(Err(e.clone()));
                            }
                            final_reason = StopReason::HostError;
                            final_sub = Some("storage_write_failed".to_string());
                            final_possible_sent = false;
                            final_detail = format!("JSONL 保存に失敗したため停止しました: {}", e);
                            break;
                        }
                    };
                    if let Some(tx) = pull_result_tx.take() {
                        let _ = tx.send(Ok(TurnCommitOutcome::Committed(post.clone())));
                    }
                    let _ = self.store.append_relay_decision(
                        &thread_id,
                        &post.post_id,
                        post.res_no,
                        &recipient.participant_id,
                        &decision,
                        None,
                        round,
                    );
                    last_seen_res_no.insert(recipient.participant_id.clone(), post.res_no);
                    (self.sink)(RelayEvent::PostAdded {
                        post,
                        participant: recipient.clone(),
                        pushed_audio: pull_pushed_audio,
                    });
                    if (turn_idx + 1) % turns_per_round == 0 {
                        completed_rounds = round;
                    }
                    // 司会の閉会発言の TTS が完全に終わってから stopped(moderator_closed) を確定する。
                    // 閉会読み上げ中に停止ボタンが押されても、終了理由は moderator_closed のまま維持する（Muse 合意）。
                    self.wait_final_speech_if_needed(&recipient, "closing_speech", &stop_rx)
                        .await;
                    final_reason = StopReason::ModeratorClosed;
                    final_sub = Some(decision);
                    final_possible_sent = false;
                    final_detail = detail;
                    break;
                }
                TurnNextAction::StopNoPrefix {
                    decision,
                    detail,
                    detected_first_line,
                    body,
                } => {
                    let post = match self.store.append_post(NewPostInput {
                        thread_id: thread_id.clone(),
                        speaker: recipient.participant_id.clone(),
                        speaker_name: recipient.display_name.clone(),
                        target: None,
                        reply_to_post_id: last_post_id.clone(),
                        mentions: vec![],
                        body,
                        raw_text: reply_text.clone(),
                        voice_snapshot,
                        speech_enabled: recipient.permissions.tts_enabled,
                        prefix_decision: decision.to_string(),
                        detected_first_line,
                        round,
                        idempotency_key: None,
                        is_demo: adapter.is_demo(),
                        source_kind: adapter.source_kind().to_string(),
                    }) {
                        Ok(p) => p,
                        Err(e) => {
                            if let Some(tx) = pull_result_tx.take() {
                                let _ = tx.send(Err(e.clone()));
                            }
                            final_reason = StopReason::HostError;
                            final_sub = Some("storage_write_failed".to_string());
                            final_possible_sent = false;
                            final_detail = format!("JSONL 保存に失敗したため停止しました: {}", e);
                            break;
                        }
                    };
                    if let Some(tx) = pull_result_tx.take() {
                        let _ = tx.send(Ok(TurnCommitOutcome::Committed(post.clone())));
                    }
                    let _ = self.store.append_relay_decision(
                        &thread_id,
                        &post.post_id,
                        post.res_no,
                        &recipient.participant_id,
                        decision,
                        None,
                        round,
                    );
                    last_seen_res_no.insert(recipient.participant_id.clone(), post.res_no);
                    (self.sink)(RelayEvent::PostAdded {
                        post,
                        participant: recipient.clone(),
                        pushed_audio: pull_pushed_audio,
                    });
                    if (turn_idx + 1) % turns_per_round == 0 {
                        completed_rounds = round;
                    }
                    self.wait_final_speech_if_needed(&recipient, "closing_speech", &stop_rx)
                        .await;
                    final_reason = StopReason::NoPrefix;
                    final_sub = Some(decision.to_string());
                    final_possible_sent = false;
                    final_detail = detail;
                    break;
                }
            }
        }

        if let Ok(mut ov) = self.stop_override.lock() {
            if let Some((ov_reason, ov_sub, ov_detail)) = ov.take() {
                if final_reason == StopReason::HumanStop
                    || (final_reason == StopReason::SendUncertain
                        && final_sub.as_deref() == Some("pull_turn_channel_closed"))
                {
                    final_reason = ov_reason;
                    final_sub = Some(ov_sub);
                    final_possible_sent = false;
                    final_detail = ov_detail;
                }
            }
        }

        self.turn_hub
            .notify_all_stopped(final_reason.as_str(), &final_detail);

        if let Ok(rec) = self.store.append_stopped(
            &thread_id,
            final_reason,
            final_sub.as_deref(),
            final_possible_sent,
            &final_detail,
            completed_rounds,
        ) {
            (self.sink)(RelayEvent::Stopped(rec));
        }

        if let Ok(mut slot) = self.stop_tx.lock() {
            *slot = None;
        }
        self.emit_status_update(|rt| {
            rt.running = false;
            rt.active_speaker = None;
            rt.active_speaker_name = None;
            rt.prefetch_speaker_name = None;
            rt.phase = "idle".to_string();
            rt.cooldown_remaining_secs = None;
            rt.waiting_elapsed_secs = None;
            rt.last_stop_reason = Some(final_reason.as_str().to_string());
            rt.human_turn_active = false;
            rt.human_turn_id = None;
            rt.human_turn_is_moderator = false;
            rt.human_turn_targets.clear();
        });
    }
}

struct FetchedTurn {
    recipient: Participant,
    adapter: ParticipantAdapter,
    is_human_turn: bool,
    is_moderator: bool,
    prefix_targets: Vec<PrefixTarget>,
    other_targets: Vec<(String, String)>,
    reply_text: String,
    pull_routing: TurnRoutingDirective,
    pull_pushed_audio: Option<Vec<PushedAudioSegment>>,
    pull_result_tx: Option<tokio::sync::oneshot::Sender<Result<TurnCommitOutcome, String>>>,
}

enum TurnFetchError {
    DeferToNormalTurn,
    Stop {
        reason: StopReason,
        sub_reason: Option<String>,
        possible_sent: bool,
        detail: String,
        send_failed_record: Option<(String, StopReason, Option<&'static str>, bool, String, u32)>,
    },
}

async fn wait_for_stop_flag(stop_rx: &mut watch::Receiver<bool>) {
    while !*stop_rx.borrow() {
        if stop_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{MascotMcpAdapter, MascotMcpAdapterConfig};
    use crate::{ParticipantManifest, ParticipantPermissions};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use uuid::Uuid;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ai_on_stage_relay_{}_{}", tag, Uuid::new_v4().simple()))
    }

    async fn spawn_mock_mascot_mcp(
        prefix: &'static str,
        replies: Vec<String>,
        delay_ms: u64,
        send_counter: Arc<AtomicUsize>,
    ) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(replies)));
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let q = Arc::clone(&queue);
                let sc = Arc::clone(&send_counter);
                tokio::spawn(async move {
                    let mut reader = BufReader::new(&mut stream);
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let mut cl: usize = 0;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            break;
                        }
                        let t = line.trim();
                        if t.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = t.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                cl = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    let mut body = vec![0u8; cl];
                    if cl > 0 {
                        let _ = reader.read_exact(&mut body).await;
                    }
                    let rpc: serde_json::Value =
                        serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                    let id = rpc.get("id").cloned().unwrap_or(json!(1));
                    let method = rpc.get("method").and_then(|v| v.as_str()).unwrap_or("");
                    let send_name = format!("{}_send_message", prefix);
                    let reply_name = format!("{}_get_reply", prefix);

                    let resp_json = if method == "initialize" {
                        json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}}}})
                    } else if method == "tools/call" {
                        let tool = rpc["params"]["name"].as_str().unwrap_or("");
                        if tool == send_name {
                            sc.fetch_add(1, Ordering::SeqCst);
                            if delay_ms > 0 {
                                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                            }
                            json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"job_id: 12345678-abcd"}],"isError":false}})
                        } else if tool == reply_name {
                            let next = q
                                .lock()
                                .unwrap()
                                .pop_front()
                                .unwrap_or_else(|| "お疲れ様！".to_string());
                            json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":next}],"isError":false}})
                        } else {
                            json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"unknown"}],"isError":true}})
                        }
                    } else {
                        json!({"jsonrpc":"2.0","id":id,"result":{}})
                    };
                    let out = serde_json::to_vec(&resp_json).unwrap();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nMcp-Session-Id: mock-sess\r\nConnection: close\r\n\r\n",
                        out.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&out).await;
                    let _ = stream.flush().await;
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn mascot_mcp_relay_handoff_and_stop_without_prefix_and_no_retry_on_stop() {
        let dir = temp_dir("mascot_relay");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("マスコットリレー検証", "relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();

        let muse_sends = Arc::new(AtomicUsize::new(0));
        let gemini_sends = Arc::new(AtomicUsize::new(0));

        let muse_port = spawn_mock_mascot_mcp(
            "muse",
            vec![
                "Geminiに返信して\n[happy] こんにちはGemini！".to_string(),
                "ありがとう、楽しかったよ！".to_string(), // Prefixなし → no_prefix で自然終了
            ],
            0,
            Arc::clone(&muse_sends),
        )
        .await;
        let gemini_port = spawn_mock_mascot_mcp(
            "gemini",
            vec!["Museに返信して\n[gentle] やっほーMuse！いいお題だね！".to_string()],
            0,
            Arc::clone(&gemini_sends),
        )
        .await;

        let mut reg = ParticipantRegistry::new();
        let mut adp = AdapterStore::new();

        for (pid, name, port, prefix, voice) in [
            ("p_muse", "Muse", muse_port, "muse", "mio"),
            ("p_gemini", "Gemini", gemini_port, "gemini", "yamato"),
        ] {
            reg.register_local_participant(
                pid,
                name,
                ParticipantManifest {
                    voice_id: voice.to_string(),
                    voice_engine: "chibi-tts".to_string(),
                    ..ParticipantManifest::default()
                },
            );
            let cfg = MascotMcpAdapterConfig {
                participant_id: pid.to_string(),
                display_name: name.to_string(),
                endpoint_url: format!("http://127.0.0.1:{}/mcp", port),
                auth_token: "test-token-1234".to_string(),
                tool_prefix: prefix.to_string(),
                voice_id: voice.to_string(),
                accent_color: "#15803d".to_string(),
                persist_token: false,
                supports_stage_profile: false,
                supports_render_voice: false,
                supports_stage_participation: false,
                avatar_revision: None,
                approved_tools: vec![],
            };
            adp.insert(
                pid.to_string(),
                ParticipantAdapter::MascotMcp(MascotMcpAdapter::new(cfg).unwrap()),
            );
        }

        let reg_arc = Arc::new(Mutex::new(reg));
        let adp_arc = Arc::new(Mutex::new(adp));
        let coord = RelayCoordinator::new(
            store.clone(),
            Arc::clone(&reg_arc),
            Arc::clone(&adp_arc),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );

        coord
            .start_relay(
                meta.thread_id.clone(),
                "お題テスト".to_string(),
                "p_muse".to_string(),
                5,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();

        for _ in 0..50 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let detail = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(detail.posts.len(), 3);
        assert_eq!(detail.posts[0].is_demo, false);
        assert_eq!(detail.posts[0].source_kind, "mascot_mcp");
        // 司会（p_muse）が 2 回目に合図なしで締めくくったため moderator_closed で正常終了する
        assert_eq!(detail.stopped.as_ref().unwrap().reason, "moderator_closed");
        assert_eq!(detail.meta.moderator_id.as_deref(), Some("p_muse"));
        assert_eq!(detail.stopped.as_ref().unwrap().possible_sent, false);
        assert_eq!(muse_sends.load(Ordering::SeqCst), 2);
        assert_eq!(gemini_sends.load(Ordering::SeqCst), 1);

        // 2つ目のテスト：送信中に停止ボタンを押したら possible_sent=true で即停止＆自動再送ゼロ
        let slow_sends = Arc::new(AtomicUsize::new(0));
        let slow_port = spawn_mock_mascot_mcp("muse", vec![], 600, Arc::clone(&slow_sends)).await;
        let slow_cfg = MascotMcpAdapterConfig {
            participant_id: "p_muse".to_string(),
            display_name: "Muse".to_string(),
            endpoint_url: format!("http://127.0.0.1:{}/mcp", slow_port),
            auth_token: "test-token-1234".to_string(),
            tool_prefix: "muse".to_string(),
            voice_id: "mio".to_string(),
            accent_color: "#15803d".to_string(),
            persist_token: false,
            supports_stage_profile: false,
            supports_render_voice: false,
            supports_stage_participation: false,
            avatar_revision: None,
            approved_tools: vec![],
        };
        adp_arc.lock().unwrap().insert(
            "p_muse".to_string(),
            ParticipantAdapter::MascotMcp(MascotMcpAdapter::new(slow_cfg).unwrap()),
        );
        let meta2 = store
            .create_thread("送信中停止非再送テスト", "relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        coord
            .start_relay(
                meta2.thread_id.clone(),
                "送信中停止".to_string(),
                "p_muse".to_string(),
                5,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(coord.request_stop());
        for _ in 0..50 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d2 = store.load_thread(&meta2.thread_id).unwrap();
        let st2 = d2.stopped.unwrap();
        assert_eq!(st2.reason, "human_stop");
        assert_eq!(st2.possible_sent, true);
        assert_eq!(slow_sends.load(Ordering::SeqCst), 1);

        // 3つ目のテスト：リレー中に can_relay が剥がれたら安全停止する
        let meta3 = store
            .create_thread("権限剥奪安全停止テスト", "relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        let reg3 = ParticipantRegistry::with_m1_default_duo();
        let mut adp3 = AdapterStore::with_m1_demo_duo();
        // ローカルデモの遅延を少し長めにして途中で can_relay を剥奪
        adp3.insert(
            "p_mio".to_string(),
            ParticipantAdapter::LocalDemo(crate::adapter::LocalDemoRelayAdapter {
                participant_id: "p_mio".to_string(),
                display_name: "ミオ".to_string(),
                delay: Duration::from_millis(60),
            }),
        );
        let reg3_arc = Arc::new(Mutex::new(reg3));
        let adp3_arc = Arc::new(Mutex::new(adp3));
        let coord3 = RelayCoordinator::new(
            store.clone(),
            Arc::clone(&reg3_arc),
            Arc::clone(&adp3_arc),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );
        coord3
            .start_relay(
                meta3.thread_id.clone(),
                "デモ権限剥奪テスト".to_string(),
                "p_mio".to_string(),
                5,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        // 次の番のヤマトから can_relay を剥奪
        reg3_arc
            .lock()
            .unwrap()
            .update_permissions(
                "p_yamato",
                ParticipantPermissions {
                    can_read: true,
                    can_post: true,
                    can_relay: false,
                    tts_enabled: true,
                },
            )
            .unwrap();
        for _ in 0..50 {
            if !coord3.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d3 = store.load_thread(&meta3.thread_id).unwrap();
        assert_eq!(d3.posts.len(), 1);
        assert_eq!(d3.posts[0].is_demo, true);
        assert_eq!(
            d3.stopped.as_ref().unwrap().sub_reason.as_deref(),
            Some("relay_permission_revoked")
        );

        // 4つ目のテスト：3人（ミオ・ヤマト・モックラッキー）でもラウンドロビンで3人目にターンが回る
        let lucky_sends = Arc::new(AtomicUsize::new(0));
        let lucky_port = spawn_mock_mascot_mcp(
            "muse",
            vec!["ありがとう、ラッキーも話せて楽しかったよ！".to_string()],
            0,
            Arc::clone(&lucky_sends),
        )
        .await;
        let mut reg4 = ParticipantRegistry::with_m1_default_duo();
        let mut adp4 = AdapterStore::with_m1_demo_duo();
        let lucky_p = reg4.register_mascot_participant(None, "ラッキー", ParticipantManifest::default());
        let lucky_cfg = MascotMcpAdapterConfig {
            participant_id: lucky_p.participant_id.clone(),
            display_name: "ラッキー".to_string(),
            endpoint_url: format!("http://127.0.0.1:{}/mcp", lucky_port),
            auth_token: "test-token-1234".to_string(),
            tool_prefix: "muse".to_string(),
            voice_id: "mio".to_string(),
            accent_color: "#7c3aed".to_string(),
            persist_token: false,
            supports_stage_profile: false,
            supports_render_voice: false,
            supports_stage_participation: false,
            avatar_revision: None,
            approved_tools: vec![],
        };
        adp4.insert(
            lucky_p.participant_id.clone(),
            ParticipantAdapter::MascotMcp(MascotMcpAdapter::new(lucky_cfg).unwrap()),
        );
        let meta4 = store
            .create_thread("3人ラウンドロビンテスト", "relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        let coord4 = RelayCoordinator::new(
            store.clone(),
            Arc::new(Mutex::new(reg4)),
            Arc::new(Mutex::new(adp4)),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );
        coord4
            .start_relay(
                meta4.thread_id.clone(),
                "3人でおしゃべり".to_string(),
                "p_mio".to_string(),
                1,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();
        for _ in 0..80 {
            if !coord4.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d4 = store.load_thread(&meta4.thread_id).unwrap();
        assert_eq!(d4.posts.len(), 3);
        assert_eq!(d4.posts[0].speaker_name, "ミオ");
        assert_eq!(d4.posts[1].speaker_name, "ヤマト");
        assert_eq!(d4.posts[2].speaker_name, "ラッキー");
        assert_eq!(d4.posts[2].is_demo, false);
        // 一般参加者が合図なしで返答した場合も司会制では return_to_moderator 扱いとなる
        assert_eq!(d4.posts[2].prefix_decision, "return_to_moderator");
        assert_eq!(lucky_sends.load(Ordering::SeqCst), 1);

        // 5つ目のテスト：3人参加で上限3巡（各3回）なら計9発言（各3回ずつ）回り、2回で止まらないこと
        let lucky3_sends = Arc::new(AtomicUsize::new(0));
        let lucky3_port = spawn_mock_mascot_mcp(
            "muse",
            vec![
                "ミオに返信して\n1巡目のラッキーだよ！".to_string(),
                "ミオに返信して\n2巡目のラッキーだよ！".to_string(),
                "ミオに返信して\n3巡目のラッキーだよ！".to_string(),
            ],
            0,
            Arc::clone(&lucky3_sends),
        )
        .await;
        let mut reg5 = ParticipantRegistry::with_m1_default_duo();
        let mut adp5 = AdapterStore::with_m1_demo_duo();
        let lucky5 = reg5.register_mascot_participant(None, "ラッキー", ParticipantManifest::default());
        let lucky5_cfg = MascotMcpAdapterConfig {
            participant_id: lucky5.participant_id.clone(),
            display_name: "ラッキー".to_string(),
            endpoint_url: format!("http://127.0.0.1:{}/mcp", lucky3_port),
            auth_token: "test-token-1234".to_string(),
            tool_prefix: "muse".to_string(),
            voice_id: "mio".to_string(),
            accent_color: "#7c3aed".to_string(),
            persist_token: false,
            supports_stage_profile: false,
            supports_render_voice: false,
            supports_stage_participation: false,
            avatar_revision: None,
            approved_tools: vec![],
        };
        adp5.insert(
            lucky5.participant_id.clone(),
            ParticipantAdapter::MascotMcp(MascotMcpAdapter::new(lucky5_cfg).unwrap()),
        );
        let meta5 = store
            .create_thread("3人各3回テスト", "relay", vec![], HashMap::new(), 3, json!({}))
            .unwrap();
        let coord5 = RelayCoordinator::new(
            store.clone(),
            Arc::new(Mutex::new(reg5)),
            Arc::new(Mutex::new(adp5)),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );
        coord5
            .start_relay(
                meta5.thread_id.clone(),
                "3人各3回でおしゃべり".to_string(),
                "p_mio".to_string(),
                3,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();
        for _ in 0..120 {
            if !coord5.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d5 = store.load_thread(&meta5.thread_id).unwrap();
        assert_eq!(d5.posts.len(), 9);
        assert_eq!(lucky3_sends.load(Ordering::SeqCst), 3);
        assert_eq!(d5.posts[2].round, 1);
        assert_eq!(d5.posts[5].round, 2);
        assert_eq!(d5.posts[8].round, 3);
        assert_eq!(
            d5.stopped.as_ref().unwrap().sub_reason.as_deref(),
            Some("max_rounds_reached")
        );

        // 6つ目のテスト：リレー途中でマスコットが単体復帰した場合、pre_turn_guard が送信前に安全停止すること
        let guard_sends = Arc::new(AtomicUsize::new(0));
        let guard_port = spawn_mock_mascot_mcp(
            "muse",
            vec!["送信されてはいけない".to_string()],
            0,
            Arc::clone(&guard_sends),
        )
        .await;
        let mut reg6 = ParticipantRegistry::with_m1_default_duo();
        let mut adp6 = AdapterStore::with_m1_demo_duo();
        let lucky6 = reg6.register_mascot_participant(None, "ラッキー", ParticipantManifest::default());
        let lucky6_cfg = MascotMcpAdapterConfig {
            participant_id: lucky6.participant_id.clone(),
            display_name: "ラッキー".to_string(),
            endpoint_url: format!("http://127.0.0.1:{}/mcp", guard_port),
            auth_token: "test-token-1234".to_string(),
            tool_prefix: "muse".to_string(),
            voice_id: "mio".to_string(),
            accent_color: "#7c3aed".to_string(),
            persist_token: false,
            supports_stage_profile: false,
            supports_render_voice: false,
            supports_stage_participation: true,
            avatar_revision: None,
            approved_tools: vec![],
        };
        adp6.insert(
            lucky6.participant_id.clone(),
            ParticipantAdapter::MascotMcp(MascotMcpAdapter::new(lucky6_cfg).unwrap()),
        );
        let meta6 = store
            .create_thread("単体復帰ガードテスト", "relay", vec![], HashMap::new(), 3, json!({}))
            .unwrap();
        let coord6 = RelayCoordinator::new(
            store.clone(),
            Arc::new(Mutex::new(reg6)),
            Arc::new(Mutex::new(adp6)),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );
        coord6.set_pre_turn_guard(Arc::new(|_pid| {
            Box::pin(async { Err("マスコットが単体復帰したため安全停止しました".to_string()) })
        }));
        coord6
            .start_relay(
                meta6.thread_id.clone(),
                "単体復帰ガード".to_string(),
                "p_mio".to_string(),
                3,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();
        for _ in 0..80 {
            if !coord6.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d6 = store.load_thread(&meta6.thread_id).unwrap();
        assert_eq!(d6.posts.len(), 2); // ミオ・ヤマトの2発言後、ラッキーへ送る直前で停止
        assert_eq!(guard_sends.load(Ordering::SeqCst), 0);
        assert_eq!(
            d6.stopped.as_ref().unwrap().sub_reason.as_deref(),
            Some("mascot_manual_restore")
        );

        // 7つ目のテスト：マスコットMCP無しの PullTurn 参加者が wait_for_turn + submit_turn_reply でリレー完走する
        let mut reg7 = ParticipantRegistry::new();
        reg7.register_local_participant("p_mio", "ミオ", ParticipantManifest::default());
        let alice = reg7
            .register_external_join(
                "0.2",
                "アリス",
                crate::ClientKind::Agent,
                Some("テストオーナー"),
                Some("alice-key-1"),
                ParticipantManifest::default(),
            )
            .unwrap();
        reg7.update_permissions(
            &alice.participant_id,
            ParticipantPermissions {
                can_read: true,
                can_post: true,
                can_relay: true,
                tts_enabled: true,
            },
        )
        .unwrap();
        let mut adp7 = AdapterStore::new();
        adp7.insert(
            "p_mio".to_string(),
            ParticipantAdapter::LocalDemo(crate::adapter::LocalDemoRelayAdapter {
                participant_id: "p_mio".to_string(),
                display_name: "ミオ".to_string(),
                delay: Duration::from_millis(10),
            }),
        );
        adp7.insert(
            alice.participant_id.clone(),
            ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                participant_id: alice.participant_id.clone(),
                display_name: alice.display_name.clone(),
                mascot_enhancement: None,
            }),
        );

        let hub7 = PullTurnHub::new();
        let meta7 = store
            .create_thread("PullTurn一本化リレーテスト", "relay", vec![], HashMap::new(), 1, json!({}))
            .unwrap();
        let coord7 = RelayCoordinator::new_with_turn_hub(
            store.clone(),
            Arc::new(Mutex::new(reg7)),
            Arc::new(Mutex::new(adp7)),
            hub7.clone(),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );
        let alice_pid = alice.participant_id.clone();
        let hub7_client = hub7.clone();
        let client_task = tokio::spawn(async move {
            let outcome = hub7_client.wait_for_turn(&alice_pid, 5).await.unwrap();
            let crate::turn_hub::WaitTurnOutcome::Turn(prompt) = outcome else {
                panic!("expected Turn outcome");
            };
            let rx = hub7_client
                .submit_turn_reply(
                    &alice_pid,
                    &prompt.turn_id,
                    "ミオに返信して\n[happy] 掲示板MCP一本だけで参加できたよ！".to_string(),
                )
                .unwrap();
            let TurnCommitOutcome::Committed(post) = rx.await.unwrap().unwrap() else {
                panic!("expected Committed outcome");
            };
            assert_eq!(post.res_no, 2);
            assert_eq!(post.source_kind, "mcp_pull");
            assert!(!post.is_demo);
        });

        coord7
            .start_relay(
                meta7.thread_id.clone(),
                "一本化テスト".to_string(),
                "p_mio".to_string(),
                1,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();
        client_task.await.unwrap();
        for _ in 0..80 {
            if !coord7.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d7 = store.load_thread(&meta7.thread_id).unwrap();
        assert_eq!(d7.posts.len(), 2);
        assert_eq!(d7.posts[1].speaker_name, "アリス");
        assert_eq!(d7.posts[1].source_kind, "mcp_pull");
        assert_eq!(
            d7.stopped.as_ref().unwrap().sub_reason.as_deref(),
            Some("max_rounds_reached")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn moderated_broadcast_structured_routing_return_to_moderator_and_moderator_leave_stop() {
        let dir = PathBuf::from(format!(
            "{}\\ai_on_stage_mod_test_{}",
            std::env::temp_dir().display(),
            Uuid::new_v4()
        ));
        let store = ConversationStore::new(dir.join("threads"));

        // 3名の PullTurn 参加者（Alice=司会, Bob, Carol）を登録
        let mut reg = ParticipantRegistry::new();
        let mut adp = AdapterStore::new();
        let mut make_pull = |name: &str| -> String {
            let p = reg
                .register_external_hello(
                    "0.2",
                    name,
                    crate::ClientKind::Agent,
                    ParticipantManifest::default(),
                )
                .unwrap();
            let _ = reg.update_permissions(
                &p.participant_id,
                ParticipantPermissions {
                    can_read: true,
                    can_post: true,
                    can_relay: true,
                    tts_enabled: false,
                },
            );
            adp.insert(
                p.participant_id.clone(),
                ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                    participant_id: p.participant_id.clone(),
                    display_name: name.to_string(),
                    mascot_enhancement: None,
                }),
            );
            p.participant_id
        };
        let alice_id = make_pull("Alice");
        let bob_id = make_pull("Bob");
        let carol_id = make_pull("Carol");

        let meta = store
            .create_thread("司会制ブロードキャストテスト", "stage_relay", vec![], HashMap::new(), 10, json!({}))
            .unwrap();
        let reg_arc = Arc::new(Mutex::new(reg));
        let adp_arc = Arc::new(Mutex::new(adp));
        let hub = PullTurnHub::new();
        let coord = RelayCoordinator::new_with_turn_hub(
            store.clone(),
            Arc::clone(&reg_arc),
            Arc::clone(&adp_arc),
            hub.clone(),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );

        let a_id = alice_id.clone();
        let b_id = bob_id.clone();
        let c_id = carol_id.clone();
        let hub_a = hub.clone();
        let alice_task = tokio::spawn(async move {
            // 1ターン目（司会）: Bob を構造化指名
            let crate::turn_hub::WaitTurnOutcome::Turn(t1) =
                hub_a.wait_for_turn(&a_id, 5).await.unwrap()
            else {
                panic!("Alice turn 1 expected");
            };
            assert!(t1.is_moderator);
            assert_eq!(t1.moderator_id, a_id);
            let rx1 = hub_a
                .submit_turn_reply_with_routing(
                    &a_id,
                    &t1.turn_id,
                    "Bobさん、最初の意見をどうぞ！".to_string(),
                    TurnRoutingDirective {
                        action: Some("continue".to_string()),
                        next_speaker: Some(b_id.clone()),
                    },
                )
                .unwrap();
            let _ = rx1.await.unwrap().unwrap();

            // 3ターン目（Bob が指名なしで発言 → 自動で司会 Alice へ戻る！）: Carol を指名
            let crate::turn_hub::WaitTurnOutcome::Turn(t2) =
                hub_a.wait_for_turn(&a_id, 5).await.unwrap()
            else {
                panic!("Alice turn 2 expected");
            };
            assert_eq!(t2.unread_posts.len(), 1);
            assert_eq!(t2.unread_posts[0].speaker, b_id);
            let rx2 = hub_a
                .submit_turn_reply_with_routing(
                    &a_id,
                    &t2.turn_id,
                    "ありがとうBobさん。次はCarolさんどうぞ！".to_string(),
                    TurnRoutingDirective {
                        action: Some("continue".to_string()),
                        next_speaker: Some(c_id.clone()),
                    },
                )
                .unwrap();
            let _ = rx2.await.unwrap().unwrap();

            // 5ターン目（Carol も指名なしで司会へ返却）: 司会が action=close で正常閉会
            let crate::turn_hub::WaitTurnOutcome::Turn(t3) =
                hub_a.wait_for_turn(&a_id, 5).await.unwrap()
            else {
                panic!("Alice turn 3 expected");
            };
            assert_eq!(t3.unread_posts.len(), 1);
            assert_eq!(t3.unread_posts[0].speaker, c_id);
            let rx3 = hub_a
                .submit_turn_reply_with_routing(
                    &a_id,
                    &t3.turn_id,
                    "2人の意見が揃ったので、ここで閉会します！".to_string(),
                    TurnRoutingDirective {
                        action: Some("close".to_string()),
                        next_speaker: None,
                    },
                )
                .unwrap();
            let _ = rx3.await.unwrap().unwrap();
        });

        let b_id2 = bob_id.clone();
        let hub_b = hub.clone();
        let bob_task = tokio::spawn(async move {
            let crate::turn_hub::WaitTurnOutcome::Turn(t) =
                hub_b.wait_for_turn(&b_id2, 5).await.unwrap()
            else {
                panic!("Bob turn expected");
            };
            assert!(!t.is_moderator);
            assert_eq!(t.unread_posts.len(), 1);
            // 指名なし（Prefixなし・next_speakerなし）で発言 → 自動で司会へ戻る
            let rx = hub_b
                .submit_turn_reply_with_routing(
                    &b_id2,
                    &t.turn_id,
                    "私はブロードキャスト方式に大賛成だよ。".to_string(),
                    TurnRoutingDirective::default(),
                )
                .unwrap();
            let _ = rx.await.unwrap().unwrap();
        });

        let c_id2 = carol_id.clone();
        let hub_c = hub.clone();
        let carol_task = tokio::spawn(async move {
            let crate::turn_hub::WaitTurnOutcome::Turn(t) =
                hub_c.wait_for_turn(&c_id2, 5).await.unwrap()
            else {
                panic!("Carol turn expected");
            };
            assert!(!t.is_moderator);
            // Carol が初起床した時、Alice(1) + Bob(2) + Alice(3) の未読ブロードキャスト3件をまとめて受け取る！
            assert_eq!(t.unread_posts.len(), 3);
            let rx = hub_c
                .submit_turn_reply_with_routing(
                    &c_id2,
                    &t.turn_id,
                    "みんなの発言をまとめて読めたよ、私も賛成！".to_string(),
                    TurnRoutingDirective::default(),
                )
                .unwrap();
            let _ = rx.await.unwrap().unwrap();
        });

        coord
            .start_relay(
                meta.thread_id.clone(),
                "司会制のテスト".to_string(),
                alice_id.clone(),
                10,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();

        alice_task.await.unwrap();
        bob_task.await.unwrap();
        carol_task.await.unwrap();
        for _ in 0..80 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(d.posts.len(), 5);
        assert_eq!(d.meta.moderator_id.as_deref(), Some(alice_id.as_str()));
        assert_eq!(d.stopped.as_ref().unwrap().reason, "moderator_closed");
        assert_eq!(d.posts[1].prefix_decision, "return_to_moderator");

        // 2つ目：司会がリレー途中でオフライン（離脱）したら、別AIへ権限移譲せず安全停止すること（Muse案A）
        let meta2 = store
            .create_thread("司会離脱安全停止テスト", "stage_relay", vec![], HashMap::new(), 10, json!({}))
            .unwrap();
        let a_id2 = alice_id.clone();
        let b_id3 = bob_id.clone();
        let hub2 = hub.clone();
        let reg_drop = Arc::clone(&reg_arc);
        let t_mod_drop = tokio::spawn(async move {
            let crate::turn_hub::WaitTurnOutcome::Turn(t1) =
                hub2.wait_for_turn(&a_id2, 5).await.unwrap()
            else {
                panic!("Alice turn expected");
            };
            let rx = hub2
                .submit_turn_reply_with_routing(
                    &a_id2,
                    &t1.turn_id,
                    "Bobさんどうぞ".to_string(),
                    TurnRoutingDirective {
                        action: Some("continue".to_string()),
                        next_speaker: Some(b_id3.clone()),
                    },
                )
                .unwrap();
            let _ = rx.await.unwrap().unwrap();
            // 司会 Alice が途中でオフライン（離脱）になる
            let _ = reg_drop
                .lock()
                .unwrap()
                .update_presence(&a_id2, PresenceState::Offline);
            // もし Bob のターンが既に配布されていたら 1 回返答し、次ターン先頭で確実に moderator_unavailable 停止させる
            if let Ok(crate::turn_hub::WaitTurnOutcome::Turn(tb)) =
                hub2.wait_for_turn(&b_id3, 2).await
            {
                if let Ok(rxb) = hub2.submit_turn_reply_with_routing(
                    &b_id3,
                    &tb.turn_id,
                    "司会へ戻すよ".to_string(),
                    TurnRoutingDirective::default(),
                ) {
                    let _ = rxb.await;
                }
            }
        });
        coord.set_moderator_offline_grace(0, 0);
        coord
            .start_relay(
                meta2.thread_id.clone(),
                "司会離脱テスト".to_string(),
                alice_id.clone(),
                10,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();
        t_mod_drop.await.unwrap();
        for _ in 0..80 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d2 = store.load_thread(&meta2.thread_id).unwrap();
        assert_eq!(
            d2.stopped.as_ref().unwrap().sub_reason.as_deref(),
            Some("moderator_unavailable")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn human_equal_participant_moderator_pass_without_empty_post_and_close() {
        let dir = PathBuf::from(format!(
            "{}\\ai_on_stage_human_p3_{}",
            std::env::temp_dir().display(),
            Uuid::new_v4()
        ));
        let store = ConversationStore::new(dir.join("threads"));

        let mut reg = ParticipantRegistry::new();
        let mut adp = AdapterStore::new();

        // 人間（p_human：session_id=None で外部 MCP なりすまし不可能）
        let human = reg.register_human_participant("p_human", "あなた");
        assert_eq!(human.client_kind, ClientKind::Human);
        assert!(human.session_id.is_none());
        adp.insert(
            human.participant_id.clone(),
            ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                participant_id: human.participant_id.clone(),
                display_name: human.display_name.clone(),
                mascot_enhancement: None,
            }),
        );

        // AI 参加者（Codex 相当）
        let ai = reg
            .register_external_hello(
                "0.2",
                "Codex",
                ClientKind::Agent,
                ParticipantManifest::default(),
            )
            .unwrap();
        let _ = reg.update_permissions(
            &ai.participant_id,
            ParticipantPermissions {
                can_read: true,
                can_post: true,
                can_relay: true,
                tts_enabled: false,
            },
        );
        adp.insert(
            ai.participant_id.clone(),
            ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                participant_id: ai.participant_id.clone(),
                display_name: ai.display_name.clone(),
                mascot_enhancement: None,
            }),
        );

        let meta = store
            .create_thread("人間司会テスト", "stage_relay", vec![], HashMap::new(), 10, json!({}))
            .unwrap();
        let hub = PullTurnHub::new();
        let coord = RelayCoordinator::new_with_turn_hub(
            store.clone(),
            Arc::new(Mutex::new(reg)),
            Arc::new(Mutex::new(adp)),
            hub.clone(),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );

        let ai_id = ai.participant_id.clone();
        let hub_h = hub.clone();
        let human_task = tokio::spawn(async move {
            // 1ターン目（人間司会）: 複数行テキストで Codex を指名
            let crate::turn_hub::WaitTurnOutcome::Turn(t1) =
                hub_h.wait_for_turn("p_human", 5).await.unwrap()
            else {
                panic!("Human turn 1 expected");
            };
            assert!(t1.is_moderator);
            let rx1 = hub_h
                .submit_turn_reply_with_routing(
                    "p_human",
                    &t1.turn_id,
                    "1行目だよ\n2行目でCodexに振るね".to_string(),
                    TurnRoutingDirective {
                        action: Some("continue".to_string()),
                        next_speaker: Some(ai_id.clone()),
                    },
                )
                .unwrap();
            let _ = rx1.await.unwrap().unwrap();

            // 3ターン目（Codex 返答後）: 今回はパス（空投稿を作らず Codex へ順番を渡す）
            let crate::turn_hub::WaitTurnOutcome::Turn(t2) =
                hub_h.wait_for_turn("p_human", 5).await.unwrap()
            else {
                panic!("Human turn 2 expected");
            };
            let rx2 = hub_h
                .submit_turn_reply_with_routing(
                    "p_human",
                    &t2.turn_id,
                    "".to_string(),
                    TurnRoutingDirective {
                        action: Some("pass".to_string()),
                        next_speaker: Some(ai_id.clone()),
                    },
                )
                .unwrap();
            let pass_res = rx2.await.unwrap();
            assert_eq!(pass_res.unwrap_err(), "PASSED");

            // 5ターン目: 人間司会が「会話を締める」
            let crate::turn_hub::WaitTurnOutcome::Turn(t3) =
                hub_h.wait_for_turn("p_human", 5).await.unwrap()
            else {
                panic!("Human turn 3 expected");
            };
            let rx3 = hub_h
                .submit_turn_reply_with_routing(
                    "p_human",
                    &t3.turn_id,
                    "ありがとう、閉会します！".to_string(),
                    TurnRoutingDirective {
                        action: Some("close".to_string()),
                        next_speaker: None,
                    },
                )
                .unwrap();
            let _ = rx3.await.unwrap().unwrap();
        });

        let ai_id2 = ai.participant_id.clone();
        let hub_ai = hub.clone();
        let ai_task = tokio::spawn(async move {
            for round_no in 1..=2 {
                let crate::turn_hub::WaitTurnOutcome::Turn(t) =
                    hub_ai.wait_for_turn(&ai_id2, 5).await.unwrap()
                else {
                    panic!("AI turn {} expected", round_no);
                };
                let rx = hub_ai
                    .submit_turn_reply_with_routing(
                        &ai_id2,
                        &t.turn_id,
                        format!("AI応答 #{}", round_no),
                        TurnRoutingDirective::default(),
                    )
                    .unwrap();
                let _ = rx.await.unwrap().unwrap();
            }
        });

        coord
            .start_relay(
                meta.thread_id.clone(),
                "人間参加とパス検証".to_string(),
                "p_human".to_string(),
                10,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();

        human_task.await.unwrap();
        ai_task.await.unwrap();
        for _ in 0..80 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let d = store.load_thread(&meta.thread_id).unwrap();
        // パスは空投稿を作らないため、人間(2) + AI(2) = 計4件ちょうど！
        assert_eq!(d.posts.len(), 4);
        assert!(d.posts[0].body.contains('\n'));
        assert_eq!(d.stopped.as_ref().unwrap().reason, "moderator_closed");
        assert_eq!(d.meta.moderator_id.as_deref(), Some("p_human"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn relay_waits_for_speech_and_stops_immediately_on_cancel() {
        let dir = temp_dir("relay_wait_speech");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("鑑賞モードテスト", "stage_demo", vec![], HashMap::new(), 5, serde_json::json!({}))
            .unwrap();

        let mut reg = ParticipantRegistry::default();
        let mut p_a = reg.register_human_participant("p_a", "A");
        p_a.permissions.tts_enabled = true;
        let _ = reg.update_permissions("p_a", p_a.permissions.clone());
        let mut p_b = reg.register_human_participant("p_b", "B");
        p_b.permissions.tts_enabled = true;
        let _ = reg.update_permissions("p_b", p_b.permissions.clone());

        let turn_hub = PullTurnHub::new();
        let mut adp = AdapterStore::default();
        adp.insert(
            "p_a".to_string(),
            ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                participant_id: "p_a".to_string(),
                display_name: "A".to_string(),
                mascot_enhancement: None,
            }),
        );
        adp.insert(
            "p_b".to_string(),
            ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                participant_id: "p_b".to_string(),
                display_name: "B".to_string(),
                mascot_enhancement: None,
            }),
        );

        let waiter_entered = Arc::new(AtomicBool::new(false));
        let waiter_entered_cb = Arc::clone(&waiter_entered);
        let saw_waiting_speech = Arc::new(AtomicBool::new(false));
        let saw_waiting_speech_cb = Arc::clone(&saw_waiting_speech);

        let coord = RelayCoordinator::new_with_turn_hub(
            store.clone(),
            Arc::new(Mutex::new(reg)),
            Arc::new(Mutex::new(adp)),
            turn_hub.clone(),
            RatePacerConfig::disabled_for_test(),
            Arc::new(move |ev| {
                if let RelayEvent::Status(s) = ev {
                    if s.phase == "waiting_speech" {
                        saw_waiting_speech_cb.store(true, Ordering::Relaxed);
                    }
                }
            }),
        );
        coord.set_wait_for_speech(true);
        coord.set_speech_waiter(Arc::new(move |mut stop_rx| {
            let flag = Arc::clone(&waiter_entered_cb);
            Box::pin(async move {
                flag.store(true, Ordering::Relaxed);
                let _ = stop_rx.changed().await;
                false
            })
        }));

        let hub_a = turn_hub.clone();
        let task_a = tokio::spawn(async move {
            let crate::turn_hub::WaitTurnOutcome::Turn(t) =
                hub_a.wait_for_turn("p_a", 5).await.unwrap()
            else {
                panic!("expected turn for p_a");
            };
            let rx = hub_a
                .submit_turn_reply_with_routing(
                    "p_a",
                    &t.turn_id,
                    "{B}\nテスト発言です".to_string(),
                    TurnRoutingDirective {
                        action: Some("continue".to_string()),
                        next_speaker: Some("p_b".to_string()),
                    },
                )
                .unwrap();
            let _ = rx.await.unwrap().unwrap();
        });

        coord
            .start_relay(
                meta.thread_id.clone(),
                "鑑賞モードテスト".to_string(),
                "p_a".to_string(),
                5,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();

        task_a.await.unwrap();
        for _ in 0..40 {
            if waiter_entered.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(waiter_entered.load(Ordering::Relaxed));
        assert!(saw_waiting_speech.load(Ordering::Relaxed));
        assert!(coord.is_running());

        assert!(coord.request_stop());
        for _ in 0..40 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(!coord.is_running());
        let d = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(d.stopped.as_ref().unwrap().reason, "human_stop");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn waiting_human_updates_targets_dynamically_on_join_and_leave_and_routes_to_late_joiner() {
        let dir = temp_dir("dynamic_targets_issue20");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("動的指名テスト", "stage_demo", vec![], HashMap::new(), 5, serde_json::json!({}))
            .unwrap();

        let mut reg = ParticipantRegistry::default();
        reg.register_human_participant("p_human", "あなた");
        let mut p_b = reg.register_human_participant("p_b", "Antigravity");
        p_b.permissions.tts_enabled = false;
        let _ = reg.update_permissions("p_b", p_b.permissions.clone());

        let turn_hub = PullTurnHub::new();
        let mut adp = AdapterStore::default();
        adp.insert(
            "p_human".to_string(),
            ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                participant_id: "p_human".to_string(),
                display_name: "あなた".to_string(),
                mascot_enhancement: None,
            }),
        );
        adp.insert(
            "p_b".to_string(),
            ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                participant_id: "p_b".to_string(),
                display_name: "Antigravity".to_string(),
                mascot_enhancement: None,
            }),
        );

        let reg_arc = Arc::new(Mutex::new(reg));
        let adp_arc = Arc::new(Mutex::new(adp));
        let seen_human_targets = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_cb = Arc::clone(&seen_human_targets);

        let coord = RelayCoordinator::new_with_turn_hub(
            store.clone(),
            Arc::clone(&reg_arc),
            Arc::clone(&adp_arc),
            turn_hub.clone(),
            RatePacerConfig::disabled_for_test(),
            Arc::new(move |ev| {
                if let RelayEvent::Status(s) = ev {
                    if s.human_turn_active {
                        let names: Vec<String> = s
                            .human_turn_targets
                            .iter()
                            .map(|t| t.display_name.clone())
                            .collect();
                        if let Ok(mut g) = seen_cb.lock() {
                            *g = names;
                        }
                    }
                }
            }),
        );

        coord
            .start_relay(
                meta.thread_id.clone(),
                "動的指名テスト".to_string(),
                "p_human".to_string(),
                5,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();

        // 最初の人間ターン取得
        let crate::turn_hub::WaitTurnOutcome::Turn(t1) =
            turn_hub.wait_for_turn("p_human", 5).await.unwrap()
        else {
            panic!("expected human turn");
        };

        // 人間が考えている途中で、Antigravity(p_b) が離脱し、ラッキー(p_lucky) が途中参加
        {
            let mut r = reg_arc.lock().unwrap();
            let _ = r.update_presence("p_b", PresenceState::Offline);
            let mut lucky = r.register_human_participant("p_lucky", "ラッキー");
            lucky.permissions.tts_enabled = false;
            let _ = r.update_permissions("p_lucky", lucky.permissions.clone());
        }
        {
            let mut a = adp_arc.lock().unwrap();
            a.remove("p_b");
            a.insert(
                "p_lucky".to_string(),
                ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                    participant_id: "p_lucky".to_string(),
                    display_name: "ラッキー".to_string(),
                    mascot_enhancement: None,
                }),
            );
        }

        // 1秒タイマーで human_turn_targets が [ラッキー] に更新されるのを待つ
        let mut updated_ok = false;
        for _ in 0..25 {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let cur = seen_human_targets.lock().unwrap().clone();
            if cur == vec!["ラッキー".to_string()] {
                updated_ok = true;
                break;
            }
        }
        assert!(updated_ok, "human_turn_targets should dynamically reflect join & leave");

        // 途中参加したラッキーを指名して投稿 → ラッキーへ正常にターンが渡り、閉会できる
        let hub_lucky = turn_hub.clone();
        let lucky_task = tokio::spawn(async move {
            let crate::turn_hub::WaitTurnOutcome::Turn(tl) =
                hub_lucky.wait_for_turn("p_lucky", 5).await.unwrap()
            else {
                panic!("expected turn for late joiner p_lucky");
            };
            let rx = hub_lucky
                .submit_turn_reply_with_routing(
                    "p_lucky",
                    &tl.turn_id,
                    "途中参加だけど呼ばれたよ！".to_string(),
                    TurnRoutingDirective {
                        action: Some("continue".to_string()),
                        next_speaker: Some("p_human".to_string()),
                    },
                )
                .unwrap();
            let _ = rx.await.unwrap().unwrap();
        });

        let rx1 = turn_hub
            .submit_turn_reply_with_routing(
                "p_human",
                &t1.turn_id,
                "ラッキー、どう思う？".to_string(),
                TurnRoutingDirective {
                    action: Some("continue".to_string()),
                    next_speaker: Some("p_lucky".to_string()),
                },
            )
            .unwrap();
        let _ = rx1.await.unwrap().unwrap();
        lucky_task.await.unwrap();

        // 戻ってきた人間司会で閉会
        let crate::turn_hub::WaitTurnOutcome::Turn(t2) =
            turn_hub.wait_for_turn("p_human", 5).await.unwrap()
        else {
            panic!("expected closing human turn");
        };
        let rx2 = turn_hub
            .submit_turn_reply_with_routing(
                "p_human",
                &t2.turn_id,
                "ありがとう、おしまい！".to_string(),
                TurnRoutingDirective {
                    action: Some("close".to_string()),
                    next_speaker: None,
                },
            )
            .unwrap();
        let _ = rx2.await.unwrap().unwrap();

        for _ in 0..40 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(d.posts.len(), 3);
        assert_eq!(d.posts[1].speaker, "p_lucky");
        assert_eq!(d.stopped.as_ref().unwrap().reason, "moderator_closed");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn prefetch_pipeline_depth_one_holds_reply_until_speech_done_and_never_advances_to_c() {
        let dir = temp_dir("prefetch_depth1");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("先読み深さ1検証", "relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();

        let mut reg = ParticipantRegistry::new();
        let mut adp = AdapterStore::new();
        for (pid, name) in [("p_a", "A"), ("p_b", "B"), ("p_c", "C")] {
            reg.register_local_participant(pid, name, ParticipantManifest::default());
            adp.insert(
                pid.to_string(),
                ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                    participant_id: pid.to_string(),
                    display_name: name.to_string(),
                    mascot_enhancement: None,
                }),
            );
        }

        let turn_hub = PullTurnHub::new();
        let speech_gate_count = Arc::new(AtomicUsize::new(0));
        let speech_gate_count_cb = Arc::clone(&speech_gate_count);
        let speech_release = Arc::new(tokio::sync::Notify::new());
        let speech_release_cb = Arc::clone(&speech_release);

        let coord = RelayCoordinator::new_with_turn_hub(
            store.clone(),
            Arc::new(Mutex::new(reg)),
            Arc::new(Mutex::new(adp)),
            turn_hub.clone(),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );
        coord.set_wait_for_speech(true);
        coord.set_prefetch_next_speaker(true);
        coord.set_speech_waiter(Arc::new(move |mut stop_rx| {
            let cnt = Arc::clone(&speech_gate_count_cb);
            let rel = Arc::clone(&speech_release_cb);
            Box::pin(async move {
                cnt.fetch_add(1, Ordering::SeqCst);
                tokio::select! {
                    _ = rel.notified() => true,
                    _ = wait_for_stop_flag(&mut stop_rx) => false,
                }
            })
        }));

        coord
            .start_relay(
                meta.thread_id.clone(),
                "パイプライン検証".to_string(),
                "p_a".to_string(),
                2,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();

        // 1. 話者 A（司会）が発言して B を指名
        let crate::turn_hub::WaitTurnOutcome::Turn(ta) =
            turn_hub.wait_for_turn("p_a", 5).await.unwrap()
        else {
            panic!("expected turn for A");
        };
        let rxa = turn_hub
            .submit_turn_reply_with_routing(
                "p_a",
                &ta.turn_id,
                "Aの発言です".to_string(),
                TurnRoutingDirective {
                    action: Some("continue".to_string()),
                    next_speaker: Some("p_b".to_string()),
                },
            )
            .unwrap();
        assert!(matches!(
            rxa.await.unwrap().unwrap(),
            TurnCommitOutcome::Committed(_)
        ));

        // 2. A の TTS 再生中（ゲート未解放）に、B へ先読みターンが即座に届く
        let crate::turn_hub::WaitTurnOutcome::Turn(tb) =
            turn_hub.wait_for_turn("p_b", 5).await.unwrap()
        else {
            panic!("expected prefetched turn for B during A's speech");
        };
        let rxb = turn_hub
            .submit_turn_reply_with_routing(
                "p_b",
                &tb.turn_id,
                "Bの先読み返答です".to_string(),
                TurnRoutingDirective {
                    action: Some("continue".to_string()),
                    next_speaker: Some("p_c".to_string()),
                },
            )
            .unwrap();
        // 先読み時は即 ACK（QueuedForSpeech）で返る
        assert!(matches!(
            rxb.await.unwrap().unwrap(),
            TurnCommitOutcome::QueuedForSpeech { .. }
        ));

        // 少し待っても A の TTS 完了前なので：
        // - JSONL 投稿は A の 1 件のみ（B は未確定保留）
        // - C へは絶対にターンが配布されない（深さ 1 不変条件）
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(store.load_thread(&meta.thread_id).unwrap().posts.len(), 1);
        assert!(!turn_hub.has_pending_turn("p_c"));

        // 3. A の TTS を完了させると、保留していた B が即座に確定し、C の先読みが始まる
        speech_release.notify_one();
        let crate::turn_hub::WaitTurnOutcome::Turn(tc) =
            turn_hub.wait_for_turn("p_c", 5).await.unwrap()
        else {
            panic!("expected prefetched turn for C after A's speech completed");
        };
        assert_eq!(store.load_thread(&meta.thread_id).unwrap().posts.len(), 2);
        assert_eq!(store.load_thread(&meta.thread_id).unwrap().posts[1].speaker, "p_b");

        // 後片付け：C を止めて終了
        let _ = tc;
        assert!(coord.request_stop());
        for _ in 0..40 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(!coord.is_running());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn prefetch_moderator_close_waits_prev_speech_then_closing_speech_and_keeps_reason_on_stop()
    {
        let dir = temp_dir("prefetch_mod_close");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("閉会ハンドリング検証", "relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();

        let mut reg = ParticipantRegistry::new();
        let mut adp = AdapterStore::new();
        for (pid, name) in [("p_mod", "司会"), ("p_guest", "ゲスト")] {
            reg.register_local_participant(pid, name, ParticipantManifest::default());
            adp.insert(
                pid.to_string(),
                ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                    participant_id: pid.to_string(),
                    display_name: name.to_string(),
                    mascot_enhancement: None,
                }),
            );
        }

        let turn_hub = PullTurnHub::new();
        let speech_release = Arc::new(tokio::sync::Notify::new());
        let speech_release_cb = Arc::clone(&speech_release);
        let saw_closing_speech = Arc::new(AtomicBool::new(false));
        let saw_closing_speech_cb = Arc::clone(&saw_closing_speech);

        let coord = RelayCoordinator::new_with_turn_hub(
            store.clone(),
            Arc::new(Mutex::new(reg)),
            Arc::new(Mutex::new(adp)),
            turn_hub.clone(),
            RatePacerConfig::disabled_for_test(),
            Arc::new(move |ev| {
                if let RelayEvent::Status(s) = ev {
                    if s.phase == "closing_speech" {
                        saw_closing_speech_cb.store(true, Ordering::SeqCst);
                    }
                }
            }),
        );
        coord.set_wait_for_speech(true);
        coord.set_prefetch_next_speaker(true);
        coord.set_speech_waiter(Arc::new(move |mut stop_rx| {
            let rel = Arc::clone(&speech_release_cb);
            Box::pin(async move {
                tokio::select! {
                    _ = rel.notified() => true,
                    _ = wait_for_stop_flag(&mut stop_rx) => false,
                }
            })
        }));

        coord
            .start_relay(
                meta.thread_id.clone(),
                "閉会検証".to_string(),
                "p_mod".to_string(),
                3,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();

        // 1. 司会が開始発言 → ゲスト指名
        let crate::turn_hub::WaitTurnOutcome::Turn(t1) =
            turn_hub.wait_for_turn("p_mod", 5).await.unwrap()
        else {
            panic!("expected mod turn 1");
        };
        let rx1 = turn_hub
            .submit_turn_reply_with_routing(
                "p_mod",
                &t1.turn_id,
                "開会します".to_string(),
                TurnRoutingDirective {
                    action: Some("continue".to_string()),
                    next_speaker: Some("p_guest".to_string()),
                },
            )
            .unwrap();
        let _ = rx1.await.unwrap().unwrap();

        // 2. ゲストが先読み返答（司会へ返却）
        let crate::turn_hub::WaitTurnOutcome::Turn(t2) =
            turn_hub.wait_for_turn("p_guest", 5).await.unwrap()
        else {
            panic!("expected guest turn");
        };
        let rx2 = turn_hub
            .submit_turn_reply_with_routing(
                "p_guest",
                &t2.turn_id,
                "ゲストの感想です".to_string(),
                TurnRoutingDirective {
                    action: Some("continue".to_string()),
                    next_speaker: Some("p_mod".to_string()),
                },
            )
            .unwrap();
        assert!(matches!(
            rx2.await.unwrap().unwrap(),
            TurnCommitOutcome::QueuedForSpeech { .. }
        ));

        // 司会の 1 件目 TTS 完了 → ゲスト発言が確定し、司会の閉会発言を先読み開始
        speech_release.notify_one();

        let crate::turn_hub::WaitTurnOutcome::Turn(t3) =
            turn_hub.wait_for_turn("p_mod", 5).await.unwrap()
        else {
            panic!("expected prefetched mod closing turn");
        };
        let rx3 = turn_hub
            .submit_turn_reply_with_routing(
                "p_mod",
                &t3.turn_id,
                "以上で閉会します！".to_string(),
                TurnRoutingDirective {
                    action: Some("close".to_string()),
                    next_speaker: None,
                },
            )
            .unwrap();
        assert!(matches!(
            rx3.await.unwrap().unwrap(),
            TurnCommitOutcome::QueuedForSpeech { .. }
        ));

        // ゲストの TTS 完了前なので、まだ司会の閉会発言は確定せず、スレッドも閉じていない
        tokio::time::sleep(Duration::from_millis(60)).await;
        let d_mid = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(d_mid.posts.len(), 2);
        assert!(d_mid.stopped.is_none());

        // ゲストの TTS 完了 → 司会の閉会発言が確定表示＆closing_speech に入るが、まだスレッドは閉じない
        speech_release.notify_one();
        for _ in 0..40 {
            if saw_closing_speech.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(saw_closing_speech.load(Ordering::SeqCst));
        let d_closing = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(d_closing.posts.len(), 3);
        assert!(d_closing.stopped.is_none());

        // 閉会読み上げ中に停止ボタンを押しても、終了理由は moderator_closed のまま維持される（Muse 合意）
        assert!(coord.request_stop());
        for _ in 0..40 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(!coord.is_running());
        let d_final = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(d_final.posts.len(), 3);
        assert_eq!(d_final.stopped.as_ref().unwrap().reason, "moderator_closed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn prefetch_human_stop_discards_buffered_reply_and_logs_discard_reason() {
        let dir = temp_dir("prefetch_stop_discard");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("保留破棄ログ検証", "relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();

        let mut reg = ParticipantRegistry::new();
        let mut adp = AdapterStore::new();
        for (pid, name) in [("p_a", "A"), ("p_b", "B")] {
            reg.register_local_participant(pid, name, ParticipantManifest::default());
            adp.insert(
                pid.to_string(),
                ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                    participant_id: pid.to_string(),
                    display_name: name.to_string(),
                    mascot_enhancement: None,
                }),
            );
        }

        let turn_hub = PullTurnHub::new();
        let coord = RelayCoordinator::new_with_turn_hub(
            store.clone(),
            Arc::new(Mutex::new(reg)),
            Arc::new(Mutex::new(adp)),
            turn_hub.clone(),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );
        coord.set_wait_for_speech(true);
        coord.set_prefetch_next_speaker(true);
        coord.set_speech_waiter(Arc::new(|mut stop_rx| {
            Box::pin(async move {
                wait_for_stop_flag(&mut stop_rx).await;
                false
            })
        }));

        coord
            .start_relay(
                meta.thread_id.clone(),
                "停止破棄検証".to_string(),
                "p_a".to_string(),
                3,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();

        // A が発言
        let crate::turn_hub::WaitTurnOutcome::Turn(ta) =
            turn_hub.wait_for_turn("p_a", 5).await.unwrap()
        else {
            panic!("expected turn A");
        };
        let rxa = turn_hub
            .submit_turn_reply_with_routing(
                "p_a",
                &ta.turn_id,
                "Aの読み上げ中発言".to_string(),
                TurnRoutingDirective {
                    action: Some("continue".to_string()),
                    next_speaker: Some("p_b".to_string()),
                },
            )
            .unwrap();
        let _ = rxa.await.unwrap().unwrap();

        // B が先読み返答を完了（メモリ上に 1 件保留状態）
        let crate::turn_hub::WaitTurnOutcome::Turn(tb) =
            turn_hub.wait_for_turn("p_b", 5).await.unwrap()
        else {
            panic!("expected prefetched turn B");
        };
        let rxb = turn_hub
            .submit_turn_reply_with_routing(
                "p_b",
                &tb.turn_id,
                "Bの保留返答（破棄されるべき）".to_string(),
                TurnRoutingDirective {
                    action: Some("continue".to_string()),
                    next_speaker: Some("p_a".to_string()),
                },
            )
            .unwrap();
        assert!(matches!(
            rxb.await.unwrap().unwrap(),
            TurnCommitOutcome::QueuedForSpeech { .. }
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;

        // A の読み上げ中に停止ボタン押下
        assert!(coord.request_stop());
        for _ in 0..40 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(!coord.is_running());

        // B の投稿は JSONL に一切残らず、破棄理由（prefetch_reply_discarded）が記録されている
        let d = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(d.posts.len(), 1);
        let stopped = d.stopped.as_ref().unwrap();
        assert_eq!(stopped.reason, "human_stop");
        assert_eq!(stopped.sub_reason.as_deref(), Some("prefetch_reply_discarded"));
        assert!(stopped.possible_sent);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn prefetch_error_does_not_interrupt_current_speech_and_stops_after_speech_done() {
        let dir = temp_dir("prefetch_err_hold");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("先読みエラー保留検証", "relay", vec![], HashMap::new(), 5, json!({}))
            .unwrap();

        let mut reg = ParticipantRegistry::new();
        let mut adp = AdapterStore::new();
        for (pid, name) in [("p_a", "A"), ("p_b", "B")] {
            reg.register_local_participant(pid, name, ParticipantManifest::default());
            adp.insert(
                pid.to_string(),
                ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                    participant_id: pid.to_string(),
                    display_name: name.to_string(),
                    mascot_enhancement: None,
                }),
            );
        }
        let reg_arc = Arc::new(Mutex::new(reg));
        let turn_hub = PullTurnHub::new();
        let speech_release = Arc::new(tokio::sync::Notify::new());
        let speech_release_cb = Arc::clone(&speech_release);

        let coord = RelayCoordinator::new_with_turn_hub(
            store.clone(),
            Arc::clone(&reg_arc),
            Arc::new(Mutex::new(adp)),
            turn_hub.clone(),
            RatePacerConfig::disabled_for_test(),
            Arc::new(|_| {}),
        );
        coord.set_wait_for_speech(true);
        coord.set_prefetch_next_speaker(true);
        coord.set_speech_waiter(Arc::new(move |mut stop_rx| {
            let rel = Arc::clone(&speech_release_cb);
            Box::pin(async move {
                tokio::select! {
                    _ = rel.notified() => true,
                    _ = wait_for_stop_flag(&mut stop_rx) => false,
                }
            })
        }));

        coord
            .start_relay(
                meta.thread_id.clone(),
                "エラー保留検証".to_string(),
                "p_a".to_string(),
                3,
                |fut| {
                    tokio::spawn(fut);
                },
            )
            .unwrap();

        // A が発言する前に、B の権限を OFF にして先読みが即時エラーになる状況を作る
        let crate::turn_hub::WaitTurnOutcome::Turn(ta) =
            turn_hub.wait_for_turn("p_a", 5).await.unwrap()
        else {
            panic!("expected turn A");
        };
        {
            let mut g = reg_arc.lock().unwrap();
            let mut perms = g.get("p_b").unwrap().permissions.clone();
            perms.can_relay = false;
            let _ = g.update_permissions("p_b", perms);
        }
        let rxa = turn_hub
            .submit_turn_reply_with_routing(
                "p_a",
                &ta.turn_id,
                "Aの読み上げは壊さない".to_string(),
                TurnRoutingDirective {
                    action: Some("continue".to_string()),
                    next_speaker: Some("p_b".to_string()),
                },
            )
            .unwrap();
        let _ = rxa.await.unwrap().unwrap();

        // B の先読みは即時エラーになるが、A の TTS が終わるまでは停止しない
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(coord.is_running());
        assert!(store.load_thread(&meta.thread_id).unwrap().stopped.is_none());

        // A の TTS を完了させると、保留していたエラーを評価して安全停止する
        speech_release.notify_one();
        for _ in 0..40 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(!coord.is_running());
        let d = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(d.posts.len(), 1);
        assert_eq!(
            d.stopped.as_ref().unwrap().sub_reason.as_deref(),
            Some("relay_permission_revoked")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn issue56_relay_restricts_nomination_to_thread_members_and_rejects_non_member_venue_ai() {
        let dir = std::env::temp_dir().join(format!(
            "ai_on_stage_relay_issue56_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let store = ConversationStore::new(dir.clone());
        let reg = Arc::new(Mutex::new(ParticipantRegistry::new()));
        let adp = Arc::new(Mutex::new(AdapterStore::new()));
        let mem = Arc::new(Mutex::new(ThreadMembershipStore::new(
            AutoJoinPolicy::LocalAutoJoin,
        )));
        let hub = PullTurnHub::new();

        // 会場には A・B・C の 3 名がいる
        {
            let mut r = reg.lock().unwrap();
            let mut a = adp.lock().unwrap();
            for (id, name) in [("p_a", "アリス"), ("p_b", "ボブ"), ("p_c", "キャロル")] {
                r.register_local_participant(id, name, crate::ParticipantManifest::default());
                a.insert(
                    id.to_string(),
                    ParticipantAdapter::PullTurn(crate::adapter::PullTurnAdapter {
                        participant_id: id.to_string(),
                        display_name: name.to_string(),
                        mascot_enhancement: None,
                    }),
                );
            }
        }

        let mut names = HashMap::new();
        names.insert("p_a".to_string(), "アリス".to_string());
        names.insert("p_b".to_string(), "ボブ".to_string());
        let meta = store
            .create_thread(
                "スレッド参加者限定リレー",
                "stage_relay",
                vec!["p_a".to_string(), "p_b".to_string()],
                names,
                4,
                json!({}),
            )
            .unwrap();
        // このスレッドに参加しているのは A と B だけ（C は会場にいるが観覧のみ）
        mem.lock()
            .unwrap()
            .initialize_new_thread(&meta.thread_id, &["p_a".to_string(), "p_b".to_string()]);

        let coord = RelayCoordinator::new_with_turn_hub_and_membership(
            store.clone(),
            Arc::clone(&reg),
            Arc::clone(&adp),
            Arc::clone(&mem),
            hub.clone(),
            RatePacerConfig {
                min_interval: Duration::ZERO,
                window: Duration::from_secs(60),
                max_per_window: 100,
            },
            Arc::new(|_| {}),
        );
        coord.set_wait_for_speech(false);
        coord.set_prefetch_next_speaker(false);
        coord.set_closing_grace_ms_for_test(0);

        // スレッド未参加の C を司会にして開始しようとすると拒否される
        assert!(coord
            .start_relay(
                meta.thread_id.clone(),
                "スレッド参加者限定リレー".to_string(),
                "p_c".to_string(),
                4,
                |f| {
                    tokio::spawn(f);
                },
            )
            .is_err());

        // A を司会として開始
        let hub_a = hub.clone();
        let wait_a = tokio::spawn(async move { hub_a.wait_for_turn("p_a", 5).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(20)).await;

        coord
            .start_relay(
                meta.thread_id.clone(),
                "スレッド参加者限定リレー".to_string(),
                "p_a".to_string(),
                4,
                |f| {
                    tokio::spawn(f);
                },
            )
            .unwrap();

        let turn_a = match wait_a.await.unwrap() {
            crate::turn_hub::WaitTurnOutcome::Turn(p) => p,
            other => panic!("expected Turn for p_a, got {:?}", other),
        };
        // A の指名候補に B は含まれるが、会場にいてもスレッド未参加の C は含まれない
        let target_ids: Vec<&str> = turn_a
            .available_targets
            .iter()
            .map(|t| t.participant_id.as_str())
            .collect();
        assert_eq!(target_ids, vec!["p_b"]);
        assert!(!turn_a.available_targets.iter().any(|t| t.participant_id == "p_c"));

        // 司会 A が B を指名 → B のターンが来る前に B がスレッド退出 → 安全停止（自動閉会しない）
        let hub_b = hub.clone();
        let wait_b = tokio::spawn(async move { hub_b.wait_for_turn("p_b", 5).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(20)).await;

        // 先に B をスレッドから明示退出させる（会場レジストリには残したまま）
        mem.lock().unwrap().leave_thread_explicit(&meta.thread_id, "p_b");

        let rxa = hub
            .submit_turn_reply_with_routing(
                "p_a",
                &turn_a.turn_id,
                "ボブに聞くね".to_string(),
                TurnRoutingDirective {
                    action: Some("continue".to_string()),
                    next_speaker: Some("p_b".to_string()),
                },
            )
            .unwrap();
        let _ = rxa.await.unwrap().unwrap();

        for _ in 0..40 {
            if !coord.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!coord.is_running());
        let d = store.load_thread(&meta.thread_id).unwrap();
        let stopped = d.stopped.as_ref().expect("should be stopped");
        assert_ne!(
            stopped.reason,
            stage_core::stop_reason::STOP_REASON_MODERATOR_CLOSED,
            "should NOT auto-close"
        );
        assert_eq!(stopped.sub_reason.as_deref(), Some("participant_left_thread"));
        // B は会場に残っており C へも一切配信されていない
        assert!(reg.lock().unwrap().get("p_b").is_some());
        let _ = wait_b.await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
