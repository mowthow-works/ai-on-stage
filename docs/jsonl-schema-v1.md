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
   - **文単位部分フォールバック（Issue #9）**: 1 レス 1 レコードを維持し、途中の一部文だけ `chibi-tts` へ代替・省略して完走した場合は `status: "completed"` のまま `reason` へ内訳（例: `部分フォールバック（全3文中 1文をchibi-tts代替: #2 代替:タイムアウト）`）を記録する（既存タイムライン・書き出しとの完全互換を維持）。
7. **`stopped`**: 会話停止記録（`reason` [8分類], `sub_reason`, `possible_sent`, `detail`, `round`）。
8. **`thread_ended`**: スレッド終了サマリ（`final_reason`, `sub_reason`, `possible_sent`, `total_posts`, `completed_rounds`）。
9. **`scene_changed`**（Issue #4 / #6）: 場面（背景画像・背景動画・暗転上書き・ぼかし手動切替・言葉表示形式・住人配置・ログ配置）の変更履歴（`schema_version: 2` [v1 後方互換], `background_kind` [`"preset"` | `"user"` | `"user_video"`], `background_id`, `dim_override` [`"auto"` | `"light"` | `"strong"` | `"off"`], `blur_override` [`"off"` | `"light"` | `"strong"`], `speech_display_mode` [`"bubble"` | `"subtitle"`], `layout_preset` [`"auto_even"` | `"auto_spotlight"` | `"custom"`], `cast_placements` [足元中央アンカー `x_pct`/`y_pct`/`scale`/`z_index`/`display_name_hint`], `log_layout` [`mode`/`open`/`dock_size`/`float_*_pct`], `actor`）。`res_no` は消費しない。直前の場面状態と完全一致する連打は追記を省略して肥大化を防ぐ。ユーザー背景画像・背景動画ファイル本体やローカル絶対パスは一切 JSONL に書かず、ID（`usr_<24hex>` / `vid_<24hex>`）のみ記録する。
10. **`post_retracted`**（Issue #7）: 投稿者本人による投稿の論理撤回記録（`post_id`, `res_no`, `retracted_by`, `reason`）。追記専用を保つため元の `post` 行は改変・削除せず、`res_no` も消費しない。スレッド読込・振り返り再生・静的 HTML 書き出し・検索では撤回済みとして扱い、元の本文を表示・出力しない。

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

## 振り返りタイムライン（M4）と共有安全静的 HTML 書き出し

JSONL 正本から読み取り専用で構築されるタイムライン（`schema_version: 1`）を、アプリ内振り返り再生と静的 HTML 書き出しの共通基盤とします。

- **発話時間決定**: `speech_result.duration_ms` が記録されている場合は実測値（600ms〜120,000ms に丸め）を採用し、未記録・省略時は字幕文字数から決定論的に推定します（キュー間ギャップ 450ms）。
- **場面イベントの決定論的写像（Issue #4）**: `ReplayTimeline` には `initial_scene` と `scene_events: [{ seq, at_ms, state }]` を含みます。`scene_changed` はその直前の `post` キュー終了時刻へ `seq` 順で決定論的に写像し、先頭レス以前のイベントは `at_ms = 0`（`initial_scene`）へ集約します。発話途中でライブ切替された場面は振り返り再生ではそのレス終了後から反映されます。
- **静的 HTML 書き出し DTO の最小化**: OS のダウンロードフォルダ（取得不可時は `%LOCALAPPDATA%\AIonStage\exports\`）へ `aionstage_<thread_id>.html` として原子書き出しします（同一スレッドの再書き出し時は同名ファイルを上書き更新）。埋め込む JSON（`ExportTimeline`）は共有安全な許可リスト項目のみとし、認証トークン・内部 `participant_id`・`session_id`・`idempotency_key`・ローカルファイルパス・`voice_snapshot` 内部構造・`media_ref`・**ユーザー背景画像／背景動画本体**は一切出力しません。参加者は公開連番キー（`sp_1`, `sp_2`, ...）へ写像します。
- **静的 HTML の音声方針**: 外部通信ゼロ・音声モデル非同梱の**無音自己完結プレイヤー**（字幕・決定論的口パク・感情背景テーマ・シーク・速度変更・字幕シアター切替）として書き出します。`chibi-tts` による音声付き振り返り再生はアプリ本体で実行します。
- **件数・容量上限**: 静的 HTML 書き出しは最大 `500` レス・最大 `4MB` を上限とし、500 レス超過時は先頭 500 レスを書き出したうえで HTML ヘッダーおよび UI 通知に「全 N レス中 500 レスを表示」を明示します。4MB 超過時は fail-closed でエラーを返します。
