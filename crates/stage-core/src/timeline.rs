use crate::emotion::strip_emotion_tags_for_speech;
use crate::store::{
    PostRecord, SpeechResultRecord, ThreadDetail, DEFAULT_SCENE_BACKGROUND_ID,
    DEFAULT_SCENE_BACKGROUND_KIND, DEFAULT_SCENE_DIM_OVERRIDE, DEFAULT_SCENE_SPEECH_MODE,
    SCENE_SCHEMA_VERSION,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const TIMELINE_SCHEMA_VERSION: u32 = 1;
pub const INTER_CUE_GAP_MS: u64 = 450;
pub const LIP_SYNC_STEP_MS: u64 = 60;
pub const MAX_LIP_SYNC_FRAMES_PER_CUE: usize = 200;

const FALLBACK_COLORS: &[&str] = &[
    "#38bdf8", "#fb923c", "#a78bfa", "#34d399", "#f472b6", "#facc15",
];

#[derive(Clone, Debug, Default)]
pub struct ParticipantVisualMeta {
    pub accent_color: String,
    pub voice_id: String,
    pub avatar_label: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TimelineParticipant {
    pub participant_id: String,
    pub display_name: String,
    pub accent_color: String,
    pub avatar_label: String,
    pub voice_id: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TimelineCue {
    pub cue_index: usize,
    pub post_id: String,
    pub res_no: u32,
    pub speaker: String,
    pub speaker_name: String,
    pub accent_color: String,
    pub voice_id: String,
    pub is_demo: bool,
    pub emotion_tags: Vec<String>,
    pub subtitle_text: String,
    pub body: String,
    pub start_ms: u64,
    pub duration_ms: u64,
    pub speech_status: Option<String>,
    pub speech_reason: Option<String>,
    pub lip_sync_step_ms: u64,
    pub lip_sync_track: Vec<u8>,
    pub background_theme: String,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TimelineStopped {
    pub reason: String,
    pub sub_reason: Option<String>,
    pub possible_sent: bool,
    pub detail: String,
    pub round: u32,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TimelineSceneState {
    pub schema_version: u32,
    pub background_kind: String,
    pub background_id: String,
    pub dim_override: String,
    #[serde(default = "default_blur_override_string")]
    pub blur_override: String,
    pub speech_display_mode: String,
    #[serde(default = "default_layout_preset_string")]
    pub layout_preset: String,
    #[serde(default)]
    pub cast_placements: Vec<crate::scene_layouts::CastPlacement>,
    #[serde(default)]
    pub log_layout: crate::scene_layouts::LogPanelLayout,
}

fn default_blur_override_string() -> String {
    crate::store::DEFAULT_SCENE_BLUR_OVERRIDE.to_string()
}

fn default_layout_preset_string() -> String {
    crate::store::DEFAULT_SCENE_LAYOUT_PRESET.to_string()
}

impl Default for TimelineSceneState {
    fn default() -> Self {
        Self {
            schema_version: SCENE_SCHEMA_VERSION,
            background_kind: DEFAULT_SCENE_BACKGROUND_KIND.to_string(),
            background_id: DEFAULT_SCENE_BACKGROUND_ID.to_string(),
            dim_override: DEFAULT_SCENE_DIM_OVERRIDE.to_string(),
            blur_override: crate::store::DEFAULT_SCENE_BLUR_OVERRIDE.to_string(),
            speech_display_mode: DEFAULT_SCENE_SPEECH_MODE.to_string(),
            layout_preset: crate::store::DEFAULT_SCENE_LAYOUT_PRESET.to_string(),
            cast_placements: Vec::new(),
            log_layout: crate::scene_layouts::LogPanelLayout::default(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TimelineSceneEvent {
    pub seq: u64,
    pub at_ms: u64,
    pub state: TimelineSceneState,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TimelineMembershipEvent {
    pub seq: u64,
    pub after_res_no: u32,
    pub participant_id: String,
    pub display_name: String,
    pub event_kind: String,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TimelineModeratorEvent {
    pub seq: u64,
    pub after_res_no: u32,
    pub moderator_id: String,
    pub moderator_name: String,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ReplayTimeline {
    pub schema_version: u32,
    pub thread_id: String,
    pub title: String,
    pub topic: String,
    pub mode: String,
    pub created_at: String,
    pub total_duration_ms: u64,
    pub total_post_count: usize,
    pub participants: Vec<TimelineParticipant>,
    pub cues: Vec<TimelineCue>,
    #[serde(default)]
    pub initial_scene: TimelineSceneState,
    #[serde(default)]
    pub scene_events: Vec<TimelineSceneEvent>,
    #[serde(default)]
    pub membership_events: Vec<TimelineMembershipEvent>,
    #[serde(default)]
    pub moderator_events: Vec<TimelineModeratorEvent>,
    pub stopped: Option<TimelineStopped>,
}

/// `#RGB` または `#RRGGBB` 形式の色コードのみ許可し、不正値はフォールバック色を返す。
pub fn sanitize_hex_color(raw: &str, fallback_seed: &str) -> String {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if (hex.len() == 3 || hex.len() == 6) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return trimmed.to_string();
        }
    }
    let idx = fallback_seed
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_add(b as usize))
        % FALLBACK_COLORS.len();
    FALLBACK_COLORS[idx].to_string()
}

/// voice_id を安全な短い識別子へ正規化する。
pub fn sanitize_voice_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "mio".to_string()
    } else {
        cleaned
    }
}

/// 感情タグ列からステージ背景テーマを決定する。
pub fn resolve_background_theme(emotion_tags: &[String]) -> &'static str {
    for tag in emotion_tags {
        match tag.as_str() {
            "serious" | "warning" | "alert" | "angry" | "sad" | "thinking" | "tense" => {
                return "serious_focus";
            }
            _ => {}
        }
    }
    for tag in emotion_tags {
        match tag.as_str() {
            "happy" | "gentle" | "excited" | "warm" | "joy" | "laugh" | "cheerful" => {
                return "warm_talk";
            }
            _ => {}
        }
    }
    "stage_dark"
}

/// 文字数ベースの発話時間推定（speech_result.duration_ms が無い場合のフォールバック）。
pub fn estimate_duration_ms(subtitle_text: &str) -> u64 {
    let char_count = subtitle_text.chars().count() as u64;
    (1200 + char_count.saturating_mul(130)).clamp(1500, 12_000)
}

/// 字幕テキストと再生時間から決定論的な口パク包絡（0..=10, 60ms刻み, 最大200フレーム）を生成する。
pub fn build_deterministic_lip_sync(subtitle_text: &str, duration_ms: u64) -> Vec<u8> {
    let raw_frames = ((duration_ms + LIP_SYNC_STEP_MS - 1) / LIP_SYNC_STEP_MS).max(1) as usize;
    let frame_count = raw_frames.min(MAX_LIP_SYNC_FRAMES_PER_CUE);
    let chars: Vec<char> = subtitle_text.chars().collect();
    if chars.is_empty() {
        return vec![0; frame_count];
    }

    let mut track = Vec::with_capacity(frame_count);
    for idx in 0..frame_count {
        if idx + 1 == frame_count && frame_count > 2 {
            track.push(0);
            continue;
        }
        let char_idx = (idx * chars.len()) / frame_count;
        let ch = chars[char_idx.min(chars.len() - 1)];
        let base: u8 = if ch.is_whitespace() {
            0
        } else if matches!(
            ch,
            '。' | '、' | '！' | '？' | '.' | ',' | '!' | '?' | '…' | '・' | '「' | '」' | '(' | ')' | '（' | '）'
        ) {
            1
        } else {
            let code = ch as u32;
            let wave = ((idx as u32).wrapping_mul(5).wrapping_add(code)) % 7;
            // 発話フレームは 4..=10 の範囲で自然な開閉リズムを作る
            let level = 4 + wave as u8;
            if idx % 4 == 3 {
                level.saturating_sub(2)
            } else {
                level
            }
        };
        let clamped = if idx == 0 && frame_count > 2 {
            base.min(5)
        } else {
            base.min(10)
        };
        track.push(clamped);
    }
    track
}

fn find_best_speech_result<'a>(
    post: &PostRecord,
    speech_results: &'a [SpeechResultRecord],
) -> Option<&'a SpeechResultRecord> {
    let mut fallback: Option<&'a SpeechResultRecord> = None;
    for sr in speech_results {
        if sr.post_id == post.post_id || (sr.res_no == post.res_no && sr.speaker == post.speaker) {
            if sr.status == "completed" && sr.duration_ms.unwrap_or(0) > 0 {
                return Some(sr);
            }
            fallback = Some(sr);
        }
    }
    fallback
}

/// JSONL正本の `ThreadDetail` から決定論的な振り返りタイムラインを構築する（読み取り専用）。
pub fn build_replay_timeline(
    detail: &ThreadDetail,
    visual_meta: &HashMap<String, ParticipantVisualMeta>,
) -> ReplayTimeline {
    let mut participants_map: HashMap<String, TimelineParticipant> = HashMap::new();
    let mut participant_order: Vec<String> = Vec::new();

    // thread_created に記録された参加者順を優先して登録
    for pid in &detail.meta.participants {
        let display_name = detail
            .meta
            .display_names
            .get(pid)
            .cloned()
            .unwrap_or_else(|| pid.clone());
        let vm = visual_meta.get(pid);
        let accent_color = sanitize_hex_color(
            vm.map(|v| v.accent_color.as_str()).unwrap_or(""),
            pid,
        );
        let voice_id = sanitize_voice_id(vm.map(|v| v.voice_id.as_str()).unwrap_or("mio"));
        let avatar_label = vm
            .map(|v| v.avatar_label.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(2).collect())
            .unwrap_or_else(|| {
                display_name
                    .chars()
                    .next()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "A".to_string())
            });
        participants_map.insert(
            pid.clone(),
            TimelineParticipant {
                participant_id: pid.clone(),
                display_name,
                accent_color,
                avatar_label,
                voice_id,
            },
        );
        participant_order.push(pid.clone());
    }

    // 途中参加イベント（thread_membership: joined）に登場した参加者も発言有無を問わず振り返り参加者へ登録
    for ev in &detail.membership_events {
        if ev.event_kind != "joined" || participants_map.contains_key(&ev.participant_id) {
            continue;
        }
        let pid = &ev.participant_id;
        let display_name = if !ev.display_name.trim().is_empty() {
            ev.display_name.clone()
        } else {
            detail
                .meta
                .display_names
                .get(pid)
                .cloned()
                .unwrap_or_else(|| pid.clone())
        };
        let vm = visual_meta.get(pid);
        let accent_color = sanitize_hex_color(
            vm.map(|v| v.accent_color.as_str()).unwrap_or(""),
            pid,
        );
        let voice_id = sanitize_voice_id(vm.map(|v| v.voice_id.as_str()).unwrap_or("mio"));
        let avatar_label = vm
            .map(|v| v.avatar_label.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(2).collect())
            .unwrap_or_else(|| {
                display_name
                    .chars()
                    .next()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "A".to_string())
            });
        participants_map.insert(
            pid.clone(),
            TimelineParticipant {
                participant_id: pid.clone(),
                display_name,
                accent_color,
                avatar_label,
                voice_id,
            },
        );
        participant_order.push(pid.clone());
    }

    let active_posts: Vec<&PostRecord> = detail.posts.iter().filter(|p| !p.retracted).collect();
    let mut cues: Vec<TimelineCue> = Vec::with_capacity(active_posts.len());
    let mut cursor_ms: u64 = 0;

    for (idx, post) in active_posts.iter().enumerate() {
        let vm = visual_meta.get(&post.speaker);
        let snapshot_voice = post
            .voice_snapshot
            .get("voice_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let voice_id = if !snapshot_voice.trim().is_empty() {
            sanitize_voice_id(snapshot_voice)
        } else if let Some(v) = vm {
            sanitize_voice_id(&v.voice_id)
        } else {
            "mio".to_string()
        };

        // 前提メモ（prefix_decision == "premise_note"）は舞台設定メモであり、
        // 話者が meta.participants（実際の舞台参加者）に含まれていない場合はステージ登場人物へ追加しない（Issue #50）。
        let accent_color = if post.prefix_decision == "premise_note"
            && !participants_map.contains_key(&post.speaker)
        {
            sanitize_hex_color(
                vm.map(|v| v.accent_color.as_str()).unwrap_or(""),
                &post.speaker,
            )
        } else {
            let entry = participants_map
                .entry(post.speaker.clone())
                .or_insert_with(|| {
                    participant_order.push(post.speaker.clone());
                    let accent_color = sanitize_hex_color(
                        vm.map(|v| v.accent_color.as_str()).unwrap_or(""),
                        &post.speaker,
                    );
                    let avatar_label = vm
                        .map(|v| v.avatar_label.trim())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.chars().take(2).collect())
                        .unwrap_or_else(|| {
                            post.speaker_name
                                .chars()
                                .next()
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "A".to_string())
                        });
                    TimelineParticipant {
                        participant_id: post.speaker.clone(),
                        display_name: post.speaker_name.clone(),
                        accent_color,
                        avatar_label,
                        voice_id: voice_id.clone(),
                    }
                });
            entry.accent_color.clone()
        };

        let stripped = strip_emotion_tags_for_speech(&post.body);
        let subtitle_text = if stripped.trim().is_empty() {
            post.body.trim().to_string()
        } else {
            stripped
        };

        let speech_rec = find_best_speech_result(post, &detail.speech_results);
        let duration_ms = speech_rec
            .and_then(|sr| sr.duration_ms)
            .filter(|ms| *ms > 0)
            .map(|ms| ms.clamp(600, 120_000))
            .unwrap_or_else(|| estimate_duration_ms(&subtitle_text));

        let speech_status = post
            .speech_status
            .clone()
            .or_else(|| speech_rec.map(|sr| sr.status.clone()));
        let speech_reason = post
            .speech_reason
            .clone()
            .or_else(|| speech_rec.and_then(|sr| sr.reason.clone()));

        let lip_sync_track = build_deterministic_lip_sync(&subtitle_text, duration_ms);
        let background_theme = resolve_background_theme(&post.emotion_tags).to_string();

        cues.push(TimelineCue {
            cue_index: idx,
            post_id: post.post_id.clone(),
            res_no: post.res_no,
            speaker: post.speaker.clone(),
            speaker_name: post.speaker_name.clone(),
            accent_color,
            voice_id,
            is_demo: post.is_demo,
            emotion_tags: post.emotion_tags.clone(),
            subtitle_text,
            body: post.body.clone(),
            start_ms: cursor_ms,
            duration_ms,
            speech_status,
            speech_reason,
            lip_sync_step_ms: LIP_SYNC_STEP_MS,
            lip_sync_track,
            background_theme,
            created_at: post.created_at.clone(),
        });

        cursor_ms = cursor_ms
            .saturating_add(duration_ms)
            .saturating_add(INTER_CUE_GAP_MS);
    }

    let total_duration_ms = cues
        .last()
        .map(|c| c.start_ms.saturating_add(c.duration_ms))
        .unwrap_or(0);

    let participants = participant_order
        .into_iter()
        .filter_map(|pid| participants_map.remove(&pid))
        .collect();

    let stopped = detail.stopped.as_ref().map(|s| TimelineStopped {
        reason: s.reason.clone(),
        sub_reason: s.sub_reason.clone(),
        possible_sent: s.possible_sent,
        detail: s.detail.clone(),
        round: s.round,
        created_at: s.created_at.clone(),
    });

    // scene_changed イベントを壁時計ではなく seq 順と再生キュークロックへ決定論的に対応付ける
    let mut initial_scene = TimelineSceneState::default();
    let mut scene_events: Vec<TimelineSceneEvent> = Vec::with_capacity(detail.scene_events.len());
    let first_post_seq = active_posts.first().map(|p| p.seq);

    for sc in &detail.scene_events {
        let state = TimelineSceneState {
            schema_version: sc.schema_version,
            background_kind: sc.background_kind.clone(),
            background_id: sc.background_id.clone(),
            dim_override: sc.dim_override.clone(),
            blur_override: sc.blur_override.clone(),
            speech_display_mode: sc.speech_display_mode.clone(),
            layout_preset: sc.layout_preset.clone(),
            cast_placements: sc.cast_placements.clone(),
            log_layout: sc.log_layout.clone(),
        };
        let at_ms = match first_post_seq {
            None => {
                initial_scene = state.clone();
                0
            }
            Some(first_seq) if sc.seq < first_seq => {
                initial_scene = state.clone();
                0
            }
            Some(_) => {
                // sc.seq より前に位置する最後の post を探し、そのキュー終了直後を切替時刻とする
                let mut prev_cue_idx: Option<usize> = None;
                for (i, post) in active_posts.iter().enumerate() {
                    if post.seq < sc.seq {
                        prev_cue_idx = Some(i);
                    } else {
                        break;
                    }
                }
                match prev_cue_idx {
                    Some(i) => cues
                        .get(i)
                        .map(|c| c.start_ms.saturating_add(c.duration_ms))
                        .unwrap_or(total_duration_ms),
                    None => 0,
                }
            }
        };
        scene_events.push(TimelineSceneEvent {
            seq: sc.seq,
            at_ms,
            state,
        });
    }

    let membership_events: Vec<TimelineMembershipEvent> = detail
        .membership_events
        .iter()
        .map(|ev| TimelineMembershipEvent {
            seq: ev.seq,
            after_res_no: ev.after_res_no,
            participant_id: ev.participant_id.clone(),
            display_name: ev.display_name.clone(),
            event_kind: ev.event_kind.clone(),
            created_at: ev.created_at.clone(),
        })
        .collect();
    let moderator_events: Vec<TimelineModeratorEvent> = detail
        .moderator_events
        .iter()
        .map(|ev| TimelineModeratorEvent {
            seq: ev.seq,
            after_res_no: ev.after_res_no,
            moderator_id: ev.moderator_id.clone(),
            moderator_name: ev.moderator_name.clone(),
            created_at: ev.created_at.clone(),
        })
        .collect();

    ReplayTimeline {
        schema_version: TIMELINE_SCHEMA_VERSION,
        thread_id: detail.meta.thread_id.clone(),
        title: detail.meta.title.clone(),
        topic: detail.meta.topic.clone(),
        mode: detail.meta.mode.clone(),
        created_at: detail.meta.created_at.clone(),
        total_duration_ms,
        total_post_count: active_posts.len(),
        participants,
        cues,
        initial_scene,
        scene_events,
        membership_events,
        moderator_events,
        stopped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ConversationStore, NewPostInput, NewSpeechResultInput};
    use serde_json::json;
    use std::fs;
    use uuid::Uuid;

    fn temp_store() -> (ConversationStore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("aionstage_tl_{}", Uuid::new_v4().simple()));
        (ConversationStore::new(dir.clone()), dir)
    }

    #[test]
    fn builds_deterministic_timeline_with_speech_duration_and_fallback() {
        let (store, dir) = temp_store();
        let mut names = HashMap::new();
        names.insert("p_mio".to_string(), "ミオ".to_string());
        names.insert("p_yamato".to_string(), "ヤマト".to_string());
        let meta = store
            .create_thread(
                "タイムライン検証",
                "stage_relay",
                vec!["p_mio".to_string(), "p_yamato".to_string()],
                names,
                3,
                json!({}),
            )
            .unwrap();

        let p1 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: Some("p_yamato".to_string()),
                reply_to_post_id: None,
                mentions: vec![],
                body: "[happy] こんにちは！テスト発言だよ。".to_string(),
                raw_text: "[happy] こんにちは！テスト発言だよ。".to_string(),
                voice_snapshot: json!({ "engine": "chibi-tts", "voice_id": "mio" }),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: true,
                source_kind: "local_demo".to_string(),
            })
            .unwrap();

        store
            .append_speech_result(NewSpeechResultInput {
                thread_id: meta.thread_id.clone(),
                post_id: p1.post_id.clone(),
                res_no: p1.res_no,
                speaker: "p_mio".to_string(),
                engine: "chibi-tts".to_string(),
                voice_id: "mio".to_string(),
                speech_started_at: None,
                speech_ended_at: None,
                duration_ms: Some(2400),
                status: "completed".to_string(),
                reason: None,
            })
            .unwrap();

        let _p2 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_yamato".to_string(),
                speaker_name: "ヤマト".to_string(),
                target: Some("p_mio".to_string()),
                reply_to_post_id: Some(p1.post_id.clone()),
                mentions: vec![],
                body: "[serious] 了解。音声なしフォールバック時間を確認しよう。".to_string(),
                raw_text: "[serious] 了解。音声なしフォールバック時間を確認しよう。".to_string(),
                voice_snapshot: json!({ "engine": "chibi-tts", "voice_id": "yamato" }),
                speech_enabled: false,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();

        let detail = store.load_thread(&meta.thread_id).unwrap();
        let tl = build_replay_timeline(&detail, &HashMap::new());
        assert_eq!(tl.schema_version, TIMELINE_SCHEMA_VERSION);
        assert_eq!(tl.cues.len(), 2);
        assert_eq!(tl.cues[0].start_ms, 0);
        assert_eq!(tl.cues[0].duration_ms, 2400);
        assert_eq!(tl.cues[0].subtitle_text, "こんにちは！テスト発言だよ。");
        assert_eq!(tl.cues[0].background_theme, "warm_talk");
        assert_eq!(tl.cues[0].voice_id, "mio");

        assert_eq!(tl.cues[1].start_ms, 2400 + INTER_CUE_GAP_MS);
        assert_eq!(
            tl.cues[1].duration_ms,
            estimate_duration_ms(&tl.cues[1].subtitle_text)
        );
        assert_eq!(tl.cues[1].background_theme, "serious_focus");
        assert_eq!(tl.cues[1].voice_id, "yamato");
        assert_eq!(
            tl.total_duration_ms,
            tl.cues[1].start_ms + tl.cues[1].duration_ms
        );

        for cue in &tl.cues {
            assert!(!cue.lip_sync_track.is_empty());
            assert!(cue.lip_sync_track.len() <= MAX_LIP_SYNC_FRAMES_PER_CUE);
            assert!(cue.lip_sync_track.iter().all(|v| *v <= 10));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitizes_colors_against_css_injection() {
        assert_eq!(sanitize_hex_color("#ff6600", "a"), "#ff6600");
        assert_eq!(sanitize_hex_color("#0af", "a"), "#0af");
        let safe = sanitize_hex_color("red; background:url(javascript:alert(1))", "p_1");
        assert!(safe.starts_with('#'));
        assert_eq!(safe.len(), 7);
    }

    #[test]
    fn maps_scene_changed_events_deterministically_to_replay_clock() {
        let (store, dir) = temp_store();
        let meta = store
            .create_thread("場面タイムライン検証", "stage_relay", vec![], HashMap::new(), 3, json!({}))
            .unwrap();

        // 1. 最初の投稿より前の初期場面変更 → initial_scene および at_ms = 0
        store
            .append_scene_changed(crate::store::NewSceneChangeInput {
                thread_id: meta.thread_id.clone(),
                background_kind: "preset".to_string(),
                background_id: "preset_warm_lounge".to_string(),
                dim_override: "auto".to_string(),
                blur_override: "off".to_string(),
                speech_display_mode: "bubble".to_string(),
                layout_preset: "auto_even".to_string(),
                cast_placements: vec![],
                log_layout: crate::scene_layouts::LogPanelLayout::default(),
                actor: "human".to_string(),
            })
            .unwrap();

        // 2. 1レス目（duration_ms = 2000）
        let p1 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_mio".to_string(),
                speaker_name: "ミオ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "1レス目".to_string(),
                raw_text: "1レス目".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: true,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: true,
                source_kind: "local_demo".to_string(),
            })
            .unwrap();
        store
            .append_speech_result(NewSpeechResultInput {
                thread_id: meta.thread_id.clone(),
                post_id: p1.post_id.clone(),
                res_no: p1.res_no,
                speaker: "p_mio".to_string(),
                engine: "chibi-tts".to_string(),
                voice_id: "mio".to_string(),
                speech_started_at: None,
                speech_ended_at: None,
                duration_ms: Some(2000),
                status: "completed".to_string(),
                reason: None,
            })
            .unwrap();

        // 3. 1レス目と2レス目の間に場面切替 → at_ms = 2000（cue[0] 終了直後）
        store
            .append_scene_changed(crate::store::NewSceneChangeInput {
                thread_id: meta.thread_id.clone(),
                background_kind: "preset".to_string(),
                background_id: "preset_daylight_sky".to_string(),
                dim_override: "strong".to_string(),
                blur_override: "light".to_string(),
                speech_display_mode: "subtitle".to_string(),
                layout_preset: "custom".to_string(),
                cast_placements: vec![crate::scene_layouts::CastPlacement {
                    participant_id: "p_mio".to_string(),
                    display_name_hint: Some("ミオ".to_string()),
                    x_pct: 0.25,
                    y_pct: 0.90,
                    scale: 1.2,
                    z_index: 4,
                    display_mode: "bust".to_string(),
                }],
                log_layout: crate::scene_layouts::LogPanelLayout {
                    mode: "floating".to_string(),
                    open: true,
                    dock_size: 390,
                    float_x_pct: 0.55,
                    float_y_pct: 0.12,
                    float_w_pct: 0.36,
                    float_h_pct: 0.65,
                },
                actor: "human".to_string(),
            })
            .unwrap();

        // 4. 2レス目
        store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_yamato".to_string(),
                speaker_name: "ヤマト".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "2レス目".to_string(),
                raw_text: "2レス目".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: false,
                prefix_decision: "direct_post".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: true,
                source_kind: "local_demo".to_string(),
            })
            .unwrap();

        let detail = store.load_thread(&meta.thread_id).unwrap();
        let tl = build_replay_timeline(&detail, &HashMap::new());
        assert_eq!(tl.initial_scene.background_id, "preset_warm_lounge");
        assert_eq!(tl.initial_scene.speech_display_mode, "bubble");
        assert_eq!(tl.scene_events.len(), 2);
        assert_eq!(tl.scene_events[0].at_ms, 0);
        assert_eq!(tl.scene_events[1].at_ms, 2000);
        assert_eq!(tl.scene_events[1].state.background_id, "preset_daylight_sky");
        assert_eq!(tl.scene_events[1].state.dim_override, "strong");
        assert_eq!(tl.scene_events[1].state.blur_override, "light");
        assert_eq!(tl.scene_events[1].state.speech_display_mode, "subtitle");
        assert_eq!(tl.scene_events[1].state.layout_preset, "custom");
        assert_eq!(tl.scene_events[1].state.cast_placements.len(), 1);
        assert_eq!(tl.scene_events[1].state.log_layout.mode, "floating");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn premise_note_from_non_participant_does_not_add_phantom_stage_avatar_and_keeps_accent_color()
    {
        let dir = std::env::temp_dir().join(format!(
            "ai_on_stage_tl_premise_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let store = ConversationStore::new(dir.clone());
        let mut names = HashMap::new();
        names.insert("p_lucky".to_string(), "ラッキー".to_string());
        names.insert("p_agy".to_string(), "Antigravity".to_string());
        // p_human（あなた）は舞台に不参加
        let meta = store
            .create_thread(
                "前提メモ検証",
                "stage_relay",
                vec!["p_lucky".to_string(), "p_agy".to_string()],
                names,
                10,
                json!({}),
            )
            .unwrap();

        // 1レス目に前提メモ（p_human / premise_note）
        store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_human".to_string(),
                speaker_name: "あなた".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "issue #43 の前提メモです".to_string(),
                raw_text: "issue #43 の前提メモです".to_string(),
                voice_snapshot: json!({ "engine": "none", "voice_id": "" }),
                speech_enabled: false,
                prefix_decision: "premise_note".to_string(),
                detected_first_line: String::new(),
                round: 0,
                idempotency_key: None,
                is_demo: false,
                source_kind: "direct".to_string(),
            })
            .unwrap();

        // 2レス目に実際の参加者の発言
        store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_lucky".to_string(),
                speaker_name: "ラッキー".to_string(),
                target: Some("p_agy".to_string()),
                reply_to_post_id: None,
                mentions: vec!["p_agy".to_string()],
                body: "議論しよう".to_string(),
                raw_text: "議論しよう".to_string(),
                voice_snapshot: json!({}),
                speech_enabled: true,
                prefix_decision: "structured_next_speaker".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "mascot_mcp".to_string(),
            })
            .unwrap();

        let detail = store.load_thread(&meta.thread_id).unwrap();
        let mut visual_meta = HashMap::new();
        visual_meta.insert(
            "p_human".to_string(),
            ParticipantVisualMeta {
                accent_color: "#0ea5e9".to_string(),
                voice_id: String::new(),
                avatar_label: "あ".to_string(),
            },
        );
        let tl = build_replay_timeline(&detail, &visual_meta);

        // 舞台登場人物（participants）には p_human が追加されない
        assert_eq!(tl.participants.len(), 2);
        assert!(tl.participants.iter().all(|p| p.participant_id != "p_human"));

        // 1レス目のキュー自体は残り、accent_color も補完される
        assert_eq!(tl.cues.len(), 2);
        assert_eq!(tl.cues[0].speaker, "p_human");
        assert_eq!(tl.cues[0].accent_color, "#0ea5e9");

        // visual_meta が空でもフォールバック色が付く
        let tl_no_meta = build_replay_timeline(&detail, &HashMap::new());
        assert!(tl_no_meta.cues[0].accent_color.starts_with('#'));
        assert!(tl_no_meta.participants.iter().all(|p| p.participant_id != "p_human"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue56_membership_and_moderator_events_integrate_with_replay_without_consuming_res_no() {
        let dir = std::env::temp_dir().join(format!(
            "ai_on_stage_tl_issue56_{}",
            Uuid::new_v4().simple()
        ));
        let store = ConversationStore::new(dir.clone());
        let mut names = HashMap::new();
        names.insert("p_a".to_string(), "アリス".to_string());
        names.insert("p_b".to_string(), "ボブ".to_string());

        let meta = store
            .create_thread(
                "途中参加と司会交代テスト",
                "stage_relay",
                vec!["p_a".to_string(), "p_b".to_string()],
                names,
                6,
                json!({}),
            )
            .unwrap();
        store.append_moderator_assigned(&meta.thread_id, "p_a", "アリス").unwrap();
        let p1 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_a".to_string(),
                speaker_name: "アリス".to_string(),
                target: Some("p_b".to_string()),
                reply_to_post_id: None,
                mentions: vec![],
                body: "開始します".to_string(),
                raw_text: "開始します".to_string(),
                voice_snapshot: json!({ "voice_id": "mio" }),
                speech_enabled: true,
                prefix_decision: "structured".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "mcp_board".to_string(),
            })
            .unwrap();
        assert_eq!(p1.res_no, 1);

        // 途中参加（未発言）と途中退出・司会交代を記録（res_no は消費しない）
        let m_join = store
            .append_thread_membership(&meta.thread_id, "p_c", "キャロル", "joined", "ui")
            .unwrap();
        assert_eq!(m_join.after_res_no, 1);
        store.append_moderator_assigned(&meta.thread_id, "p_b", "ボブ").unwrap();
        let m_leave = store
            .append_thread_membership(&meta.thread_id, "p_a", "アリス", "left", "ui")
            .unwrap();
        assert_eq!(m_leave.after_res_no, 1);

        let p2 = store
            .append_post(NewPostInput {
                thread_id: meta.thread_id.clone(),
                speaker: "p_b".to_string(),
                speaker_name: "ボブ".to_string(),
                target: None,
                reply_to_post_id: None,
                mentions: vec![],
                body: "引き継ぎます".to_string(),
                raw_text: "引き継ぎます".to_string(),
                voice_snapshot: json!({ "voice_id": "yamato" }),
                speech_enabled: true,
                prefix_decision: "structured".to_string(),
                detected_first_line: String::new(),
                round: 1,
                idempotency_key: None,
                is_demo: false,
                source_kind: "mcp_board".to_string(),
            })
            .unwrap();
        assert_eq!(p2.res_no, 2);

        let detail = store.load_thread(&meta.thread_id).unwrap();
        assert_eq!(detail.membership_events.len(), 2);
        assert_eq!(detail.moderator_events.len(), 2);

        let tl = build_replay_timeline(&detail, &HashMap::new());
        // 未発言の途中参加者 p_c も振り返り参加者に含まれる
        let pids: Vec<&str> = tl.participants.iter().map(|p| p.participant_id.as_str()).collect();
        assert_eq!(pids, vec!["p_a", "p_b", "p_c"]);
        assert_eq!(tl.membership_events.len(), 2);
        assert_eq!(tl.moderator_events.len(), 2);
        assert_eq!(tl.cues.len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }
}
