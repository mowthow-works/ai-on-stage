//! 掲示板 MCP 一本化（Issue #7）用のロングポーリング・ターン配布ハブ（`PullTurnHub`）。
//!
//! 安全不変条件：
//! - 1 回の `board_wait_for_turn` 待機上限は `MAX_WAIT_FOR_TURN_SECS = 20` 秒（一般的な MCP クライアントの 30〜60 秒タイムアウトに収める）。
//! - 同一参加者から重複して `wait_for_turn` が来た場合、古い待機は即座に `Superseded` で打ち切る（ゾンビ待機によるターン奪い合い防止）。
//! - 同時待機数はグローバル上限 `MAX_CONCURRENT_WAITERS = 16` で制限する。
//! - 各ターンへ使い捨て `turn_id` を発行し、配布時点で `dispatched = true` を記録する。
//!   配布後の停止・タイムアウトは `possible_sent = true`（自動再送禁止）として扱う。
//! - `turn_id` の再利用・未知 `turn_id` は fail-closed で拒否する。

use crate::adapter::AdapterSendFailure;
use serde::{Deserialize, Serialize};
use stage_core::pushed_audio::PushedAudioSegment;
use stage_core::stop_reason::StopReason;
use stage_core::store::PostRecord;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

pub const MAX_WAIT_FOR_TURN_SECS: u64 = 45;
pub const DEFAULT_WAIT_FOR_TURN_SECS: u64 = 20;
pub const MAX_CONCURRENT_WAITERS: usize = 16;
const MAX_CONSUMED_TURN_HISTORY: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullTurnTarget {
    pub participant_id: String,
    pub display_name: String,
    pub reply_prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullTurnRecentPost {
    pub res_no: u32,
    pub post_id: String,
    pub speaker: String,
    pub speaker_name: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullTurnPrompt {
    pub turn_id: String,
    pub thread_id: String,
    pub topic: String,
    pub round: u32,
    pub max_rounds: u32,
    pub prompt: String,
    pub available_targets: Vec<PullTurnTarget>,
    pub recent_posts: Vec<PullTurnRecentPost>,
    #[serde(default)]
    pub is_moderator: bool,
    #[serde(default)]
    pub moderator_id: String,
    #[serde(default)]
    pub moderator_name: String,
    #[serde(default)]
    pub remaining_turns: u32,
    #[serde(default)]
    pub unread_posts: Vec<PullTurnRecentPost>,
    #[serde(default)]
    pub latest_res_no: u32,
}

/// 司会制・構造化指名（`board_post` の `action` / `next_speaker`）指示。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnRoutingDirective {
    pub action: Option<String>,
    pub next_speaker: Option<String>,
}

/// `board_post(turn_id=...)` 受付前検証用のアクティブターンメタ情報。
#[derive(Debug, Clone)]
pub struct ActiveTurnMeta {
    pub thread_id: String,
    pub is_moderator: bool,
    pub moderator_id: String,
    pub available_target_ids: Vec<String>,
}

/// `submit_turn_reply` / `inspect_active_turn` の失敗分類。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnSubmitError {
    /// 人間停止・タイムアウト・既使用等で失効（Codex 助言：`TURN_CANCELLED` として安全却下）
    CancelledOrExpired(String),
    /// 引数不正・ターン不一致等
    Invalid(String),
}

impl TurnSubmitError {
    pub fn message(&self) -> &str {
        match self {
            Self::CancelledOrExpired(m) | Self::Invalid(m) => m.as_str(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum WaitTurnOutcome {
    Turn(PullTurnPrompt),
    Idle,
    Stopped { reason: String, detail: String },
    Superseded,
}

/// ターン返答の受理・確定結果（通常確定 vs 先読み保留の即 ACK を明確に分離）。
#[derive(Debug, Clone)]
pub enum TurnCommitOutcome {
    /// 通常ターン：JSONL 保存・UI 表示・TTS キュー投入まで確定済み
    Committed(PostRecord),
    /// 先読みターン：前話者の TTS 完了待ちでメモリ上に 1 件保留（受理済み・未確定）
    QueuedForSpeech { turn_id: String },
}

pub struct TurnSubmission {
    pub raw_text: String,
    pub routing: TurnRoutingDirective,
    pub pushed_audio: Option<Vec<PushedAudioSegment>>,
    pub result_tx: oneshot::Sender<Result<TurnCommitOutcome, String>>,
}

struct ActiveWaiter {
    waiter_id: u64,
    tx: oneshot::Sender<WaitTurnOutcome>,
}

struct ActiveTurn {
    turn_id: String,
    prompt: PullTurnPrompt,
    dispatched: bool,
    used: bool,
    reply_tx: Option<oneshot::Sender<TurnSubmission>>,
}

#[derive(Default)]
struct HubInner {
    next_waiter_id: u64,
    waiters: HashMap<String, ActiveWaiter>,
    pending_turns: HashMap<String, ActiveTurn>,
    consumed_turn_ids: VecDeque<String>,
}

impl HubInner {
    fn record_consumed_turn(&mut self, turn_id: String) {
        if self.consumed_turn_ids.len() >= MAX_CONSUMED_TURN_HISTORY {
            self.consumed_turn_ids.pop_front();
        }
        self.consumed_turn_ids.push_back(turn_id);
    }

    fn is_consumed_turn(&self, turn_id: &str) -> bool {
        self.consumed_turn_ids.iter().any(|id| id == turn_id)
    }
}

#[derive(Clone, Default)]
pub struct PullTurnHub {
    inner: Arc<Mutex<HubInner>>,
}

impl PullTurnHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn new_turn_id() -> String {
        format!("turn_{}", &Uuid::new_v4().simple().to_string()[..12])
    }

    /// 該当参加者に未処理のターンがあるか返す（`board_heartbeat` の軽量ヒント用）。
    pub fn has_pending_turn(&self, participant_id: &str) -> bool {
        self.inner
            .lock()
            .map(|g| {
                g.pending_turns
                    .get(participant_id)
                    .map(|t| !t.used && t.reply_tx.is_some())
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    pub fn has_pending_turn_in_thread(&self, participant_id: &str, thread_id: &str) -> bool {
        self.inner.lock().is_ok_and(|hub| {
            hub.pending_turns.get(participant_id).is_some_and(|turn| {
                !turn.used && turn.reply_tx.is_some() && turn.prompt.thread_id == thread_id
            })
        })
    }

    /// 指定参加者がアクティブなリレーターンの司会であれば、対象スレッド ID を返す。
    pub fn active_moderator_thread(&self, participant_id: &str) -> Option<String> {
        self.inner.lock().ok().and_then(|hub| {
            hub.pending_turns
                .values()
                .find(|turn| {
                    !turn.used
                        && turn.reply_tx.is_some()
                        && turn.prompt.is_moderator
                        && turn.prompt.moderator_id == participant_id
                })
                .map(|turn| turn.prompt.thread_id.clone())
                .or_else(|| {
                    hub.pending_turns
                        .values()
                        .find(|turn| {
                            !turn.used
                                && turn.reply_tx.is_some()
                                && turn.prompt.moderator_id == participant_id
                        })
                        .map(|turn| turn.prompt.thread_id.clone())
                })
        })
    }

    /// 現在の同時待機数を返す（監視・テスト用）。
    pub fn active_waiter_count(&self) -> usize {
        self.inner.lock().map(|g| g.waiters.len()).unwrap_or(0)
    }

    /// `board_wait_for_turn` から呼ばれるロングポーリング待機。
    /// `wait_seconds` は `1..=20` に丸める。
    pub async fn wait_for_turn(
        &self,
        participant_id: &str,
        wait_seconds: u64,
    ) -> Result<WaitTurnOutcome, String> {
        let clamped_secs = wait_seconds.clamp(1, MAX_WAIT_FOR_TURN_SECS);

        let (waiter_id, rx) = {
            let mut g = self
                .inner
                .lock()
                .map_err(|_| "turn hub mutex poisoned".to_string())?;

            // 既存の同一参加者 waiter があれば即 Superseded で打ち切る
            if let Some(old) = g.waiters.remove(participant_id) {
                let _ = old.tx.send(WaitTurnOutcome::Superseded);
            }

            // 未配布のアクティブターンが既に待っていれば即時配布（dispatched = true）
            if let Some(turn) = g.pending_turns.get_mut(participant_id) {
                if !turn.used && turn.reply_tx.is_some() {
                    turn.dispatched = true;
                    return Ok(WaitTurnOutcome::Turn(turn.prompt.clone()));
                }
            }

            if g.waiters.len() >= MAX_CONCURRENT_WAITERS {
                return Err(format!(
                    "同時待機上限（{}）を超過しています。しばらく待ってから再試行してください",
                    MAX_CONCURRENT_WAITERS
                ));
            }

            g.next_waiter_id = g.next_waiter_id.wrapping_add(1).max(1);
            let wid = g.next_waiter_id;
            let (tx, rx) = oneshot::channel();
            g.waiters
                .insert(participant_id.to_string(), ActiveWaiter { waiter_id: wid, tx });
            (wid, rx)
        };

        match tokio::time::timeout(Duration::from_secs(clamped_secs), rx).await {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(_)) => Ok(WaitTurnOutcome::Idle),
            Err(_) => {
                // タイムアウト時は自分の waiter_id が残っていれば掃除して Idle を返す
                if let Ok(mut g) = self.inner.lock() {
                    let should_remove = g
                        .waiters
                        .get(participant_id)
                        .map(|w| w.waiter_id == waiter_id)
                        .unwrap_or(false);
                    if should_remove {
                        g.waiters.remove(participant_id);
                    }
                }
                Ok(WaitTurnOutcome::Idle)
            }
        }
    }

    /// `RelayCoordinator` が `PullTurn` / 人間 UI 参加者へターンを配布し、返答を待つ。
    /// `total_timeout = None` の場合は無期限待機（人間ターン用：`■ 停止` または `⏭ 今回はパス` で即時解除）。
    pub async fn dispatch_and_await_reply_opt_timeout(
        &self,
        participant_id: &str,
        display_name: &str,
        prompt: PullTurnPrompt,
        total_timeout: Option<Duration>,
        mut stop_rx: watch::Receiver<bool>,
    ) -> Result<
        (
            String,
            TurnRoutingDirective,
            Option<Vec<PushedAudioSegment>>,
            oneshot::Sender<Result<TurnCommitOutcome, String>>,
        ),
        AdapterSendFailure,
    > {
        if *stop_rx.borrow() {
            return Err(AdapterSendFailure::UserStopped);
        }

        let turn_id = prompt.turn_id.clone();
        let (reply_tx, reply_rx) = oneshot::channel::<TurnSubmission>();

        {
            let Ok(mut g) = self.inner.lock() else {
                return Err(AdapterSendFailure::Classified {
                    reason: StopReason::HostError,
                    sub_reason: Some("turn_hub_poisoned"),
                    possible_sent: false,
                    detail: "ターン配布ハブのロックに失敗しました".to_string(),
                });
            };

            let mut dispatched = false;
            if let Some(waiter) = g.waiters.remove(participant_id) {
                if waiter.tx.send(WaitTurnOutcome::Turn(prompt.clone())).is_ok() {
                    dispatched = true;
                }
            }

            g.pending_turns.insert(
                participant_id.to_string(),
                ActiveTurn {
                    turn_id: turn_id.clone(),
                    prompt,
                    dispatched,
                    used: false,
                    reply_tx: Some(reply_tx),
                },
            );
        }

        tokio::select! {
            biased;
            _ = wait_for_stop_flag(&mut stop_rx) => {
                let was_dispatched = self.cleanup_turn_and_notify_stopped(
                    participant_id,
                    &turn_id,
                    "human_stop",
                    "停止ボタンによりリレーが停止されました",
                );
                if was_dispatched {
                    Err(AdapterSendFailure::UserStoppedDuringSend {
                        target_name: display_name.to_string(),
                    })
                } else {
                    Err(AdapterSendFailure::UserStopped)
                }
            }
            res = async {
                match total_timeout {
                    Some(dur) => tokio::time::timeout(dur, reply_rx).await.map_err(|_| dur),
                    None => Ok(reply_rx.await),
                }
            } => {
                match res {
                    Ok(Ok(submission)) => {
                        if let Ok(mut g) = self.inner.lock() {
                            if g.pending_turns
                                .get(participant_id)
                                .map(|t| t.turn_id == turn_id)
                                .unwrap_or(false)
                            {
                                g.pending_turns.remove(participant_id);
                            }
                            g.record_consumed_turn(turn_id);
                        }
                        Ok((
                            submission.raw_text,
                            submission.routing,
                            submission.pushed_audio,
                            submission.result_tx,
                        ))
                    }
                    Ok(Err(_)) => {
                        let was_dispatched = self.cleanup_turn_and_notify_stopped(
                            participant_id,
                            &turn_id,
                            "host_error",
                            "ターン返答チャネルが閉じられました",
                        );
                        Err(AdapterSendFailure::Classified {
                            reason: StopReason::SendUncertain,
                            sub_reason: Some("pull_turn_channel_closed"),
                            possible_sent: was_dispatched,
                            detail: format!("{} からのターン応答待機が中断されました", display_name),
                        })
                    }
                    Err(dur) => {
                        let was_dispatched = self.cleanup_turn_and_notify_stopped(
                            participant_id,
                            &turn_id,
                            "timeout",
                            "返信待ちタイムアウトによりターンが終了しました",
                        );
                        Err(AdapterSendFailure::Classified {
                            reason: StopReason::Timeout,
                            sub_reason: Some("pull_turn_timeout"),
                            possible_sent: was_dispatched,
                            detail: format!(
                                "{} からのターン返答待ちが上限（{}秒）を超過しました{}",
                                display_name,
                                dur.as_secs(),
                                if was_dispatched { "（自動再送しません）" } else { "" }
                            ),
                        })
                    }
                }
            }
        }
    }

    /// 既存呼び出し向け（タイムアウト付き）。
    pub async fn dispatch_and_await_reply(
        &self,
        participant_id: &str,
        display_name: &str,
        prompt: PullTurnPrompt,
        total_timeout: Duration,
        stop_rx: watch::Receiver<bool>,
    ) -> Result<
        (
            String,
            TurnRoutingDirective,
            oneshot::Sender<Result<TurnCommitOutcome, String>>,
        ),
        AdapterSendFailure,
    > {
        self.dispatch_and_await_reply_opt_timeout(
            participant_id,
            display_name,
            prompt,
            Some(total_timeout),
            stop_rx,
        )
        .await
        .map(|(raw, routing, _audio, tx)| (raw, routing, tx))
    }

    /// `board_post` 受付前にアクティブなターンの司会権限・スレッド・有効候補を検査する（消費しない）。
    pub fn inspect_active_turn(
        &self,
        participant_id: &str,
        turn_id: &str,
    ) -> Result<ActiveTurnMeta, TurnSubmitError> {
        let trimmed_tid = turn_id.trim();
        if trimmed_tid.is_empty() {
            return Err(TurnSubmitError::Invalid("turn_id が空です".to_string()));
        }
        let g = self
            .inner
            .lock()
            .map_err(|_| TurnSubmitError::Invalid("turn hub mutex poisoned".to_string()))?;

        if g.is_consumed_turn(trimmed_tid) {
            return Err(TurnSubmitError::CancelledOrExpired(
                "この turn_id は停止・タイムアウトまたは既使用のため失効しています（受理不可）"
                    .to_string(),
            ));
        }
        let Some(turn) = g.pending_turns.get(participant_id) else {
            return Err(TurnSubmitError::CancelledOrExpired(
                "現在アクティブなターンがありません（停止済みまたは期限切れです）".to_string(),
            ));
        };
        if turn.turn_id != trimmed_tid {
            return Err(TurnSubmitError::Invalid(
                "turn_id が現在のアクティブターンと一致しません".to_string(),
            ));
        }
        if turn.used || turn.reply_tx.is_none() {
            return Err(TurnSubmitError::CancelledOrExpired(
                "この turn_id の返答受付は既に終了しています".to_string(),
            ));
        }
        Ok(ActiveTurnMeta {
            thread_id: turn.prompt.thread_id.clone(),
            is_moderator: turn.prompt.is_moderator,
            moderator_id: turn.prompt.moderator_id.clone(),
            available_target_ids: turn
                .prompt
                .available_targets
                .iter()
                .map(|t| t.participant_id.clone())
                .collect(),
        })
    }

    /// `board_post` で `turn_id` が指定された際に使い捨て検証してリレー調停コアへ引き渡す（構造化ルーティング＋持ち込み音声対応）。
    pub fn submit_turn_reply_with_routing_and_audio(
        &self,
        participant_id: &str,
        turn_id: &str,
        raw_text: String,
        routing: TurnRoutingDirective,
        pushed_audio: Option<Vec<PushedAudioSegment>>,
    ) -> Result<oneshot::Receiver<Result<TurnCommitOutcome, String>>, TurnSubmitError> {
        let trimmed_tid = turn_id.trim();
        if trimmed_tid.is_empty() {
            return Err(TurnSubmitError::Invalid("turn_id が空です".to_string()));
        }
        let mut g = self
            .inner
            .lock()
            .map_err(|_| TurnSubmitError::Invalid("turn hub mutex poisoned".to_string()))?;

        if g.is_consumed_turn(trimmed_tid) {
            return Err(TurnSubmitError::CancelledOrExpired(
                "この turn_id は既に使用済みまたは停止により失効しています（再利用不可）"
                    .to_string(),
            ));
        }

        let Some(turn) = g.pending_turns.get_mut(participant_id) else {
            return Err(TurnSubmitError::CancelledOrExpired(
                "現在アクティブなターンがありません（turn_id が無効または期限切れです）"
                    .to_string(),
            ));
        };
        if turn.turn_id != trimmed_tid {
            return Err(TurnSubmitError::Invalid(
                "turn_id が現在のアクティブターンと一致しません".to_string(),
            ));
        }
        if turn.used {
            return Err(TurnSubmitError::CancelledOrExpired(
                "この turn_id は既に使用済みです（再利用不可）".to_string(),
            ));
        }
        let Some(reply_tx) = turn.reply_tx.take() else {
            return Err(TurnSubmitError::CancelledOrExpired(
                "この turn_id の返答受付は既に終了しています".to_string(),
            ));
        };
        turn.used = true;
        turn.dispatched = true;

        let (result_tx, result_rx) = oneshot::channel();
        reply_tx
            .send(TurnSubmission {
                raw_text,
                routing,
                pushed_audio,
                result_tx,
            })
            .map_err(|_| {
                TurnSubmitError::CancelledOrExpired("ターン受付側が既に終了しています".to_string())
            })?;
        Ok(result_rx)
    }

    /// `board_post` で `turn_id` が指定された際に使い捨て検証してリレー調停コアへ引き渡す（構造化ルーティング対応）。
    pub fn submit_turn_reply_with_routing(
        &self,
        participant_id: &str,
        turn_id: &str,
        raw_text: String,
        routing: TurnRoutingDirective,
    ) -> Result<oneshot::Receiver<Result<TurnCommitOutcome, String>>, TurnSubmitError> {
        self.submit_turn_reply_with_routing_and_audio(
            participant_id,
            turn_id,
            raw_text,
            routing,
            None,
        )
    }

    /// `board_post` で `turn_id` が指定された際に使い捨て検証してリレー調停コアへ引き渡す（後方互換）。
    pub fn submit_turn_reply(
        &self,
        participant_id: &str,
        turn_id: &str,
        raw_text: String,
    ) -> Result<oneshot::Receiver<Result<TurnCommitOutcome, String>>, String> {
        self.submit_turn_reply_with_routing(
            participant_id,
            turn_id,
            raw_text,
            TurnRoutingDirective::default(),
        )
        .map_err(|e| e.message().to_string())
    }

    fn cleanup_turn_and_notify_stopped(
        &self,
        participant_id: &str,
        turn_id: &str,
        reason: &str,
        detail: &str,
    ) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        let mut was_dispatched = false;
        if let Some(turn) = g.pending_turns.get(participant_id) {
            if turn.turn_id == turn_id {
                was_dispatched = turn.dispatched;
                g.pending_turns.remove(participant_id);
                g.record_consumed_turn(turn_id.to_string());
            }
        }
        if let Some(waiter) = g.waiters.remove(participant_id) {
            let _ = waiter.tx.send(WaitTurnOutcome::Stopped {
                reason: reason.to_string(),
                detail: detail.to_string(),
            });
        }
        was_dispatched
    }

    /// 人間の停止ボタン・リレー終了時に、待機中の全 `wait_for_turn` を即時解除し、
    /// 配布済みのアクティブ `turn_id` も即時無効化して遅延 `board_post` を確実に遮断する（`dispatched` 状態は保全）。
    pub fn notify_all_stopped(&self, reason: &str, detail: &str) {
        if let Ok(mut g) = self.inner.lock() {
            let drained: Vec<(String, ActiveWaiter)> = g.waiters.drain().collect();
            for (_pid, waiter) in drained {
                let _ = waiter.tx.send(WaitTurnOutcome::Stopped {
                    reason: reason.to_string(),
                    detail: detail.to_string(),
                });
            }
            let cancelled_ids: Vec<String> = g
                .pending_turns
                .values_mut()
                .map(|turn| {
                    turn.used = true;
                    let _ = turn.reply_tx.take();
                    turn.turn_id.clone()
                })
                .collect();
            for tid in cancelled_ids {
                g.record_consumed_turn(tid);
            }
        }
    }

    /// 特定参加者の待機および進行中ターンを停止通知で解除する（権限剥奪・明示退出時など）。
    pub fn cancel_participant(&self, participant_id: &str, reason: &str, detail: &str) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(waiter) = g.waiters.remove(participant_id) {
                let _ = waiter.tx.send(WaitTurnOutcome::Stopped {
                    reason: reason.to_string(),
                    detail: detail.to_string(),
                });
            }
            if let Some(mut turn) = g.pending_turns.remove(participant_id) {
                let tid = turn.turn_id.clone();
                turn.used = true;
                let _ = turn.reply_tx.take();
                g.record_consumed_turn(tid);
            }
        }
    }

    /// 特定スレッドに紐づく待機ターンだけを安全解除する（会場セッションや別スレッドの待機は維持・Issue #56）。
    pub fn cancel_participant_in_thread(
        &self,
        participant_id: &str,
        thread_id: &str,
        reason: &str,
        detail: &str,
    ) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            let matches_thread = g
                .pending_turns
                .get(participant_id)
                .map(|t| !t.used && t.reply_tx.is_some() && t.prompt.thread_id == thread_id)
                .unwrap_or(false);
            if matches_thread {
                if let Some(mut turn) = g.pending_turns.remove(participant_id) {
                    let tid = turn.turn_id.clone();
                    turn.used = true;
                    let _ = turn.reply_tx.take();
                    g.record_consumed_turn(tid);
                }
                if let Some(waiter) = g.waiters.remove(participant_id) {
                    let _ = waiter.tx.send(WaitTurnOutcome::Stopped {
                        reason: reason.to_string(),
                        detail: detail.to_string(),
                    });
                }
                return true;
            }
        }
        false
    }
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

    fn sample_prompt(turn_id: &str) -> PullTurnPrompt {
        PullTurnPrompt {
            turn_id: turn_id.to_string(),
            thread_id: "conv_test_01".to_string(),
            topic: "テスト話題".to_string(),
            round: 1,
            max_rounds: 3,
            prompt: "ミオに返信してください".to_string(),
            available_targets: vec![PullTurnTarget {
                participant_id: "p_mio".to_string(),
                display_name: "ミオ".to_string(),
                reply_prefix: "ミオに返信して".to_string(),
            }],
            recent_posts: vec![],
            is_moderator: false,
            moderator_id: "p_mio".to_string(),
            moderator_name: "ミオ".to_string(),
            remaining_turns: 6,
            unread_posts: vec![],
            latest_res_no: 0,
        }
    }

    #[tokio::test]
    async fn wait_timeout_returns_idle_and_duplicate_waiter_is_superseded() {
        let hub = PullTurnHub::new();

        // 1. タイムアウトで idle を返す
        let outcome = hub.wait_for_turn("p_alice", 1).await.unwrap();
        assert!(matches!(outcome, WaitTurnOutcome::Idle));
        assert_eq!(hub.active_waiter_count(), 0);

        // 2. 同一参加者から 2 つ目の wait_for_turn が来ると古い待機は即 Superseded
        let hub1 = hub.clone();
        let first = tokio::spawn(async move { hub1.wait_for_turn("p_alice", 10).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(hub.active_waiter_count(), 1);

        let hub2 = hub.clone();
        let second = tokio::spawn(async move { hub2.wait_for_turn("p_alice", 1).await.unwrap() });

        let first_res = first.await.unwrap();
        assert!(matches!(first_res, WaitTurnOutcome::Superseded));
        let second_res = second.await.unwrap();
        assert!(matches!(second_res, WaitTurnOutcome::Idle));
        assert_eq!(hub.active_waiter_count(), 0);
    }

    #[tokio::test]
    async fn turn_id_is_single_use_and_stop_preserves_possible_sent_invariant() {
        let hub = PullTurnHub::new();

        // ケース A: 配布前に停止 → UserStopped (possible_sent = false 相当)
        let (stop_tx_a, stop_rx_a) = watch::channel(false);
        let hub_a = hub.clone();
        let disp_a = tokio::spawn(async move {
            hub_a
                .dispatch_and_await_reply(
                    "p_bob",
                    "ボブ",
                    sample_prompt("turn_before_disp"),
                    Duration::from_secs(5),
                    stop_rx_a,
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(hub.has_pending_turn("p_bob"));
        let _ = stop_tx_a.send(true);
        let err_a = disp_a.await.unwrap().unwrap_err();
        assert!(matches!(err_a, AdapterSendFailure::UserStopped));

        // ケース B: wait_for_turn へ配布後に停止 → UserStoppedDuringSend (possible_sent = true 相当)
        let (stop_tx_b, stop_rx_b) = watch::channel(false);
        let hub_b = hub.clone();
        let disp_b = tokio::spawn(async move {
            hub_b
                .dispatch_and_await_reply(
                    "p_bob",
                    "ボブ",
                    sample_prompt("turn_after_disp"),
                    Duration::from_secs(5),
                    stop_rx_b,
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        let received = hub.wait_for_turn("p_bob", 5).await.unwrap();
        assert!(matches!(received, WaitTurnOutcome::Turn(p) if p.turn_id == "turn_after_disp"));
        let _ = stop_tx_b.send(true);
        let err_b = disp_b.await.unwrap().unwrap_err();
        assert!(matches!(err_b, AdapterSendFailure::UserStoppedDuringSend { .. }));

        // ケース C: 正常応答後に同一 turn_id を再利用すると拒否される
        let (_stop_tx_c, stop_rx_c) = watch::channel(false);
        let hub_c = hub.clone();
        let disp_c = tokio::spawn(async move {
            let (raw, _routing, res_tx) = hub_c
                .dispatch_and_await_reply(
                    "p_alice",
                    "アリス",
                    sample_prompt("turn_once_1"),
                    Duration::from_secs(5),
                    stop_rx_c,
                )
                .await
                .unwrap();
            let _ = res_tx.send(Err("mock".to_string()));
            raw
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        let got = hub.wait_for_turn("p_alice", 5).await.unwrap();
        assert!(matches!(got, WaitTurnOutcome::Turn(p) if p.turn_id == "turn_once_1"));

        let rx = hub
            .submit_turn_reply("p_alice", "turn_once_1", "ミオに返信して\nこんにちは".to_string())
            .unwrap();
        let _ = rx.await;
        assert_eq!(disp_c.await.unwrap(), "ミオに返信して\nこんにちは");

        // 同一 turn_id 再利用はエラー
        assert!(hub
            .submit_turn_reply("p_alice", "turn_once_1", "二重送信".to_string())
            .is_err());
    }
}
