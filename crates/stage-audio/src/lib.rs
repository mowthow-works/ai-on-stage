use chrono::Local;
use serde::{Deserialize, Serialize};
use stage_core::emotion::{split_speech_segments, SpeechSegment};
use stage_core::pushed_audio::PushedAudioSegment;
use stage_core::store::{ConversationStore, NewSpeechResultInput, SpeechResultRecord};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

pub const DEFAULT_SPEECH_SYNTH_START_SECS: u64 = 15;
pub const DEFAULT_SPEECH_FIRST_AUDIO_SECS: u64 = 30;
pub const DEFAULT_SPEECH_PLAYBACK_STALL_SECS: u64 = 12;
pub const DEFAULT_SPEECH_QUEUE_WAIT_SECS: u64 = 180;
pub const DEFAULT_MAX_QUEUE_LEN: usize = 8;

/// 文字数からレス全体の読み上げ安全上限秒数を見積もる（45〜360秒）。
pub fn estimate_speech_overall_timeout_secs(char_count: usize) -> u64 {
    (35 + (char_count as u64 + 2) / 3).clamp(45, 360)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpeechConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub participants: HashMap<String, bool>,
}

fn default_true() -> bool {
    true
}

impl Default for SpeechConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            participants: HashMap::new(),
        }
    }
}

impl SpeechConfig {
    pub fn is_enabled_for(&self, participant_id: &str, default_enabled: bool) -> bool {
        if !self.enabled {
            return false;
        }
        self.participants
            .get(participant_id)
            .copied()
            .unwrap_or(default_enabled)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SpeechTimeouts {
    pub synth_start: Duration,
    pub first_audio: Duration,
    pub playback_stall: Duration,
    pub queue_wait: Duration,
    /// Some の場合は文字数見積りを上書き（テスト用短縮タイムアウト）
    pub overall_override: Option<Duration>,
    pub max_queue_len: usize,
}

impl Default for SpeechTimeouts {
    fn default() -> Self {
        Self {
            synth_start: Duration::from_secs(DEFAULT_SPEECH_SYNTH_START_SECS),
            first_audio: Duration::from_secs(DEFAULT_SPEECH_FIRST_AUDIO_SECS),
            playback_stall: Duration::from_secs(DEFAULT_SPEECH_PLAYBACK_STALL_SECS),
            queue_wait: Duration::from_secs(DEFAULT_SPEECH_QUEUE_WAIT_SECS),
            overall_override: None,
            max_queue_len: DEFAULT_MAX_QUEUE_LEN,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeechDispatchPayload {
    pub speech_id: String,
    pub thread_id: String,
    pub post_id: String,
    pub res_no: u32,
    pub speaker: String,
    pub speaker_name: String,
    pub engine: String,
    pub voice_id: String,
    #[serde(default)]
    pub emotion: String,
    pub text: String,
    #[serde(default)]
    pub segments: Vec<SpeechSegment>,
    pub synth_start_timeout_secs: u64,
    pub first_audio_timeout_secs: u64,
    pub playback_stall_timeout_secs: u64,
    pub overall_max_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeechCancelPayload {
    pub speech_id: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SpeechRuntimeStatus {
    pub speaking_speech_id: Option<String>,
    pub speaking_thread_id: Option<String>,
    pub speaking_post_id: Option<String>,
    pub speaking_res_no: Option<u32>,
    pub speaking_speaker: Option<String>,
    pub queue_len: usize,
    pub max_queue_len: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SpeechUiEvent {
    Dispatch(SpeechDispatchPayload),
    Cancel(SpeechCancelPayload),
    Status(SpeechRuntimeStatus),
    Result(SpeechResultRecord),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechProgressStage {
    SynthStarted,
    FirstAudio,
    Playing,
}

#[derive(Debug, Clone)]
pub struct SpeechEnqueueRequest {
    pub thread_id: String,
    pub post_id: String,
    pub res_no: u32,
    pub speaker: String,
    pub speaker_name: String,
    pub engine: String,
    pub voice_id: String,
    pub raw_body: String,
    pub speech_enabled: bool,
    pub pushed_audio: Option<Vec<PushedAudioSegment>>,
}

#[derive(Debug, Clone)]
struct QueueItem {
    speech_id: String,
    thread_id: String,
    post_id: String,
    res_no: u32,
    speaker: String,
    speaker_name: String,
    engine: String,
    voice_id: String,
    emotion: String,
    speech_text: String,
    segments: Vec<SpeechSegment>,
    enqueued_at: Instant,
}

#[derive(Debug)]
enum ActiveControlMsg {
    Progress(SpeechProgressStage),
    Result {
        status: String,
        duration_ms: Option<u64>,
        reason: Option<String>,
    },
    Cancel(String),
}

#[derive(Default)]
struct OrchestratorInner {
    queue: VecDeque<QueueItem>,
    active_speech_id: Option<String>,
    active_tx: Option<mpsc::UnboundedSender<ActiveControlMsg>>,
    status: SpeechRuntimeStatus,
}

pub type SpeechEventCallback = Arc<dyn Fn(SpeechUiEvent) + Send + Sync>;

/// 読み上げキュー指揮オーケストレータ（5分割タイムアウト・キュー上限・停止即キャンセル・音声失敗非停止）。
pub struct SpeechOrchestrator {
    store: ConversationStore,
    timeouts: SpeechTimeouts,
    inner: Arc<Mutex<OrchestratorInner>>,
    notify: Arc<Notify>,
    idle_notify: Arc<Notify>,
    emit: SpeechEventCallback,
}

impl SpeechOrchestrator {
    /// 同期コンテキスト（Tauri setup 等）からも安全に生成できるコンストラクタ。
    /// 生成後に `tauri::async_runtime::spawn(Arc::clone(&orch).run_worker_loop())` 等でワーカーを開始する。
    pub fn new(
        store: ConversationStore,
        timeouts: SpeechTimeouts,
        emit: SpeechEventCallback,
    ) -> Arc<Self> {
        let mut init_inner = OrchestratorInner::default();
        init_inner.status.max_queue_len = timeouts.max_queue_len;
        Arc::new(Self {
            store,
            timeouts,
            inner: Arc::new(Mutex::new(init_inner)),
            notify: Arc::new(Notify::new()),
            idle_notify: Arc::new(Notify::new()),
            emit,
        })
    }

    pub fn start(
        store: ConversationStore,
        timeouts: SpeechTimeouts,
        emit: SpeechEventCallback,
    ) -> Arc<Self> {
        let orch = Self::new(store, timeouts, emit);
        let worker = Arc::clone(&orch);
        tokio::spawn(async move {
            worker.run_worker_loop().await;
        });
        orch
    }

    pub fn status(&self) -> SpeechRuntimeStatus {
        self.inner
            .lock()
            .map(|g| g.status.clone())
            .unwrap_or_default()
    }

    /// 投稿を読み上げキューへ投入する。
    /// - 読み上げOFF、テキスト空、キュー上限超過の場合は即座に JSONL へ理由付き `speech_result` を記録して返る（投稿・表示は止めない）。
    pub fn enqueue(&self, req: SpeechEnqueueRequest) -> Result<Option<String>, String> {
        if !req.speech_enabled {
            let rec = self.store.append_speech_result(NewSpeechResultInput {
                thread_id: req.thread_id,
                post_id: req.post_id,
                res_no: req.res_no,
                speaker: req.speaker,
                engine: req.engine,
                voice_id: req.voice_id,
                speech_started_at: None,
                speech_ended_at: None,
                duration_ms: None,
                status: "skipped".to_string(),
                reason: Some("読み上げ設定がOFFのため省略しました".to_string()),
            })?;
            (self.emit)(SpeechUiEvent::Result(rec));
            return Ok(None);
        }

        let (effective_engine, segments) = match req.pushed_audio {
            Some(pushed) if !pushed.is_empty() => {
                let segs: Vec<SpeechSegment> = pushed
                    .into_iter()
                    .enumerate()
                    .map(|(index, seg)| SpeechSegment {
                        index,
                        emotion: seg.emotion,
                        text: if seg.text.is_empty() {
                            req.raw_body.clone()
                        } else {
                            seg.text
                        },
                        audio_base64: Some(seg.wav_base64),
                    })
                    .collect();
                ("pushed_audio".to_string(), segs)
            }
            _ => (req.engine.clone(), split_speech_segments(&req.raw_body)),
        };
        if segments.is_empty() {
            let rec = self.store.append_speech_result(NewSpeechResultInput {
                thread_id: req.thread_id,
                post_id: req.post_id,
                res_no: req.res_no,
                speaker: req.speaker,
                engine: effective_engine,
                voice_id: req.voice_id,
                speech_started_at: None,
                speech_ended_at: None,
                duration_ms: None,
                status: "skipped".to_string(),
                reason: Some("読み上げ対象テキストが空のため省略しました".to_string()),
            })?;
            (self.emit)(SpeechUiEvent::Result(rec));
            return Ok(None);
        }

        let first_emotion = segments[0].emotion.clone();
        let cleaned = segments
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");

        let speech_id = format!("sp_{}_{}", req.res_no, &Uuid::new_v4().simple().to_string()[..8]);
        let item = QueueItem {
            speech_id: speech_id.clone(),
            thread_id: req.thread_id.clone(),
            post_id: req.post_id.clone(),
            res_no: req.res_no,
            speaker: req.speaker.clone(),
            speaker_name: req.speaker_name,
            engine: effective_engine.clone(),
            voice_id: req.voice_id.clone(),
            emotion: first_emotion,
            speech_text: cleaned,
            segments,
            enqueued_at: Instant::now(),
        };

        let status_snap = {
            let mut g = self
                .inner
                .lock()
                .map_err(|_| "audio mutex poisoned".to_string())?;
            if g.queue.len() >= self.timeouts.max_queue_len {
                drop(g);
                let rec = self.store.append_speech_result(NewSpeechResultInput {
                    thread_id: req.thread_id,
                    post_id: req.post_id,
                    res_no: req.res_no,
                    speaker: req.speaker,
                    engine: req.engine,
                    voice_id: req.voice_id,
                    speech_started_at: None,
                    speech_ended_at: Some(Local::now().to_rfc3339()),
                    duration_ms: None,
                    status: "skipped_queue_full".to_string(),
                    reason: Some(format!(
                        "読み上げキュー上限（{}件）を超過したため音声を省略しました",
                        self.timeouts.max_queue_len
                    )),
                })?;
                (self.emit)(SpeechUiEvent::Result(rec));
                return Ok(None);
            }
            g.queue.push_back(item);
            g.status.queue_len = g.queue.len();
            g.status.clone()
        };

        (self.emit)(SpeechUiEvent::Status(status_snap));
        self.notify.notify_one();
        Ok(Some(speech_id))
    }

    pub fn report_progress(&self, speech_id: &str, stage: SpeechProgressStage) -> bool {
        if let Ok(g) = self.inner.lock() {
            if g.active_speech_id.as_deref() == Some(speech_id) {
                if let Some(ref tx) = g.active_tx {
                    return tx.send(ActiveControlMsg::Progress(stage)).is_ok();
                }
            }
        }
        false
    }

    pub fn report_result(
        &self,
        speech_id: &str,
        status: String,
        duration_ms: Option<u64>,
        reason: Option<String>,
    ) -> bool {
        if let Ok(g) = self.inner.lock() {
            if g.active_speech_id.as_deref() == Some(speech_id) {
                if let Some(ref tx) = g.active_tx {
                    return tx
                        .send(ActiveControlMsg::Result {
                            status,
                            duration_ms,
                            reason,
                        })
                        .is_ok();
                }
            }
        }
        false
    }

    /// 停止ボタン等からの即時キャンセル：再生中ジョブを中断し、待機中キューを全破棄して理由を JSONL へ記録する。
    pub fn cancel_all(&self, reason: &str) -> usize {
        let mut dropped_items = Vec::new();
        let (active_id, status_snap) = {
            let Ok(mut g) = self.inner.lock() else {
                return 0;
            };
            while let Some(it) = g.queue.pop_front() {
                dropped_items.push(it);
            }
            let active = g.active_speech_id.clone();
            if let Some(ref tx) = g.active_tx {
                let _ = tx.send(ActiveControlMsg::Cancel(reason.to_string()));
            }
            g.status.queue_len = 0;
            (active, g.status.clone())
        };

        let cancelled_count = dropped_items.len() + if active_id.is_some() { 1 } else { 0 };
        for item in dropped_items {
            if let Ok(rec) = self.store.append_speech_result(NewSpeechResultInput {
                thread_id: item.thread_id,
                post_id: item.post_id,
                res_no: item.res_no,
                speaker: item.speaker,
                engine: item.engine,
                voice_id: item.voice_id,
                speech_started_at: None,
                speech_ended_at: Some(Local::now().to_rfc3339()),
                duration_ms: None,
                status: "cancelled".to_string(),
                reason: Some(reason.to_string()),
            }) {
                (self.emit)(SpeechUiEvent::Result(rec));
            }
        }

        (self.emit)(SpeechUiEvent::Cancel(SpeechCancelPayload {
            speech_id: active_id,
            reason: reason.to_string(),
        }));
        (self.emit)(SpeechUiEvent::Status(status_snap));
        self.idle_notify.notify_waiters();
        cancelled_count
    }

    /// 再生中・待機中ともに空（アイドル）かどうかを返す。
    pub fn is_idle(&self) -> bool {
        self.inner
            .lock()
            .map(|g| g.active_speech_id.is_none() && g.queue.is_empty())
            .unwrap_or(true)
    }

    /// 読み上げ中・待機キューがすべて完了してアイドルになるまで待機する。
    /// - すでにアイドルなら即 `true`
    /// - `stop_rx` が `true` になったら即 `false`
    /// - `timeout` 経過時は `false`（リレーが詰まらないための安全弁）
    pub async fn wait_until_idle(
        &self,
        mut stop_rx: tokio::sync::watch::Receiver<bool>,
        timeout: Duration,
    ) -> bool {
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        loop {
            if *stop_rx.borrow() {
                return false;
            }
            if self.is_idle() {
                return true;
            }
            let notified = self.idle_notify.notified();
            tokio::select! {
                _ = notified => {}
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        return false;
                    }
                }
                _ = &mut deadline => {
                    return false;
                }
            }
        }
    }

    pub async fn run_worker_loop(self: Arc<Self>) {
        loop {
            let next_opt = {
                let Ok(mut g) = self.inner.lock() else {
                    return;
                };
                g.queue.pop_front()
            };

            let Some(item) = next_opt else {
                self.notify.notified().await;
                continue;
            };

            // 1. キュー待ちタイムアウト検査
            if item.enqueued_at.elapsed() >= self.timeouts.queue_wait {
                let reason = format!(
                    "読み上げキュー待ち上限（{}秒）を超過したため音声を省略しました",
                    self.timeouts.queue_wait.as_secs()
                );
                if let Ok(rec) = self.store.append_speech_result(NewSpeechResultInput {
                    thread_id: item.thread_id,
                    post_id: item.post_id,
                    res_no: item.res_no,
                    speaker: item.speaker,
                    engine: item.engine,
                    voice_id: item.voice_id,
                    speech_started_at: None,
                    speech_ended_at: Some(Local::now().to_rfc3339()),
                    duration_ms: None,
                    status: "timeout_queue_wait".to_string(),
                    reason: Some(reason),
                }) {
                    (self.emit)(SpeechUiEvent::Result(rec));
                }
                self.emit_current_status_clear();
                continue;
            }

            let (tx, mut rx) = mpsc::unbounded_channel::<ActiveControlMsg>();
            let overall_secs = self
                .timeouts
                .overall_override
                .map(|d| d.as_secs().max(1))
                .unwrap_or_else(|| estimate_speech_overall_timeout_secs(item.speech_text.chars().count()));

            let status_snap = {
                let Ok(mut g) = self.inner.lock() else {
                    return;
                };
                g.active_speech_id = Some(item.speech_id.clone());
                g.active_tx = Some(tx);
                g.status.speaking_speech_id = Some(item.speech_id.clone());
                g.status.speaking_thread_id = Some(item.thread_id.clone());
                g.status.speaking_post_id = Some(item.post_id.clone());
                g.status.speaking_res_no = Some(item.res_no);
                g.status.speaking_speaker = Some(item.speaker.clone());
                g.status.queue_len = g.queue.len();
                g.status.clone()
            };
            (self.emit)(SpeechUiEvent::Status(status_snap));

            let speech_started_at = Local::now().to_rfc3339();
            let dispatch = SpeechDispatchPayload {
                speech_id: item.speech_id.clone(),
                thread_id: item.thread_id.clone(),
                post_id: item.post_id.clone(),
                res_no: item.res_no,
                speaker: item.speaker.clone(),
                speaker_name: item.speaker_name.clone(),
                engine: item.engine.clone(),
                voice_id: item.voice_id.clone(),
                emotion: item.emotion.clone(),
                text: item.speech_text.clone(),
                segments: item.segments.clone(),
                synth_start_timeout_secs: self.timeouts.synth_start.as_secs().max(1),
                first_audio_timeout_secs: self.timeouts.first_audio.as_secs().max(1),
                playback_stall_timeout_secs: self.timeouts.playback_stall.as_secs().max(1),
                overall_max_secs: overall_secs,
            };
            (self.emit)(SpeechUiEvent::Dispatch(dispatch));

            // 5分割ウォッチドッグ：
            // synth_start -> first_audio -> playback_stall の段階タイマーと overall_max 上限を監視
            let started_instant = Instant::now();
            let overall_deadline = started_instant
                + self
                    .timeouts
                    .overall_override
                    .unwrap_or_else(|| Duration::from_secs(overall_secs));

            let mut synth_started = false;
            let mut first_audio = false;
            let mut stage_deadline = started_instant + self.timeouts.synth_start;

            let (final_status, final_duration, final_reason) = loop {
                let next_deadline = stage_deadline.min(overall_deadline);
                let sleep_dur = next_deadline.saturating_duration_since(Instant::now());
                tokio::select! {
                    biased;
                    msg = rx.recv() => {
                        match msg {
                            Some(ActiveControlMsg::Progress(SpeechProgressStage::SynthStarted)) => {
                                synth_started = true;
                                if !first_audio {
                                    stage_deadline = Instant::now() + self.timeouts.first_audio;
                                }
                            }
                            Some(ActiveControlMsg::Progress(SpeechProgressStage::FirstAudio)) => {
                                synth_started = true;
                                first_audio = true;
                                stage_deadline = Instant::now() + self.timeouts.playback_stall;
                            }
                            Some(ActiveControlMsg::Progress(SpeechProgressStage::Playing)) => {
                                synth_started = true;
                                first_audio = true;
                                stage_deadline = Instant::now() + self.timeouts.playback_stall;
                            }
                            Some(ActiveControlMsg::Result { status, duration_ms, reason }) => {
                                break (status, duration_ms, reason);
                            }
                            Some(ActiveControlMsg::Cancel(reason)) => {
                                break ("cancelled".to_string(), None, Some(reason));
                            }
                            None => {
                                break ("error".to_string(), None, Some("音声制御チャネルが予期せず閉じました".to_string()));
                            }
                        }
                    }
                    _ = tokio::time::sleep(sleep_dur) => {
                        let now = Instant::now();
                        if now >= overall_deadline {
                            let msg = format!("レス全体読み上げ上限（{}秒）を超過したため音声を省略しました", overall_secs);
                            (self.emit)(SpeechUiEvent::Cancel(SpeechCancelPayload {
                                speech_id: Some(item.speech_id.clone()),
                                reason: msg.clone(),
                            }));
                            break ("timeout_overall".to_string(), None, Some(msg));
                        }
                        if !synth_started {
                            let msg = format!("音声合成開始タイムアウト（{}秒）のためこのレスの読み上げを省略しました", self.timeouts.synth_start.as_secs());
                            (self.emit)(SpeechUiEvent::Cancel(SpeechCancelPayload {
                                speech_id: Some(item.speech_id.clone()),
                                reason: msg.clone(),
                            }));
                            break ("timeout_synth_start".to_string(), None, Some(msg));
                        }
                        if !first_audio {
                            let msg = format!("初音待機タイムアウト（{}秒）のためこのレスの読み上げを省略しました", self.timeouts.first_audio.as_secs());
                            (self.emit)(SpeechUiEvent::Cancel(SpeechCancelPayload {
                                speech_id: Some(item.speech_id.clone()),
                                reason: msg.clone(),
                            }));
                            break ("timeout_first_audio".to_string(), None, Some(msg));
                        }
                        let msg = format!("再生無進捗タイムアウト（{}秒）のためこのレスの読み上げを省略しました", self.timeouts.playback_stall.as_secs());
                        (self.emit)(SpeechUiEvent::Cancel(SpeechCancelPayload {
                            speech_id: Some(item.speech_id.clone()),
                            reason: msg.clone(),
                        }));
                        break ("timeout_playback_stall".to_string(), None, Some(msg));
                    }
                }
            };

            let speech_ended_at = Local::now().to_rfc3339();
            let elapsed_ms = started_instant.elapsed().as_millis() as u64;

            if let Ok(rec) = self.store.append_speech_result(NewSpeechResultInput {
                thread_id: item.thread_id,
                post_id: item.post_id,
                res_no: item.res_no,
                speaker: item.speaker,
                engine: item.engine,
                voice_id: item.voice_id,
                speech_started_at: Some(speech_started_at),
                speech_ended_at: Some(speech_ended_at),
                duration_ms: final_duration.or(Some(elapsed_ms)),
                status: final_status,
                reason: final_reason,
            }) {
                (self.emit)(SpeechUiEvent::Result(rec));
            }

            self.emit_current_status_clear();
        }
    }

    fn emit_current_status_clear(&self) {
        let (status_snap, became_idle) = {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            g.active_speech_id = None;
            g.active_tx = None;
            g.status.speaking_speech_id = None;
            g.status.speaking_thread_id = None;
            g.status.speaking_post_id = None;
            g.status.speaking_res_no = None;
            g.status.speaking_speaker = None;
            g.status.queue_len = g.queue.len();
            let idle = g.queue.is_empty();
            (g.status.clone(), idle)
        };
        (self.emit)(SpeechUiEvent::Status(status_snap));
        if became_idle {
            self.idle_notify.notify_waiters();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use stage_core::store::NewPostInput;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ai_on_stage_audio_{}_{}", tag, Uuid::new_v4().simple()))
    }

    #[tokio::test]
    async fn failure_skips_only_failed_post_and_continues_to_next() {
        let dir = temp_dir("fail_continue");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("音声失敗耐性テスト", "stage_demo", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        let p1 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "1つ目の発言（失敗する）".to_string(),
                raw_text: "1つ目の発言（失敗する）".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();
        let p2 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_yamato".to_string(),
                speaker_name: "ヤマト".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "2つ目の発言（成功する）".to_string(),
                raw_text: "2つ目の発言（成功する）".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();

        let dispatched: Arc<Mutex<Vec<SpeechDispatchPayload>>> = Arc::new(Mutex::new(Vec::new()));
        let disp_clone = Arc::clone(&dispatched);
        let orch = SpeechOrchestrator::start(
            store.clone(),
            SpeechTimeouts {
                synth_start: Duration::from_millis(200),
                first_audio: Duration::from_millis(200),
                playback_stall: Duration::from_millis(200),
                queue_wait: Duration::from_secs(10),
                overall_override: Some(Duration::from_secs(2)),
                max_queue_len: 4,
            },
            Arc::new(move |ev| {
                if let SpeechUiEvent::Dispatch(d) = ev {
                    disp_clone.lock().unwrap().push(d);
                }
            }),
        );

        let sp1 = orch
            .enqueue(SpeechEnqueueRequest {
                thread_id: meta.thread_id.clone(),
                post_id: p1.post_id.clone(),
                res_no: p1.res_no,
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                engine: "chibi-tts".to_string(),
                voice_id: "mio".to_string(),
                raw_body: p1.body.clone(),
                speech_enabled: true,
                pushed_audio: None,
            })
            .unwrap()
            .unwrap();
        let sp2 = orch
            .enqueue(SpeechEnqueueRequest {
                thread_id: meta.thread_id.clone(),
                post_id: p2.post_id.clone(),
                res_no: p2.res_no,
                speaker: "p_yamato".to_string(),
                speaker_name: "ヤマト".to_string(),
                engine: "chibi-tts".to_string(),
                voice_id: "yamato".to_string(),
                raw_body: p2.body.clone(),
                speech_enabled: true,
                pushed_audio: None,
            })
            .unwrap()
            .unwrap();

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(orch.report_result(&sp1, "error".to_string(), None, Some("WASM synth error".to_string())));

        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(orch.report_result(&sp2, "completed".to_string(), Some(950), None));

        tokio::time::sleep(Duration::from_millis(60)).await;
        let detail = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(detail.posts[0].speech_status.as_deref(), Some("error"));
        assert_eq!(detail.posts[0].speech_reason.as_deref(), Some("WASM synth error"));
        assert_eq!(detail.posts[1].speech_status.as_deref(), Some("completed"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn cancel_all_stops_active_and_drops_queued_immediately() {
        let dir = temp_dir("cancel_all");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("停止即キャンセルテスト", "stage_demo", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        let p1 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "1つ目".to_string(),
                raw_text: "1つ目".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();
        let p2 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_yamato".to_string(),
                speaker_name: "ヤマト".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "2つ目".to_string(),
                raw_text: "2つ目".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();

        let orch = SpeechOrchestrator::start(
            store.clone(),
            SpeechTimeouts::default(),
            Arc::new(|_| {}),
        );

        let _ = orch.enqueue(SpeechEnqueueRequest {
            thread_id: meta.thread_id.clone(),
            post_id: p1.post_id.clone(),
            res_no: p1.res_no,
            speaker: "p_mio".to_string(),
            speaker_name: "ミオ".to_string(),
            engine: "chibi-tts".to_string(),
            voice_id: "mio".to_string(),
            raw_body: p1.body.clone(),
            speech_enabled: true,
            pushed_audio: None,
        });
        let _ = orch.enqueue(SpeechEnqueueRequest {
            thread_id: meta.thread_id.clone(),
            post_id: p2.post_id.clone(),
            res_no: p2.res_no,
            speaker: "p_yamato".to_string(),
            speaker_name: "ヤマト".to_string(),
            engine: "chibi-tts".to_string(),
            voice_id: "yamato".to_string(),
            raw_body: p2.body.clone(),
            speech_enabled: true,
            pushed_audio: None,
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        let count = orch.cancel_all("停止ボタンによりキャンセル");
        assert_eq!(count, 2);

        tokio::time::sleep(Duration::from_millis(60)).await;
        let detail = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(detail.posts[0].speech_status.as_deref(), Some("cancelled"));
        assert_eq!(detail.posts[1].speech_status.as_deref(), Some("cancelled"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn queue_limit_skips_overflow_without_blocking() {
        let dir = temp_dir("queue_limit");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("キュー上限テスト", "stage_demo", vec![], HashMap::new(), 5, json!({}))
            .unwrap();

        let orch = SpeechOrchestrator::start(
            store.clone(),
            SpeechTimeouts {
                max_queue_len: 1,
                ..SpeechTimeouts::default()
            },
            Arc::new(|_| {}),
        );

        let mut posts = Vec::new();
        for i in 1..=3 {
            posts.push(
                store
                    .append_post(NewPostInput {
                        thread_id: meta.thread_id.clone(),
                        speaker: "p_mio".to_string(),
                        speaker_name: "ミオ".to_string(),
                        target: None,
                        reply_to_post_id: None,
                        mentions: vec![],
                        body: format!("レス{}", i),
                        raw_text: format!("レス{}", i),
                        voice_snapshot: json!({}),
                        speech_enabled: true,
                        prefix_decision: "direct_post".to_string(),
                        detected_first_line: String::new(),
                        round: 1,
                        idempotency_key: None,
                        is_demo: false,
                        source_kind: "direct".to_string(),
                    })
                    .unwrap(),
            );
        }

        // 1件目 → ワーカーが即座に in_flight に取り出すのを少し待つ
        let r1 = orch
            .enqueue(SpeechEnqueueRequest {
                thread_id: meta.thread_id.clone(),
                post_id: posts[0].post_id.clone(),
                res_no: posts[0].res_no,
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                engine: "chibi-tts".to_string(),
                voice_id: "mio".to_string(),
                raw_body: posts[0].body.clone(),
                speech_enabled: true,
                pushed_audio: None,
            })
            .unwrap();
        assert!(r1.is_some());
        tokio::time::sleep(Duration::from_millis(40)).await;

        // 2件目 → キューへ入る (len=1 == max_queue_len)
        let r2 = orch
            .enqueue(SpeechEnqueueRequest {
                thread_id: meta.thread_id.clone(),
                post_id: posts[1].post_id.clone(),
                res_no: posts[1].res_no,
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                engine: "chibi-tts".to_string(),
                voice_id: "mio".to_string(),
                raw_body: posts[1].body.clone(),
                speech_enabled: true,
                pushed_audio: None,
            })
            .unwrap();
        assert!(r2.is_some());

        // 3件目 → 上限超過でスキップ記録され None が返る
        let r3 = orch
            .enqueue(SpeechEnqueueRequest {
                thread_id: meta.thread_id.clone(),
                post_id: posts[2].post_id.clone(),
                res_no: posts[2].res_no,
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                engine: "chibi-tts".to_string(),
                voice_id: "mio".to_string(),
                raw_body: posts[2].body.clone(),
                speech_enabled: true,
                pushed_audio: None,
            })
            .unwrap();
        assert!(r3.is_none());

        let detail = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(detail.posts[2].speech_status.as_deref(), Some("skipped_queue_full"));

        orch.cancel_all("cleanup");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dispatches_emotion_segments_and_records_completed_with_partial_fallback_reason() {
        let dir = temp_dir("segments");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("文分割ディスパッチ検証", "stage_demo", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        let body = "最初はニュートラルだよ。[happy] 次は嬉しい気分！\n[serious] 最後はしっかり締めるよ。";
        let p1 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: body.to_string(),
                raw_text: body.to_string(),
                voice_snapshot: json!({}),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();

        let dispatched: Arc<Mutex<Vec<SpeechDispatchPayload>>> = Arc::new(Mutex::new(Vec::new()));
        let disp_clone = Arc::clone(&dispatched);
        let orch = SpeechOrchestrator::start(
            store.clone(),
            SpeechTimeouts::default(),
            Arc::new(move |ev| {
                if let SpeechUiEvent::Dispatch(d) = ev {
                    disp_clone.lock().unwrap().push(d);
                }
            }),
        );

        let sp = orch
            .enqueue(SpeechEnqueueRequest {
                thread_id: meta.thread_id.clone(),
                post_id: p1.post_id.clone(),
                res_no: p1.res_no,
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                engine: "mascot_render".to_string(),
                voice_id: "mio".to_string(),
                raw_body: body.to_string(),
                speech_enabled: true,
                pushed_audio: None,
            })
            .unwrap()
            .unwrap();

        tokio::time::sleep(Duration::from_millis(50)).await;
        {
            let d = dispatched.lock().unwrap();
            assert_eq!(d.len(), 1);
            assert_eq!(d[0].segments.len(), 3);
            assert_eq!(d[0].segments[0].emotion, "neutral");
            assert_eq!(d[0].segments[1].emotion, "happy");
            assert_eq!(d[0].segments[2].emotion, "serious");
        }

        assert!(orch.report_progress(&sp, SpeechProgressStage::SynthStarted));
        assert!(orch.report_progress(&sp, SpeechProgressStage::FirstAudio));
        assert!(orch.report_result(
            &sp,
            "completed".to_string(),
            Some(2100),
            Some("部分フォールバック（全3文中 1文をchibi-tts代替: #2 代替:タイムアウト）".to_string()),
        ));

        tokio::time::sleep(Duration::from_millis(60)).await;
        let detail = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(detail.posts[0].speech_status.as_deref(), Some("completed"));
        assert!(detail.posts[0]
            .speech_reason
            .as_deref()
            .unwrap()
            .contains("部分フォールバック"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn wait_until_idle_waits_for_completion_and_cancels_on_stop() {
        let dir = temp_dir("wait_idle");
        let store = ConversationStore::new(dir.clone());
        let meta = store
            .create_thread("待機テスト", "stage_demo", vec![], HashMap::new(), 5, json!({}))
            .unwrap();
        let p1 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "こんにちは。".to_string(),
                raw_text: "こんにちは。".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();

        let orch = SpeechOrchestrator::start(
            store.clone(),
            SpeechTimeouts::default(),
            Arc::new(|_| {}),
        );

        let (_stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        assert!(orch.wait_until_idle(stop_rx.clone(), Duration::from_secs(1)).await);

        let sp = orch
            .enqueue(SpeechEnqueueRequest {
                thread_id: meta.thread_id.clone(),
                post_id: p1.post_id.clone(),
                res_no: p1.res_no,
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                engine: "chibi-tts".to_string(),
                voice_id: "mio".to_string(),
                raw_body: "こんにちは。".to_string(),
                speech_enabled: true,
                pushed_audio: None,
            })
            .unwrap()
            .unwrap();

        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!orch.is_idle());

        let orch_wait = Arc::clone(&orch);
        let rx_wait = stop_rx.clone();
        let waiter = tokio::spawn(async move {
            orch_wait.wait_until_idle(rx_wait, Duration::from_secs(2)).await
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(orch.report_result(&sp, "completed".to_string(), Some(100), None));
        assert!(waiter.await.unwrap());

        // stop_rx が true になったら即 false で抜ける
        let sp2 = orch
            .enqueue(SpeechEnqueueRequest {
                thread_id: meta.thread_id.clone(),
                post_id: p1.post_id.clone(),
                res_no: p1.res_no,
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                engine: "chibi-tts".to_string(),
                voice_id: "mio".to_string(),
                raw_body: "もう一度。".to_string(),
                speech_enabled: true,
                pushed_audio: None,
            })
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        let (stop_tx2, stop_rx2) = tokio::sync::watch::channel(false);
        let orch_cancel = Arc::clone(&orch);
        let cancel_waiter = tokio::spawn(async move {
            orch_cancel.wait_until_idle(stop_rx2, Duration::from_secs(5)).await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = stop_tx2.send(true);
        assert!(!cancel_waiter.await.unwrap());
        let _ = orch.report_result(&sp2, "cancelled".to_string(), Some(50), None);

        let _ = fs::remove_dir_all(&dir);
    }
}
