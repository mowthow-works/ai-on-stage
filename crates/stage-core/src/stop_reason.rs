use serde::{Deserialize, Serialize};

// 終了理由 8 分類（正本 JSONL・UI 共通コード）
pub const STOP_REASON_HUMAN_STOP: &str = "human_stop";
pub const STOP_REASON_MODERATOR_CLOSED: &str = "moderator_closed";
pub const STOP_REASON_NO_PREFIX: &str = "no_prefix";
pub const STOP_REASON_MAX_ROUNDS: &str = "max_rounds";
pub const STOP_REASON_SEND_UNCERTAIN: &str = "send_uncertain";
pub const STOP_REASON_RATE_LIMITED: &str = "rate_limited";
pub const STOP_REASON_TIMEOUT: &str = "timeout";
pub const STOP_REASON_LOGIN_REQUIRED: &str = "login_required";
pub const STOP_REASON_HOST_ERROR: &str = "host_error";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    HumanStop,
    ModeratorClosed,
    NoPrefix,
    MaxRounds,
    SendUncertain,
    RateLimited,
    Timeout,
    LoginRequired,
    HostError,
}

impl StopReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::HumanStop => STOP_REASON_HUMAN_STOP,
            Self::ModeratorClosed => STOP_REASON_MODERATOR_CLOSED,
            Self::NoPrefix => STOP_REASON_NO_PREFIX,
            Self::MaxRounds => STOP_REASON_MAX_ROUNDS,
            Self::SendUncertain => STOP_REASON_SEND_UNCERTAIN,
            Self::RateLimited => STOP_REASON_RATE_LIMITED,
            Self::Timeout => STOP_REASON_TIMEOUT,
            Self::LoginRequired => STOP_REASON_LOGIN_REQUIRED,
            Self::HostError => STOP_REASON_HOST_ERROR,
        }
    }

    /// 送信結果が不明な可能性がある（自動再送禁止）理由かどうか。
    pub fn default_possible_sent(&self) -> bool {
        matches!(self, Self::SendUncertain | Self::Timeout)
    }
}

/// 旧プロトタイプ由来のコードも含めて終了理由 8 分類へ正規化する。
pub fn normalize_stop_reason(raw: &str) -> (StopReason, Option<&'static str>, bool) {
    match raw {
        STOP_REASON_HUMAN_STOP => (StopReason::HumanStop, None, false),
        STOP_REASON_MODERATOR_CLOSED => (StopReason::ModeratorClosed, None, false),
        STOP_REASON_NO_PREFIX => (StopReason::NoPrefix, None, false),
        STOP_REASON_MAX_ROUNDS => (StopReason::MaxRounds, None, false),
        STOP_REASON_SEND_UNCERTAIN => (StopReason::SendUncertain, None, true),
        STOP_REASON_RATE_LIMITED => (StopReason::RateLimited, None, false),
        STOP_REASON_TIMEOUT => (StopReason::Timeout, None, true),
        STOP_REASON_LOGIN_REQUIRED => (StopReason::LoginRequired, None, false),
        STOP_REASON_HOST_ERROR => (StopReason::HostError, None, false),
        // 旧 Phase 1 互換コード
        "user_stopped" => (StopReason::HumanStop, Some("user_stopped"), false),
        "user_stopped_during_send" => (StopReason::HumanStop, Some("stopped_during_send"), true),
        "stop_no_prefix" => (StopReason::NoPrefix, Some("stop_no_prefix"), false),
        "stop_ambiguous_prefix" => (StopReason::NoPrefix, Some("stop_ambiguous_prefix"), false),
        "stop_self_addressed" => (StopReason::NoPrefix, Some("stop_self_addressed"), false),
        "stop_empty_body" => (StopReason::NoPrefix, Some("stop_empty_body"), false),
        "max_rounds_reached" => (StopReason::MaxRounds, Some("max_rounds_reached"), false),
        "challenge_blocked" => (StopReason::LoginRequired, Some("challenge_blocked"), false),
        "reply_timeout" => (StopReason::Timeout, Some("reply_timeout"), true),
        "reply_error" => (StopReason::SendUncertain, Some("reply_error"), true),
        "storage_write_failed" => (StopReason::HostError, Some("storage_write_failed"), false),
        "host_shutdown" => (StopReason::HostError, Some("host_shutdown"), false),
        _ => (StopReason::HostError, None, false),
    }
}

/// 送信失敗エラー文面から終了理由 8 分類と `possible_sent` を判定する（送信不明は必ず `possible_sent = true`）。
pub fn classify_send_error_text(text: &str) -> (StopReason, bool, Option<&'static str>) {
    let lower = text.to_ascii_lowercase();
    if text.contains("レート上限")
        || text.contains("1分あたり")
        || text.contains("1時間あたり")
        || text.contains("送信間隔")
        || lower.contains("rate_limit")
        || lower.contains("rate limit")
    {
        return (StopReason::RateLimited, false, Some("rate_limit"));
    }
    if text.contains("未ログイン")
        || text.contains("ログイン")
        || text.contains("確認画面")
        || text.contains("CAPTCHA")
        || text.contains("チャレンジ")
        || lower.contains("challenge_blocked")
        || lower.contains("login_required")
    {
        return (StopReason::LoginRequired, false, Some("login_or_challenge"));
    }
    if text.contains("タイムアウト") || lower.contains("timeout") {
        return (StopReason::Timeout, true, Some("send_timeout"));
    }
    (StopReason::SendUncertain, true, Some("send_uncertain"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_all_eight_reasons_and_legacy_codes() {
        assert_eq!(
            normalize_stop_reason("human_stop"),
            (StopReason::HumanStop, None, false)
        );
        assert_eq!(
            normalize_stop_reason("send_uncertain"),
            (StopReason::SendUncertain, None, true)
        );
        assert_eq!(
            normalize_stop_reason("user_stopped_during_send"),
            (StopReason::HumanStop, Some("stopped_during_send"), true)
        );
        assert_eq!(
            normalize_stop_reason("challenge_blocked"),
            (StopReason::LoginRequired, Some("challenge_blocked"), false)
        );
        assert_eq!(
            normalize_stop_reason("unknown_reason"),
            (StopReason::HostError, None, false)
        );
    }

    #[test]
    fn classifies_send_errors_safely_with_possible_sent() {
        let (r1, ps1, _) = classify_send_error_text("送信レート上限に達しました");
        assert_eq!(r1, StopReason::RateLimited);
        assert!(!ps1);

        let (r2, ps2, _) = classify_send_error_text("CAPTCHA チャレンジが表示されました");
        assert_eq!(r2, StopReason::LoginRequired);
        assert!(!ps2);

        let (r3, ps3, _) = classify_send_error_text("connection reset after write");
        assert_eq!(r3, StopReason::SendUncertain);
        assert!(ps3);
    }
}
