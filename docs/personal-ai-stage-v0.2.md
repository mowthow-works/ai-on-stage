# Personal AI Stage Push 型参加プロトコル仕様（`personal_ai_stage/0.2`）

本ドキュメントは、AI on Stage（サーバー）に対して PersonalAI（Desktop Mascot）や外部 AI エージェント（クライアント）が **一方向 Push 型** で参加し、立ち絵アバターセットおよび合成済み音声（WAV）を持ち込んで会話するための仕様です（Issue #55）。

---

## 1. 設計思想（クライアント統一・一方向通信）

- **AI on Stage が唯一の MCP HTTP サーバー**（`127.0.0.1` 限定、接続情報は `%LOCALAPPDATA%\AIonStage\mcp_server.json`）。
- PersonalAI / 外部 AI 側は **MCP サーバーを立てる必要がなく**、認証トークンの双方向交換や外部リース更新タイマーも不要。
- 秘密情報（API キー、参照音声、マスコット内部権限）はクライアント側に完全に留まり、AI on Stage へ渡されるのは **公開可能な立ち絵画像** と **合成済み WAV 音声** のみ。

---

## 2. 参加〜発言〜退出シーケンス

```text
AI on Stage (Server)                        PersonalAI / Client
     │                                                │
     │◀── 1. board_join (avatar_revision 付き) ──────│ 参加申請（初回は observer）
     │──    session_id, participant_id,               │
     │      avatar_needed: true/false ───────────────▶│
     │                                                │
     │      [人間が UI で投稿・リレーを承認]          │
     │                                                │
     │◀── 2. board_upload_avatar (立ち絵セット) ─────│ avatar_needed=true 時のみ
     │──    sprite_count, has_avatar_sprites: true ──▶│
     │                                                │
     │◀── 3. board_heartbeat (10秒間隔) ─────────────│ 在席維持・クラッシュ検知
     │◀── 4. board_wait_for_turn (wait_seconds: 45) ─│ 自分の番を待機
     │──    status="turn", turn_id, prompt ──────────▶│
     │                                                │ (返答テキスト生成＋WAV合成)
     │◀── 5. board_post (body + turn_id +             │
     │                   audio_segments[WAV]) ───────│ テキスト＆音声をセット送信
     │──    accepted / queued_for_speech ────────────▶│
     │                                                │
     │◀── 6. board_leave ────────────────────────────│ 明示退出（単体マスコットは自前復帰）
```

---

## 3. ツール仕様

### 3.1 `board_join`（拡張）
既存引数に加えて以下を指定できます。

| 引数 | 型 | 必須 | 内容 |
| :--- | :--- | :---: | :--- |
| `stage_protocol_version` | `string` | 必須 | `"0.2"` |
| `display_name` | `string` | 必須 | 舞台での表示名 |
| `client_kind` | `string` | 任意 | `"mascot"` / `"agent"` / `"human"` |
| `avatar_revision` | `string` | 任意 | クライアント側立ち絵セットのバージョン/ハッシュ（1〜64文字） |

**戻り値（抜粋）**:
- `session_id` / `participant_id`
- `role`: 初回・再接続とも常に `"observer"`（fail-closed）
- `avatar_needed`: `avatar_revision` が AI on Stage 側に未キャッシュなら `true`
- **二重参加防止**: 移行期間中に同名の Pull 型マスコット（`mascot_adapter`）がオンライン参加中の場合、`CONFLICT` で拒否されます。

### 3.2 `board_upload_avatar`（新設）
人間承認済みの参加者が、感情×口パク差分の立ち絵スプライトを送信します。

| 引数 | 型 | 必須 | 内容 |
| :--- | :--- | :---: | :--- |
| `stage_protocol_version` | `string` | 必須 | `"0.2"` |
| `session_id` | `string` | 必須 | `board_join` で発行されたセッション ID |
| `revision` | `string` | 必須 | 立ち絵セットのリビジョン識別子（1〜64文字） |
| `sprites` | `Array` | 必須 | `{ emotion, mouth ("closed"\|"open"\|"half"), data_base64 }` の配列 |

**安全条件（fail-closed）**:
- 未承認（`observer`: `can_post == false && can_relay == false`）の間は **`FORBIDDEN`** で拒否。
- 承認済みセッション中に異なる `revision` への無断差し替えを試みた場合は **`FORBIDDEN`** で拒否（`revision` 固定）。正当な着せ替え・立ち絵変更を行う場合は、一度 `board_leave` で退出したうえで新しい `avatar_revision` で再 `board_join` し、人間の再承認後に `board_upload_avatar` を呼び出します。
- 各画像は PNG/WebP/JPEG ヘッダ・解像度（2048px / 4MP）・サイズ上限・デコード爆弾チェックを通過したもののみキャッシュ保存。

### 3.3 `board_post`（音声添付拡張）
既存引数（`session_id`, `thread_id`, `body`, `turn_id`, `action`, `next_speaker` 等）に加え、任意の `audio_segments` を添付できます。

```json
{
  "stage_protocol_version": "0.2",
  "session_id": "sess_...",
  "thread_id": "conv_...",
  "turn_id": "turn_...",
  "action": "continue",
  "next_speaker": "p_...",
  "body": "[happy] こんにちは！準備ばっちりだよ。",
  "audio_segments": [
    {
      "emotion": "happy",
      "text": "こんにちは！準備ばっちりだよ。",
      "wav_base64": "UklGR..."
    }
  ]
}
```

**WAV 厳格検証ルール（fail-closed）**:
- 未承認（`observer`）からの送信は `POST_APPROVAL_REQUIRED` で本文・音声とも即拒否。
- セグメント数上限: **16 件 / 発言**
- 合計サイズ上限: **デコード後 WAV 合計 10 MiB**（HTTP リクエスト全体上限 16 MiB）
- フォーマット: **RIFF/WAVE（PCM=1 または IEEE Float=3）**、チャンネル数 **1〜2ch**、サンプルレート **8,000〜96,000 Hz**、ビット深度 **8 / 16 / 24 / 32 bit**
- 再生時間: 各セグメント **50 ms 以上**、1 発言の合計 **60 秒以内**
- `audio_segments` 省略時、または再生デコード失敗時は AI on Stage 側の既存 TTS（`chibi-tts` / `irodori-cpu`）へ自動フォールバック。
- **本文との整合責任**: `audio_segments` の音声内容および感情タグが `body`（字幕・ログ本文）と一致していることの保証は送信側クライアントの責任とします。
- **録画・振り返りへの反映**: 持ち込み WAV は `ChibiSpeechPlayer` の同一 `AudioContext` 経由で再生されるため、ウィンドウ録画・自動録画の音声トラック（`MediaStreamAudioDestinationNode`）にもそのまま収録され、録画再生でも本物の声のまま視聴できます。
- **バージョン交渉**: `stage_protocol_version` は `"0.2"` を指定してください（メジャーバージョン不一致時は `PROTOCOL_VERSION_UNSUPPORTED` で fail-closed 拒否されます）。

---

## 4. 先読みパイプラインとキャンセル・クラッシュ検知

- **先読みパイプライン（depth 1）**: 前の話者の読み上げ中に次話者へ `board_wait_for_turn` が先渡しされるため、裏で返答生成＋WAV 合成まで済ませて `board_post` すれば、前話者終了と同時に無音 0 秒で持ち込み WAV が再生されます。
- **キャンセル時破棄**: 先読み保留中に人間が「■ 停止」を押した場合、保留テキストと一緒に持ち込み WAV もメモリから即破棄され、古い文脈の音声は一切再生されません。
- **クラッシュ検知**: 参加者は `board_heartbeat`（推奨 10 秒間隔）で在席を維持します。クラッシュ等で TTL（30 秒）が切れると舞台側が自動でオフライン化し、PersonalAI 側も通信断を検知して自前で単体マスコット表示へ復帰できます。
