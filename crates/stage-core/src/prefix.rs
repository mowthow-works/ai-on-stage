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
- 2行目以降に本文を書いてください。舞台上の掛け合いなので、1発言は2〜4文程度でテンポよく話し、「[選択肢]」や箇条書きメニュー等の定型フッターは付けないでください。\n\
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
}
