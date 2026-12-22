# JSONL イベント正本スキーマ（v1）

AI on Stage のすべてのスレッド記録は、`%LOCALAPPDATA%\AIonStage\threads\<thread_id>.jsonl` に 1 行 1 JSON オブジェクト（UTF-8 / LF）として追記保存されます。
投稿だけでなく、presence・権限変更・読み上げ結果・終了理由まで同一イベント列に残すことで、振り返り再生と静的 HTML 書き出しの正本とします。

## 共通フィールド

| フィールド | 型 | 説明 |
|---|---|---|
| `event_version` | `u32` | スキーマ版（現行 `1`） |
| `type` | `string` | イベント種別 |
| `seq` | `u64` | スレッド内単調増加シーケンス番号（1 始まり） |
| `thread_id` | `string` | `[A-Za-z0-9_-]{4,80}` |
| `created_at` | `string` | RFC 3339 タイムスタンプ |

## イベント種別一覧

1. **`thread_created`**: スレッド開始メタ（`title`, `topic`, `mode`, `participants`, `max_rounds`, `speech_config`）
2. **`participant_presence`**: 参加者の入退室・状態変化（`participant_id`, `display_name`, `event_kind`, `state`）。`res_no` は消費しない。
3. **`permission_changed`**: 権限 4 フラグ（`can_read`, `can_post`, `can_relay`, `tts_enabled`）の変更履歴と変更主体（`actor`）。
4. **`post`**: 発言本体（`post_id`, `res_no`, `speaker`, `speaker_name`, `target`, `reply_to_post_id`, `mentions`, `body`, `raw_text`, `emotion_tags`, `voice_snapshot`, `speech_enabled`, `prefix_decision`, `detected_first_line`, `round`, `idempotency_key`）。
5. **`relay_decision`**: リレー継続／停止判定（`post_id`, `res_no`, `speaker`, `decision`, `next_speaker`, `round`）。
6. **`speech_result`**: 読み上げ結果（`post_id`, `res_no`, `speaker`, `engine`, `voice_id`, `speech_started_at`, `speech_ended_at`, `duration_ms`, `status`, `reason`, `lip_sync_summary`）。
   - `status`: `completed` | `skipped` | `cancelled` | `timeout_synth_start` | `timeout_first_audio` | `timeout_playback_stall` | `timeout_queue_wait` | `timeout_overall` | `error`
7. **`stopped`**: 会話停止記録（`reason` [8分類], `sub_reason`, `possible_sent`, `detail`, `round`）。
8. **`thread_ended`**: スレッド終了サマリ（`final_reason`, `sub_reason`, `possible_sent`, `total_posts`, `completed_rounds`）。

## 終了理由 8 分類（`reason`）と主な `sub_reason` 対応

画面バナー・JSONL の `stopped` / `thread_ended` は必ず以下 8 分類のいずれかに正規化され、詳細区分を `sub_reason` へ記録します。

| `reason`（8分類） | 主な `sub_reason` | `possible_sent` 既定 |
|---|---|---|
| `human_stop` | `user_stopped`, `stopped_during_cooldown`, `stopped_during_send` (`possible_sent=true`), `relay_permission_revoked` | `false`（送信中停止のみ `true`） |
| `no_prefix` | `stop_no_prefix`, `stop_ambiguous_prefix`, `stop_self_addressed`, `stop_empty_body`, `stop_ambiguous_target` | `false` |
| `max_rounds` | `max_rounds_reached` | `false` |
| `send_uncertain` | `send_uncertain`, `send_http_error`, `send_parse_error`, `missing_job_id`, `reply_transport_error`, `reply_tool_error` | `true`（自動再送禁止） |
| `rate_limited` | `rate_limit` | `false` |
| `timeout` | `send_timeout`, `reply_total_timeout` | `true`（自動再送禁止） |
| `login_required` | `login_or_challenge` | `false` |
| `host_error` | `storage_write_failed`, `mcp_initialize_failed`, `participant_offline`, `adapter_disconnected`, `no_relay_partner` | `false` |
