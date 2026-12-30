use serde::{Deserialize, Serialize};

/// リレー宛先候補（動的参加者配列から構築する）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefixTarget {
    pub participant_id: String,
    /// 完全一致を許可する 1 行目 Prefix 文字列一覧（例: "Museに返信して", "ミオに返信して"）
    pub exact_prefixes: Vec<String>,
}

impl PrefixTarget {
    pub fn from_display_name(participant_id: impl Into<String>, display_name: &str) -> Self {
        let pid = participant_id.into();
        let exact = format!("{}に返信して", display_name.trim());
        Self {
            participant_id: pid,
            exact_prefixes: vec![exact],
        }
    }
}

/// リレー開始前の Prefix 一意性検査（空 Prefix や複数参加者間の衝突は fail-closed で拒否）。
pub fn validate_unique_prefix_targets(targets: &[PrefixTarget]) -> Result<(), String> {
    if targets.len() < 2 {
        return Err("リレー会話には can_relay=true の参加者が 2 名以上必要です".to_string());
    }
    let mut seen: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for t in targets {
        if t.exact_prefixes.is_empty() {
            return Err(format!("参加者 {} に有効な Prefix がありません", t.participant_id));
        }
        for p in &t.exact_prefixes {
            let trimmed = p.trim();
            if trimmed.is_empty() || trimmed != p || p.contains('\n') || p.contains('\r') {
                return Err(format!(
                    "参加者 {} の Prefix に空白・改行または空文字が含まれています",
                    t.participant_id
                ));
            }
            if let Some(&prev_pid) = seen.get(p.as_str()) {
                if prev_pid != t.participant_id {
                    return Err(format!(
                        "Prefix「{}」が複数参加者（{} / {}）で衝突しています",
                        p, prev_pid, t.participant_id
                    ));
                }
            } else {
                seen.insert(p.as_str(), t.participant_id.as_str());
            }
        }
    }
    Ok(())
}

/// 動的参加者対応リレープロンプト生成（方式 B：初回のみ厳密 Prefix 手順を同梱、2 ターン目以降は話者見出し＋本文）。
pub fn build_relay_prompt(
    recipient_name: &str,
    partner_id: &str,
    partner_name: &str,
    available_targets: &[(String, String)],
    topic: &str,
    incoming_body: Option<&str>,
    is_first_for_recipient: bool,
    round: u32,
    max_rounds: u32,
) -> String {
    if is_first_for_recipient {
        let target_list: String = available_targets
            .iter()
            .map(|(_, name)| format!("「{}に返信して」", name))
            .collect::<Vec<_>>()
            .join(" / ");
        let mut s = format!(
            "【AI on Stage 会話リレー開始（各参加者 最大{}回）】\n\
あなた（{}）は舞台の参加者としてお題について会話します。以下のルールを厳守してください。\n\
- 他の参加者へ続けて返してほしい時だけ、返信の1行目に相手の合図（{}）を完全一致で1行だけ書いてください。\n\
- 1行目は完全一致のみ有効です（前後の空白・句読点・装飾・引用符は付けないでください）。\n\
- 2行目以降に本文を書いてください。舞台上の掛け合いなので、1発言は2〜4文（目安150文字以内）で簡潔に話し、箇条書き・見出し・番号リスト・「[選択肢]」や「次はどれにしますか？」等の提案・質問メニュー・定型フッターは一切付けず、会話のセリフ本文のみを返してください。\n\
- 表情と声色を切り替える感情タグ（[happy] / [gentle] / [serious] / [surprised] / [sad] / [neutral]）を、2行目以降の文頭や気持ちが変わる文の頭に自然に混ぜて使えます（例: [happy] なるほど！ [serious] ただ、ここは注意が必要だね。）。\n\
- 会話を終えたい時は、1行目に合図を付けずに締めくくってください（合図が無ければ安全終了します）。\n\
\n\
【お題】\n{}",
            max_rounds, recipient_name, target_list, topic
        );
        if let Some(body) = incoming_body {
            s.push_str(&format!(
                "\n\n【{}（{}）からの発言（{}/{}巡目）】\n{}",
                partner_name, partner_id, round, max_rounds, body
            ));
        } else {
            s.push_str(&format!(
                "\n\nあなたは先攻です（1/{}巡目）。まずはお題について話し始めてください。",
                max_rounds
            ));
        }
        s
    } else {
        let body = incoming_body.unwrap_or(topic);
        format!(
            "【{}（{}）からの返信（{}/{}巡目）】\n{}",
            partner_name, partner_id, round, max_rounds, body
        )
    }
}

/// ブロードキャスト未読発言の簡易スニペット（司会制リレープロンプト用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BroadcastPostSnippet {
    pub res_no: u32,
    pub speaker: String,
    pub speaker_name: String,
    pub body: String,
}

/// ユーザーがカスタマイズ可能なリレー会話スタイルルールの上限文字数。
pub const MAX_CUSTOM_RELAY_STYLE_PROMPT_CHARS: usize = 1200;

/// リレー会話開始時に各 AI へ渡される既定の話し方・スタイルルール（システム必須プロトコルとは分離）。
pub const DEFAULT_RELAY_STYLE_PROMPT: &str = "\
- 1発言は2〜4文（目安150文字以内）でテンポよく簡潔に話してください。箇条書き・見出し・番号リスト・「[選択肢]」や「次はどれにしますか？」「以下の候補から選んでください」等の提案メニュー・定型フッターは一切付けず、会話のセリフ本文のみを返してください。\n\
- 感情タグ（[happy] / [gentle] / [serious] / [surprised] / [sad] / [neutral]）を文頭や気持ちが変わる文頭に自然に混ぜて使えます。";

/// カスタム会話スタイルプロンプトを検証・正規化する。
/// - 改行を `\n` に統一し前後空白を除去する。
/// - 空欄の場合は `Ok(None)`（既定プロンプトへフォールバック）。
/// - `MAX_CUSTOM_RELAY_STYLE_PROMPT_CHARS` 超過時はエラーを返す。
pub fn normalize_custom_relay_style_prompt(raw: &str) -> Result<Option<String>, String> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let char_count = trimmed.chars().count();
    if char_count > MAX_CUSTOM_RELAY_STYLE_PROMPT_CHARS {
        return Err(format!(
            "会話プロンプトは最大 {} 文字以内で入力してください（現在 {} 文字）",
            MAX_CUSTOM_RELAY_STYLE_PROMPT_CHARS, char_count
        ));
    }
    Ok(Some(trimmed.to_string()))
}

pub const DEFAULT_BROADCAST_MAX_POSTS: usize = 20;
pub const DEFAULT_BROADCAST_MAX_CHARS: usize = 3000;
pub const MIN_BROADCAST_GUARANTEED_POSTS: usize = 3;

/// ブロードキャスト未読発言を「直近最大 `max_posts` 件 かつ 総文字数 `max_chars` 以内」へ調整する。
/// 長文発言が続いてトークンが膨張するのを防ぎつつ、最新発言を優先して最低 `MIN_BROADCAST_GUARANTEED_POSTS` 件は保持する。
pub fn trim_broadcast_snippets_for_prompt(
    snippets: &[BroadcastPostSnippet],
    max_posts: usize,
    max_chars: usize,
) -> Vec<BroadcastPostSnippet> {
    if snippets.is_empty() || max_posts == 0 {
        return Vec::new();
    }
    let start_idx = snippets.len().saturating_sub(max_posts);
    let recent = &snippets[start_idx..];
    let mut kept_rev: Vec<BroadcastPostSnippet> = Vec::new();
    let mut used_chars: usize = 0;

    for item in recent.iter().rev() {
        let item_chars = item.speaker_name.chars().count() + item.body.chars().count() + 16;
        if kept_rev.len() >= MIN_BROADCAST_GUARANTEED_POSTS
            && used_chars.saturating_add(item_chars) > max_chars
        {
            break;
        }
        used_chars = used_chars.saturating_add(item_chars);
        kept_rev.push(item.clone());
    }
    kept_rev.reverse();
    kept_rev
}

/// Issue #17（v0.2 Phase 2）司会制＋ブロードキャスト未読まとめ配信用プロンプト生成（既定スタイル版）。
#[allow(clippy::too_many_arguments)]
pub fn build_moderated_relay_prompt(
    recipient_name: &str,
    is_moderator: bool,
    moderator_name: &str,
    available_targets: &[(String, String)],
    topic: &str,
    unread_posts: &[BroadcastPostSnippet],
    is_first_for_recipient: bool,
    round: u32,
    max_rounds: u32,
    remaining_turns: u32,
    supports_structured_routing: bool,
) -> String {
    build_moderated_relay_prompt_with_style(
        recipient_name,
        is_moderator,
        moderator_name,
        available_targets,
        topic,
        unread_posts,
        is_first_for_recipient,
        round,
        max_rounds,
        remaining_turns,
        supports_structured_routing,
        None,
    )
}

/// Issue #42：システム必須プロトコル制約（司会・指名・閉会・未読配信）を保護したうえで、
/// ユーザー編集可能な会話スタイルルール（`custom_style_prompt`）を差し込んでプロンプトを生成する。
#[allow(clippy::too_many_arguments)]
pub fn build_moderated_relay_prompt_with_style(
    recipient_name: &str,
    is_moderator: bool,
    moderator_name: &str,
    available_targets: &[(String, String)],
    topic: &str,
    unread_posts: &[BroadcastPostSnippet],
    is_first_for_recipient: bool,
    round: u32,
    max_rounds: u32,
    remaining_turns: u32,
    supports_structured_routing: bool,
    custom_style_prompt: Option<&str>,
) -> String {
    let mut s = String::new();

    if is_first_for_recipient {
        let target_pairs: String = available_targets
            .iter()
            .map(|(pid, name)| format!("{} ({})", name, pid))
            .collect::<Vec<_>>()
            .join(" / ");
        let prefix_list: String = available_targets
            .iter()
            .map(|(_, name)| format!("「{}に返信して」", name))
            .collect::<Vec<_>>()
            .join(" / ");

        if is_moderator {
            s.push_str(&format!(
                "【AI on Stage 司会（Moderator）として会話開始（目安 最大{}巡）】\n\
あなた（{}）はこのスレッドの「司会（Moderator）」です。お題の調停役として参加者に発言を振り、議論が一巡して十分に深まったら会話を締めくくる役割を持ちます。\n\
- 指名可能な参加者: {}\n",
                max_rounds, recipient_name, target_pairs
            ));
            if supports_structured_routing {
                s.push_str(&format!(
                    "- 次の参加者へ振る時: `board_post` に `action: \"continue\"` と `next_speaker: \"<参加者ID>\"` を指定してください（テキスト1行目合図 {} でのフォールバックも可）。\n\
- 会話を締めくくる時: `board_post` に `action: \"close\"` を指定し、`next_speaker` は指定せずにまとめ発言を書いてください。\n",
                    prefix_list
                ));
            } else {
                s.push_str(&format!(
                    "- 次の参加者へ振る時: 返信の1行目に相手の合図（{}）を完全一致で1行だけ書き、2行目以降に本文を書いてください。\n\
- 会話を締めくくる時: 1行目に合図を付けずにまとめ発言を書くと正常閉会します。\n",
                    prefix_list
                ));
            }
        } else {
            s.push_str(&format!(
                "【AI on Stage 参加者として発言（司会: {}）】\n\
あなた（{}）は舞台の参加者です。これまでの全員の発言（ブロードキャスト分）を踏まえて意見を述べてください。\n\
- 他の参加者へ直接振りたい時だけ指名してください（指名可能: {}）。\n",
                moderator_name, recipient_name, target_pairs
            ));
            if supports_structured_routing {
                s.push_str(&format!(
                    "- 指名する場合: `board_post` に `action: \"continue\"` と `next_speaker: \"<参加者ID>\"`（または1行目合図 {}）を指定してください。\n\
- 指名せずに発言した場合（`next_speaker` なし・合図なし）は、自動的に司会（{}）へ順番が戻ります。閉会（`action: \"close\"`）は司会専用です。\n",
                    prefix_list, moderator_name
                ));
            } else {
                s.push_str(&format!(
                    "- 他の参加者へ振る時は1行目に合図（{}）を完全一致で書いてください。1行目に合図を付けずに発言すると自動的に司会（{}）へ順番が戻ります。\n",
                    prefix_list, moderator_name
                ));
            }
        }

        let effective_style = custom_style_prompt
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .unwrap_or(DEFAULT_RELAY_STYLE_PROMPT);
        s.push_str(effective_style);
        s.push_str("\n\n【お題】\n");
        s.push_str(topic);
    }

    if unread_posts.is_empty() {
        if is_moderator {
            s.push_str(&format!(
                "\n\nあなたは司会です（{}/{}巡目）。お題を切り出して、最初の参加者を指名してください。",
                round, max_rounds
            ));
        } else {
            s.push_str(&format!(
                "\n\n【お題（{}/{}巡目）】\n{}",
                round, max_rounds, topic
            ));
        }
    } else {
        let header = if is_first_for_recipient {
            format!("\n\n【これまでの発言（ブロードキャスト・{}/{}巡目）】", round, max_rounds)
        } else if is_moderator {
            format!("【司会ターン：新着発言（ブロードキャスト・{}/{}巡目）】", round, max_rounds)
        } else {
            format!("【あなたへの指名：新着発言（ブロードキャスト・{}/{}巡目）】", round, max_rounds)
        };
        s.push_str(&header);
        for p in unread_posts {
            s.push_str(&format!(
                "\n#{} {}（{}）: {}",
                p.res_no, p.speaker_name, p.speaker, p.body
            ));
        }
        if is_first_for_recipient && is_moderator {
            s.push_str("\n\n【途中再開の進行ルール】これは途中停止からの再開です。お題を最初から言い直さず、これまでの発言を踏まえて新しい司会として会話の続きを進行してください。");
        }
    }

    // Muse レビュー反映：序盤〜中盤で焦って閉会しないよう、残り 5 ターン以下の終盤のみ司会へ段階通知する
    if is_moderator && remaining_turns <= 5 {
        s.push_str(&format!(
            "\n\n【進行目安】残りあと {} ターンです。議論が一巡していれば、そろそろまとめ・閉会へ進んでください。",
            remaining_turns
        ));
    }

    s
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayParseOutcome {
    Relay {
        target_participant_id: String,
        body: String,
        decision: String,
        detected_first_line: String,
    },
    Stop {
        decision: &'static str,
        detail: String,
        detected_first_line: String,
        body: String,
    },
}

/// 1 行目の完全一致だけを合図とし、前後空白・句読点・装飾・引用符・自己宛て・本文空・旧形式はすべて fail-closed で停止する。
pub fn parse_relay_reply(
    raw_text: &str,
    speaker_participant_id: &str,
    candidates: &[PrefixTarget],
) -> RelayParseOutcome {
    let normalized = raw_text.replace("\r\n", "\n").replace('\r', "\n");
    let (first_line, rest) = match normalized.split_once('\n') {
        Some((l1, r)) => (l1, r),
        None => (normalized.as_str(), ""),
    };

    // 複数候補に同一 Prefix が衝突した場合は曖昧なので fail-closed
    let mut exact_matches: Vec<&str> = Vec::new();
    for cand in candidates {
        if cand.exact_prefixes.iter().any(|p| !p.is_empty() && first_line == p) {
            exact_matches.push(cand.participant_id.as_str());
        }
    }

    if exact_matches.len() > 1 {
        return RelayParseOutcome::Stop {
            decision: "stop_ambiguous_target",
            detail: "同一の返信 Prefix が複数参加者に一致したため fail-closed で停止しました"
                .to_string(),
            detected_first_line: first_line.to_string(),
            body: normalized.trim().to_string(),
        };
    }

    if let Some(&target_id) = exact_matches.first() {
        if target_id == speaker_participant_id {
            return RelayParseOutcome::Stop {
                decision: "stop_self_addressed",
                detail: format!(
                    "発言者（{}）と宛先（{}）が同一の自己宛て Prefix のため停止しました",
                    speaker_participant_id, target_id
                ),
                detected_first_line: first_line.to_string(),
                body: rest.trim().to_string(),
            };
        }
        let body = rest.trim().to_string();
        if body.is_empty() {
            return RelayParseOutcome::Stop {
                decision: "stop_empty_body",
                detail: "Prefix 行のみで 2 行目以降の本文が空のため停止しました".to_string(),
                detected_first_line: first_line.to_string(),
                body: String::new(),
            };
        }
        return RelayParseOutcome::Relay {
            target_participant_id: target_id.to_string(),
            body,
            decision: format!("relay_to_{}", target_id),
            detected_first_line: first_line.to_string(),
        };
    }

    let looks_ambiguous = candidates.iter().any(|cand| {
        cand.exact_prefixes
            .iter()
            .any(|p| !p.is_empty() && first_line.contains(p.as_str()))
    }) || first_line.to_ascii_lowercase().contains("[[relay:");

    if looks_ambiguous {
        return RelayParseOutcome::Stop {
            decision: "stop_ambiguous_prefix",
            detail: "1行目に空白・句読点・装飾・引用符等を含む曖昧な Prefix のため停止しました"
                .to_string(),
            detected_first_line: first_line.to_string(),
            body: normalized.trim().to_string(),
        };
    }

    RelayParseOutcome::Stop {
        decision: "stop_no_prefix",
        detail: "1行目に有効な返信 Prefix が無いため会話を終了しました".to_string(),
        detected_first_line: first_line.to_string(),
        body: normalized.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_targets() -> Vec<PrefixTarget> {
        vec![
            PrefixTarget::from_display_name("p_mio", "ミオ"),
            PrefixTarget::from_display_name("p_yamato", "ヤマト"),
        ]
    }

    #[test]
    fn exact_match_relays_to_partner() {
        let targets = sample_targets();
        let res = parse_relay_reply("ヤマトに返信して\n今日はいい天気ですね！", "p_mio", &targets);
        assert_eq!(
            res,
            RelayParseOutcome::Relay {
                target_participant_id: "p_yamato".to_string(),
                body: "今日はいい天気ですね！".to_string(),
                decision: "relay_to_p_yamato".to_string(),
                detected_first_line: "ヤマトに返信して".to_string(),
            }
        );
    }

    #[test]
    fn fail_closed_on_ambiguous_self_empty_or_legacy() {
        let targets = sample_targets();

        // 空白・句読点・装飾は fail-closed
        for bad in [
            " ヤマトに返信して\n本文",
            "ヤマトに返信して。\n本文",
            "「ヤマトに返信して」\n本文",
            "[[relay:yamato]]\n本文",
        ] {
            match parse_relay_reply(bad, "p_mio", &targets) {
                RelayParseOutcome::Stop { decision, .. } => {
                    assert_eq!(decision, "stop_ambiguous_prefix", "case={}", bad);
                }
                other => panic!("expected ambiguous stop for {}, got {:?}", bad, other),
            }
        }

        // 自己宛て
        match parse_relay_reply("ミオに返信して\nひとりごと", "p_mio", &targets) {
            RelayParseOutcome::Stop { decision, .. } => assert_eq!(decision, "stop_self_addressed"),
            other => panic!("expected self addressed stop, got {:?}", other),
        }

        // 本文空
        match parse_relay_reply("ヤマトに返信して\n   ", "p_mio", &targets) {
            RelayParseOutcome::Stop { decision, .. } => assert_eq!(decision, "stop_empty_body"),
            other => panic!("expected empty body stop, got {:?}", other),
        }

        // Prefixなし
        match parse_relay_reply("ありがとう、楽しかったよ！", "p_mio", &targets) {
            RelayParseOutcome::Stop { decision, .. } => assert_eq!(decision, "stop_no_prefix"),
            other => panic!("expected no prefix stop, got {:?}", other),
        }
    }

    #[test]
    fn first_relay_prompt_guides_emotion_tags_and_concise_dialogue() {
        let targets = vec![("p_lucky".to_string(), "ラッキー".to_string())];
        let p1 = build_relay_prompt(
            "メガネ秘書",
            "p_lucky",
            "ラッキー",
            &targets,
            "テストお題",
            None,
            true,
            1,
            3,
        );
        for tag in ["[happy]", "[gentle]", "[serious]", "[surprised]", "[sad]", "[neutral]"] {
            assert!(p1.contains(tag), "missing tag {} in prompt", tag);
        }
        assert!(p1.contains("[選択肢]"));
        assert!(p1.contains("2〜4文"));

        let p2 = build_relay_prompt(
            "メガネ秘書",
            "p_lucky",
            "ラッキー",
            &targets,
            "テストお題",
            Some("次よろしく！"),
            false,
            2,
            3,
        );
        assert!(!p2.contains("[選択肢]"));
        assert!(p2.contains("次よろしく！"));
    }

    #[test]
    fn moderated_prompt_stages_remaining_turns_notice_at_five_or_less_and_guides_roles() {
        let targets = vec![
            ("p_bob".to_string(), "Bob".to_string()),
            ("p_carol".to_string(), "Carol".to_string()),
        ];
        // 残り 6 ターン（序盤〜中盤）は司会に進行目安を出さない（Muse レビュー反映）
        let mod_early = build_moderated_relay_prompt(
            "Alice",
            true,
            "Alice",
            &targets,
            "設計レビュー",
            &[],
            true,
            1,
            20,
            6,
            true,
        );
        assert!(mod_early.contains("司会（Moderator）"));
        assert!(mod_early.contains("action: \"close\""));
        assert!(mod_early.contains("next_speaker"));
        assert!(!mod_early.contains("【進行目安】"));

        // 残り 5 ターン以下になった終盤のみ進行目安を段階通知する
        let mod_late = build_moderated_relay_prompt(
            "Alice",
            true,
            "Alice",
            &targets,
            "設計レビュー",
            &[BroadcastPostSnippet {
                res_no: 2,
                speaker: "p_bob".to_string(),
                speaker_name: "Bob".to_string(),
                body: "賛成だよ".to_string(),
            }],
            false,
            3,
            20,
            5,
            true,
        );
        assert!(mod_late.contains("【進行目安】残りあと 5 ターン"));
        assert!(mod_late.contains("#2 Bob（p_bob）: 賛成だよ"));

        // 一般参加者にはブロードキャスト未読と「指名なし時は司会へ戻る」を案内し、残りターン警告は出さない
        let part = build_moderated_relay_prompt(
            "Bob",
            false,
            "Alice",
            &[("p_alice".to_string(), "Alice".to_string())],
            "設計レビュー",
            &[BroadcastPostSnippet {
                res_no: 1,
                speaker: "p_alice".to_string(),
                speaker_name: "Alice".to_string(),
                body: "Bobさん意見をどうぞ".to_string(),
            }],
            true,
            1,
            20,
            3,
            true,
        );
        assert!(part.contains("自動的に司会（Alice）へ順番が戻ります"));
        assert!(part.contains("#1 Alice（p_alice）: Bobさん意見をどうぞ"));
        assert!(!part.contains("【進行目安】"));
    }

    #[test]
    fn custom_relay_style_prompt_normalizes_protects_protocol_and_enforces_limit() {
        // 1. 空欄・空白のみは None（既定へフォールバック）
        assert_eq!(normalize_custom_relay_style_prompt("   \r\n\t  ").unwrap(), None);

        // 2. 改行正規化＆前後空白除去
        let norm = normalize_custom_relay_style_prompt("  関西弁で話して\r\n短めに！  ")
            .unwrap()
            .unwrap();
        assert_eq!(norm, "関西弁で話して\n短めに！");

        // 3. 上限超過はエラー
        let over = "あ".repeat(MAX_CUSTOM_RELAY_STYLE_PROMPT_CHARS + 1);
        assert!(normalize_custom_relay_style_prompt(&over).is_err());

        // 4. カスタム差し込み時も司会・指名・閉会プロトコル制約は保護される
        let prompt = build_moderated_relay_prompt_with_style(
            "Alice",
            true,
            "Alice",
            &[("p_bob".to_string(), "Bob".to_string())],
            "テストお題",
            &[],
            true,
            1,
            10,
            20,
            true,
            Some(&norm),
        );
        assert!(prompt.contains("関西弁で話して\n短めに！"));
        assert!(prompt.contains("action: \"continue\""));
        assert!(prompt.contains("action: \"close\""));
        assert!(prompt.contains("【お題】\nテストお題"));
        assert!(!prompt.contains("1発言は2〜4文（目安150文字以内）"));
    }

    #[test]
    fn resume_moderator_prompt_and_broadcast_char_budget_trimming() {
        let mut snippets = Vec::new();
        for i in 1..=10u32 {
            snippets.push(BroadcastPostSnippet {
                res_no: i,
                speaker: format!("p_{}", i),
                speaker_name: format!("話者{}", i),
                body: "あ".repeat(1200),
            });
        }
        // 総文字数上限 3000 を超えても最新最低 3 件は必ず保持される
        let trimmed = trim_broadcast_snippets_for_prompt(&snippets, 20, 3000);
        assert_eq!(trimmed.len(), MIN_BROADCAST_GUARANTEED_POSTS);
        assert_eq!(trimmed[0].res_no, 8);
        assert_eq!(trimmed[2].res_no, 10);

        // 途中再開の司会プロンプトにはお題言い直し防止の案内が含まれる
        let resume_prompt = build_moderated_relay_prompt_with_style(
            "ボブ",
            true,
            "ボブ",
            &[("p_alice".to_string(), "アリス".to_string())],
            "テストお題",
            &trimmed,
            true,
            1,
            10,
            20,
            false,
            None,
        );
        assert!(resume_prompt.contains("【途中再開の進行ルール】"));
        assert!(resume_prompt.contains("お題を最初から言い直さず"));
    }
}
