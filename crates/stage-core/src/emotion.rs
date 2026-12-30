use serde::{Deserialize, Serialize};

pub const MAX_SPEECH_SEGMENTS: usize = 16;
pub const MAX_SEGMENT_CHARS: usize = 120;
pub const CODE_BLOCK_FALLBACK_SPEECH: &str = "コードブロックを共有しました";

pub const KNOWN_EMOTION_TAGS: &[&str] = &[
    "neutral",
    "happy",
    "serious",
    "gentle",
    "surprised",
    "thinking",
    "sad",
    "angry",
    "excited",
    "warm",
    "joy",
    "laugh",
    "cheerful",
    "warning",
    "alert",
    "tense",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechSegment {
    pub index: usize,
    pub emotion: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_base64: Option<String>,
}

/// 1文の文字数に応じて実声レンダリング（render_speech）のタイムアウト秒数を決定する（8〜18秒）。
pub fn estimate_segment_render_timeout_secs(char_count: usize) -> u64 {
    (8 + (char_count as u64 + 14) / 15).clamp(8, 18)
}

pub fn is_known_emotion_tag(tag: &str) -> bool {
    KNOWN_EMOTION_TAGS.contains(&tag)
}

/// 本文に含まれる `[happy]` 等の感情タグを出現順（重複除去）で抽出する（フェンスドコードブロック内は無視）。
pub fn extract_emotion_tags(text: &str) -> Vec<String> {
    let (cleaned, _) = strip_fenced_code_blocks(text);
    let mut tags = Vec::new();
    let bytes = cleaned.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(rel_end) = cleaned[i + 1..].find(']') {
                let candidate = &cleaned[i + 1..i + 1 + rel_end];
                if is_valid_emotion_tag(candidate) {
                    let tag = candidate.to_string();
                    if !tags.contains(&tag) {
                        tags.push(tag);
                    }
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        i += 1;
    }
    tags
}

/// 読み上げ用に `[happy]` 等の感情タグを除去したテキストを返す。
pub fn strip_emotion_tags_for_speech(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(rel_end) = text[i + 1..].find(']') {
                let candidate = &text[i + 1..i + 1 + rel_end];
                if is_valid_emotion_tag(candidate) {
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 発言本文を「文＋感情タグ」単位の `SpeechSegment` 配列へ決定論的に分割する単一正本。
///
/// 規則:
/// - フェンスドコードブロック（```...```）は読み上げから省略（全体がコードのみなら代替文を1件返す）。
/// - インラインコード（`...`）はバッククォートを外し、内部の `[tag]` や `.` は境界扱いしない。
/// - Markdown引用（行頭 `> `）は先頭 `>` を除去し、改行境界で自然に読み上げる（掲示板アンカー `>>1` は保護）。
/// - 感情タグ `[a-z_-]{1,24}` は読み上げから常に除去し、既知タグなら現行感情を切替、未知タグなら `neutral` へ落とす。
/// - 文頭にタグが無ければ `neutral` から開始し、途中のタグで感情を切り替える。
/// - 句点・感嘆/疑問符（`。！？!?`）および改行で分割し、括弧内や小数点・URL・ファイル名の `.` では切らない。
/// - 120文字超の長文は読点・空白・上限長で安全分割し、最大16セグメントへ収める。
pub fn split_speech_segments(raw: &str) -> Vec<SpeechSegment> {
    let (without_code, had_code_block) = strip_fenced_code_blocks(raw);
    let mut segments: Vec<SpeechSegment> = Vec::new();
    let mut current_emotion = "neutral".to_string();

    for raw_line in without_code.lines() {
        let line = strip_markdown_quote_prefix(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        let mut buf = String::new();
        let mut in_inline_code = false;
        let mut bracket_depth: usize = 0;

        let mut i = 0usize;
        let bytes = line.as_bytes();
        while i < bytes.len() {
            // インラインコード切替（残りに閉じバッククォートがある場合のみ開く）
            if bytes[i] == b'`' {
                if in_inline_code {
                    in_inline_code = false;
                    i += 1;
                    continue;
                } else if line[i + 1..].contains('`') {
                    in_inline_code = true;
                    i += 1;
                    continue;
                }
            }

            // 感情タグ境界（インラインコード外のみ）
            if !in_inline_code && bytes[i] == b'[' {
                if let Some(rel_end) = line[i + 1..].find(']') {
                    let candidate = &line[i + 1..i + 1 + rel_end];
                    if is_valid_emotion_tag(candidate) {
                        flush_segment_with_length_guard(&mut segments, &mut buf, &current_emotion);
                        current_emotion = if is_known_emotion_tag(candidate) {
                            candidate.to_string()
                        } else {
                            "neutral".to_string()
                        };
                        i += rel_end + 2;
                        continue;
                    }
                }
            }

            let ch = line[i..].chars().next().unwrap();
            let ch_len = ch.len_utf8();

            if !in_inline_code {
                if matches!(ch, '「' | '『' | '（' | '(') {
                    bracket_depth = bracket_depth.saturating_add(1);
                    buf.push(ch);
                    i += ch_len;
                    continue;
                }
                if matches!(ch, '」' | '』' | '）' | ')') {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    buf.push(ch);
                    i += ch_len;
                    continue;
                }

                // 句点・感嘆/疑問符（括弧外）
                let is_ja_or_exclam_end = matches!(ch, '。' | '！' | '？' | '!' | '?');
                let is_ascii_period_end = ch == '.' && is_sentence_ending_ascii_period(line, i);

                if bracket_depth == 0 && (is_ja_or_exclam_end || is_ascii_period_end) {
                    buf.push(ch);
                    i += ch_len;
                    // 連続する終端記号（！？等）と直後の閉じ括弧を同じ文へ巻き込む
                    while i < bytes.len() {
                        let next_ch = line[i..].chars().next().unwrap();
                        if matches!(next_ch, '。' | '！' | '？' | '!' | '?' | '」' | '』' | '）' | ')') {
                            buf.push(next_ch);
                            i += next_ch.len_utf8();
                        } else {
                            break;
                        }
                    }
                    flush_segment_with_length_guard(&mut segments, &mut buf, &current_emotion);
                    continue;
                }
            }

            buf.push(ch);
            i += ch_len;
        }

        flush_segment_with_length_guard(&mut segments, &mut buf, &current_emotion);
    }

    if segments.is_empty() && had_code_block {
        return vec![SpeechSegment {
            index: 0,
            emotion: "neutral".to_string(),
            text: CODE_BLOCK_FALLBACK_SPEECH.to_string(),
            audio_base64: None,
        }];
    }

    // 最大セグメント上限（16）へ収める（超過分は末尾セグメントへ結合）
    if segments.len() > MAX_SPEECH_SEGMENTS {
        let tail = segments.split_off(MAX_SPEECH_SEGMENTS);
        if let Some(last) = segments.last_mut() {
            for extra in tail {
                if !last.text.is_empty() {
                    last.text.push(' ');
                }
                last.text.push_str(&extra.text);
            }
        }
    }

    for (idx, seg) in segments.iter_mut().enumerate() {
        seg.index = idx;
    }

    segments
}

fn strip_fenced_code_blocks(raw: &str) -> (String, bool) {
    let mut out = String::with_capacity(raw.len());
    let mut in_fence = false;
    let mut had_code = false;

    for line in raw.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            had_code = true;
            out.push('\n');
            continue;
        }
        if !in_fence {
            out.push_str(line);
            out.push('\n');
        }
    }
    (out, had_code)
}

fn strip_markdown_quote_prefix(line: &str) -> &str {
    let mut cur = line.trim_start();
    loop {
        if let Some(rest) = cur.strip_prefix("> ") {
            cur = rest.trim_start();
        } else if cur == ">" {
            return "";
        } else {
            break;
        }
    }
    cur
}

fn is_sentence_ending_ascii_period(line: &str, dot_idx: usize) -> bool {
    let prev_char = line[..dot_idx].chars().next_back();
    let next_char = line[dot_idx + 1..].chars().next();
    // 小数点（0.1）や連続ピリオド（...）では切らない
    if matches!(prev_char, Some(c) if c.is_ascii_digit() || c == '.') {
        return false;
    }
    // 次が空白または行末のときだけ文末扱い（URL・ファイル名 main.rs 等を保護）
    matches!(next_char, None | Some(' ') | Some('\t'))
}

fn has_speakable_content(s: &str) -> bool {
    s.chars().any(|c| {
        !c.is_whitespace()
            && !matches!(
                c,
                '。' | '、' | '！' | '？' | '.' | ',' | '!' | '?' | '…' | '・' | '「' | '」' | '『' | '』'
                    | '(' | ')' | '（' | '）' | '-' | '_' | '~' | '〜' | 'ー' | ':' | ';' | '/' | '>'
            )
    })
}

fn flush_segment_with_length_guard(
    out: &mut Vec<SpeechSegment>,
    buf: &mut String,
    emotion: &str,
) {
    let normalized = buf.split_whitespace().collect::<Vec<_>>().join(" ");
    buf.clear();
    if normalized.is_empty() || !has_speakable_content(&normalized) {
        return;
    }

    let chars: Vec<char> = normalized.chars().collect();
    if chars.len() <= MAX_SEGMENT_CHARS {
        out.push(SpeechSegment {
            index: 0,
            emotion: emotion.to_string(),
            text: normalized,
            audio_base64: None,
        });
        return;
    }

    // 120文字超の長文は読点・空白を優先して安全分割
    let mut start = 0usize;
    while start < chars.len() {
        let remaining = chars.len() - start;
        if remaining <= MAX_SEGMENT_CHARS {
            let piece: String = chars[start..].iter().collect();
            let trimmed = piece.trim();
            if has_speakable_content(trimmed) {
                out.push(SpeechSegment {
                    index: 0,
                    emotion: emotion.to_string(),
                    text: trimmed.to_string(),
                    audio_base64: None,
                });
            }
            break;
        }
        let max_end = start + MAX_SEGMENT_CHARS;
        let search_floor = start + (MAX_SEGMENT_CHARS / 2);
        let mut split_at = None;
        for idx in (search_floor..max_end).rev() {
            if matches!(chars[idx], '、' | '，' | ',' | ' ' | '　') {
                split_at = Some(idx + 1);
                break;
            }
        }
        let end = split_at.unwrap_or(max_end);
        let piece: String = chars[start..end].iter().collect();
        let trimmed = piece.trim();
        if has_speakable_content(trimmed) {
            out.push(SpeechSegment {
                index: 0,
                emotion: emotion.to_string(),
                text: trimmed.to_string(),
                audio_base64: None,
            });
        }
        start = end;
    }
}

fn is_valid_emotion_tag(candidate: &str) -> bool {
    !candidate.is_empty()
        && candidate.len() <= 24
        && candidate
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_and_strips_emotion_tags() {
        let src = "[happy] こんにちは！ [serious] 確認します。[happy] ありがとう。";
        assert_eq!(
            extract_emotion_tags(src),
            vec!["happy".to_string(), "serious".to_string()]
        );
        assert_eq!(
            strip_emotion_tags_for_speech(src),
            "こんにちは！ 確認します。 ありがとう。"
        );
    }

    #[test]
    fn splits_by_punctuation_newlines_and_emotion_boundaries_with_neutral_default() {
        let src = "まずは普通に挨拶するよ。[happy] うわー嬉しいな！\n[serious] でもここは慎重に確認しよう。";
        let segs = split_speech_segments(src);
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0].emotion, "neutral");
        assert_eq!(segs[0].text, "まずは普通に挨拶するよ。");
        assert_eq!(segs[1].emotion, "happy");
        assert_eq!(segs[1].text, "うわー嬉しいな！");
        assert_eq!(segs[2].emotion, "serious");
        assert_eq!(segs[2].text, "でもここは慎重に確認しよう。");
    }

    #[test]
    fn strips_unknown_tags_to_neutral_and_handles_consecutive_tags() {
        let src = "[happy][gentle] 優しく話すよ。[totally_unknown_tag] 未知タグは声に出さない。";
        let segs = split_speech_segments(src);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].emotion, "gentle");
        assert_eq!(segs[0].text, "優しく話すよ。");
        assert_eq!(segs[1].emotion, "neutral");
        assert_eq!(segs[1].text, "未知タグは声に出さない。");
    }

    #[test]
    fn handles_code_blocks_inline_code_quotes_brackets_and_urls_safely() {
        let src = "> 引用された文章だよ。\n`main.rs` の v0.2 と https://example.com/a.html を確認してね。\n「括弧の途中。でも切らないよ！」と笑った。\n```rust\n[angry] fn main() { println!(\"読まない。\"); }\n```\n[happy] 終わり！";
        let segs = split_speech_segments(src);
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0].text, "引用された文章だよ。");
        assert_eq!(
            segs[1].text,
            "main.rs の v0.2 と https://example.com/a.html を確認してね。"
        );
        assert_eq!(segs[2].text, "「括弧の途中。でも切らないよ！」と笑った。");
        assert_eq!(segs[3].emotion, "happy");
        assert_eq!(segs[3].text, "終わり！");

        // 全体がコードブロックのみなら代替文を1件返す
        let code_only = "```ts\nconst x = 1;\n```";
        let code_segs = split_speech_segments(code_only);
        assert_eq!(code_segs.len(), 1);
        assert_eq!(code_segs[0].text, CODE_BLOCK_FALLBACK_SPEECH);
    }

    #[test]
    fn splits_overlong_sentences_and_caps_total_segments_at_max() {
        let long_no_punct = format!("{}{}", "あ".repeat(90), "、".to_string() + &"い".repeat(90));
        let long_segs = split_speech_segments(&long_no_punct);
        assert!(long_segs.len() >= 2);
        assert!(long_segs[0].text.chars().count() <= MAX_SEGMENT_CHARS);

        let many = (1..=25)
            .map(|i| format!("文{}です。", i))
            .collect::<Vec<_>>()
            .join("");
        let capped = split_speech_segments(&many);
        assert_eq!(capped.len(), MAX_SPEECH_SEGMENTS);
        assert!(capped.last().unwrap().text.contains("文25です。"));
    }

    #[test]
    fn estimates_dynamic_per_segment_render_timeout() {
        assert_eq!(estimate_segment_render_timeout_secs(10), 9);
        assert_eq!(estimate_segment_render_timeout_secs(60), 12);
        assert_eq!(estimate_segment_render_timeout_secs(120), 16);
        assert_eq!(estimate_segment_render_timeout_secs(300), 18);
    }
}
