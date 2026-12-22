/// 本文に含まれる `[happy]` 等の感情タグを出現順（重複除去）で抽出する。
pub fn extract_emotion_tags(text: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(rel_end) = text[i + 1..].find(']') {
                let candidate = &text[i + 1..i + 1 + rel_end];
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
}
