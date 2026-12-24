# AI on Stage ↔ Desktop Mascot 公開連携仕様（v0.1）

本書は、**AI on Stage** と **Desktop Mascot**（および将来のローカルマスコット／エージェント）の間の公式連携インターフェースを定義します。

## 1. 境界原則（絶対に守る線引き）

- **舞台へ手間なく出すもの（公開情報・表示用キャッシュ）**:
  - 表示名、アクセントカラー、役割ラベル、ローカル MCP 接続先（`127.0.0.1` / `localhost` 限定）、対応機能（`capabilities`）
  - 立ち絵・感情・口パク画像（マスコット側が正本を保持し、AI on Stage は表示用キャッシュのみ保持）
- **マスコット側へ残すもの（自動直読み・コピー禁止）**:
  - 認証トークン、API キー、セッション Cookie 等の機密情報
  - **参照音声ファイル本体**（AI on Stage へは一切移転せず、必要なときだけ「音声レンダリング要求」で合成済み音声のみ受け取る）
  - Desktop Mascot の私的設定ファイル・私的会話ログ
- **Desktop Mascot 単体利用者の保護**:
  - 本仕様のツール（`{prefix}_get_stage_profile` / `{prefix}_render_speech`）を未実装のマスコットであっても、既存の `{prefix}_send_message` / `{prefix}_get_reply` だけで従来どおり接続・リレー・`chibi-tts` 読み上げが動作します。

---

## 2. 公開発見マニフェスト（`stage_manifest.json`）

マスコット側がユーザー共有用に出力できる軽量 JSON です（サイズ上限 **256 KB**）。

```json
{
  "stage_manifest_version": "0.1",
  "display_name": "ラッキー",
  "accent_color": "#7c3aed",
  "role_tagline": "明るく相槌を打つデスクトップマスコット",
  "endpoint_url": "http://127.0.0.1:18765/mcp",
  "tool_prefix": "auto",
  "voice_hint": "mio",
  "capabilities": ["read", "post", "relay", "avatar_assets", "render_voice"]
}
```

### 検証・出所確認ルール（fail-closed）
- `stage_manifest_version` はメジャーバージョン `0` のみ受理します。
- `endpoint_url` は `http://127.0.0.1:<port>/...` または `http://localhost:<port>/...` のみ許可します（SSRF 防止）。
- `accent_color` は `#RGB` / `#RRGGBB` 形式のみ許可します。
- `capabilities` は許可リスト（`read`, `post`, `relay`, `avatar_assets`, `render_voice`）のみ受理します。
- **機密キー非読込**: 万一 `auth_token`, `token`, `api_key`, `secret`, `password`, `reference_audio`, `reference_audio_path` 等が含まれていてもパーサーが完全無視し、UI に警告を表示します。
- **出所確認と手動トークン入力**: 読み込み時に自動接続・自動登録は行いません。UI 上に表示名・接続先 URL・対応機能を確認表示し、ユーザーが内容を確認して認証トークンを手動入力したうえで接続登録します。

---

## 3. プロフィール・アバター画像取得（`{prefix}_get_stage_profile`）

`tools/list` に `{prefix}_get_stage_profile` が含まれる場合、AI on Stage は接続時および UI の「🔄 プロフィール再取得」時に呼び出します。

### リクエスト（MCP `tools/call`）
```json
{
  "name": "muse_get_stage_profile",
  "arguments": {}
}
```

### レスポンス（`result.content[0].text` に JSON 文字列）
```json
{
  "stage_protocol_version": "0.1",
  "profile_revision": "rev_20261222_01",
  "display_name": "ラッキー",
  "accent_color": "#7c3aed",
  "role_tagline": "デスクトップマスコット",
  "voice_hint": "mio",
  "capabilities": ["read", "post", "relay", "avatar_assets", "render_voice"],
  "avatar_sprites": [
    {
      "emotion": "neutral",
      "mouth": "closed",
      "data_base64": "iVBORw0KGgoAAA..."
    },
    {
      "emotion": "neutral",
      "mouth": "half",
      "data_base64": "iVBORw0KGgoAAA..."
    },
    {
      "emotion": "neutral",
      "mouth": "open",
      "data_base64": "iVBORw0KGgoAAA..."
    },
    {
      "emotion": "happy",
      "mouth": "open",
      "data_base64": "iVBORw0KGgoAAA..."
    }
  ]
}
```

### アバターキャッシュの安全制約（展開爆弾・パストラバーサル対策）
AI on Stage は受信画像を `%LOCALAPPDATA%\AIonStage\cache\avatars\<safe_participant_id>\` へ表示用キャッシュとして原子保存します。

| 検証項目 | 制限値・挙動 |
|---|---|
| 許可フォーマット | **PNG / WebP / JPEG** のみ（マジックバイト検査。SVG / HTML 等は拒否） |
| 1 枚あたり容量上限 | **2 MB**（2,097,152 bytes） |
| 参加者あたり枚数上限 | **32 枚** |
| 画像寸法上限 | **幅 2048 px・高さ 2048 px・総ピクセル数 4,194,304 px（4MP）** |
| 許可 `mouth` 値 | `closed` / `half` / `open`（発話レベル `<0.15` / `0.15..0.5` / `>=0.5` で切替） |
| 許可 `emotion` 値 | 英小文字・`_`・`-`（最大 24 文字。未定義感情は `neutral` → 先頭画像へフォールバック） |
| キャッシュ更新・無効化 | `profile_revision` と全フレームの SHA-256 結合ハッシュで更新検知し、古いファイルを原子置換 |
| キャッシュ削除 | マスコット接続解除時に該当キャッシュディレクトリを自動削除 |

---

## 4. 音声レンダリング要求（`{prefix}_render_speech`）

`tools/list` に `{prefix}_render_speech` が含まれる場合、AI on Stage はマスコット自身の声で読み上げを行うために本ツールを呼び出せます。**参照音声ファイル自体は一切 AI on Stage へ渡しません。**

### リクエスト（MCP `tools/call`）
```json
{
  "name": "muse_render_speech",
  "arguments": {
    "text": "こんにちは！舞台で話せてうれしいよ。",
    "emotion": "happy",
    "max_duration_secs": 30
  }
}
```

### レスポンス（`result.content[0].text` に JSON 文字列）
```json
{
  "mime": "audio/wav",
  "audio_base64": "UklGR...",
  "sample_rate": 24000,
  "duration_ms": 2150,
  "lip_sync_envelope": [0.0, 0.3, 0.8, 0.6]
}
```
※ `lip_sync_envelope` は任意です。省略時は AI on Stage 側がデコード済み PCM から 20ms RMS 包絡を自動計算します。

### 濫用防止・非停止フォールバック規定
| 保護項目 | 制限値・挙動 |
|---|---|
| テキスト長上限 | **500 文字**（超過分は安全にトリムして送信） |
| 最大再生時間要求 | **30 秒**（`1..=30` にクランプ） |
| 同時実行数 | **1**（グローバル直列化セマフォ。多重呼び出しを防止） |
| レート制限 | 参加者別レート制御（最小間隔 500ms / 60 秒あたり最大 20 件） |
| 応答音声サイズ上限 | デコード後 **10 MB**（WAV マジックバイト `RIFF....WAVE` 検証） |
| 応答タイムアウト | **20 秒** |
| エラー／タイムアウト時 | **投稿・会話リレーを止めず、即座にローカル `chibi-tts` へ自動フォールバック**（`chibi-tts` も失敗した場合は理由を JSONL に記録して次へ進行） |

---

## 5. 舞台参加リース（`{prefix}_stage_participation`・Muse/Gemini マスコット専用）

AI on Stage へ参加中のマスコットがデスクトップ本体側でも同時に吹き出し・読み上げを行ってしまう二重発話を防ぎ、Issue #3（ドラッグして舞台へ移動する体験）とも一貫させるためのライフサイクル通知ツールです。

- **境界原則**: AI on Stage はウィンドウ非表示を直接命令せず、舞台参加の事実（`enter` / `renew` / `leave`）のみを通知します。単体マスコットの非表示・吹き出し／読み上げ／通知音／独り言の抑止・復帰はマスコット側の自律制御で行います。
- **リクエスト（MCP `tools/call`）**:
  ```json
  {
    "name": "muse_stage_participation",
    "arguments": {
      "action": "enter",
      "lease_id": "lease_...",
      "ttl_secs": 45,
      "stage_name": "AI on Stage"
    }
  }
  ```
  - `action`: `"enter"`（参加開始） / `"renew"`（5 秒間隔で延長・リレー開始前および各ターン送信前の厳密生存確認） / `"leave"`（解除・終了時）
  - `ttl_secs`: 既定 45 秒（マスコット側で `15..=120` 秒へクランプ）
- **所有権・`lease_id` 検証・複数接続時の扱い**:
  - リース所有権は **後勝ち単独リース** とし、新しい `enter` が届くと新しい `lease_id` を発行します（元の可視状態 `was_main_visible` は初回 `enter` 時の値を保持し上書きしません）。
  - `renew` および `leave` は **現在アクティブな `lease_id` と一致するときのみ受理**します。古い `lease_id` による `renew` はエラーを返し（再取得にはなりません）、古い `lease_id` による遅延 `leave` は `stale_lease_ignored` として無視するため、先着側の退出で後着側の参加状態が誤って解除されません。
- **自動復帰・人間最優先上書き・二重発話防止・非再奪取**:
  - AI on Stage が異常終了・クラッシュして `leave` が届かなくても、TTL 期限切れ（最大 45 秒）でマスコット側ウォッチドッグが自動的に単体表示・通常状態へ戻します。
  - マスコット側のトレイメニュー操作・トレイクリック・ホットキー復帰、MCP 停止、または AI on Stage 連携 OFF 時は即座に単体表示へ復帰します。
  - `renew` が失敗または `active: false` を返した場合、AI on Stage 側は自動再 `enter` を行わず、リース更新ループを停止して UI（参加者一覧・ステージカード・アダプタ一覧）へ「🔓 単体復帰中」と案内を表示します。
  - リレー開始前およびリレー途中の各ターン送信前にも厳密な `renew`（`lease_id` 一致検証）で生存確認を行い、単体復帰済みを検知した場合は送信せず安全停止して二重発話を防ぎます。舞台へ戻す操作は、ユーザーが明示的に「🔄 舞台へ戻す」を押したときのみ `enter` を実行します（自動再参加なし）。
- **MCP 応答不能時の回復手順（単体復帰 → 回復 → 舞台へ戻す）**:
  1. **単体へ戻す**: AI on Stage の対象マスコット横にある **「🔓 単体へ戻す」** を押します（`leave` を送信しつつ AI on Stage 側のリース自動更新を即停止するため、マスコット側がフリーズしていても再起動時に自動再隠蔽されません）。
  2. **単体マスコット側で回復する**: デスクトップに復帰した単体マスコット（応答不能ならトレイ終了 → 単体アプリ再起動）でチャット画面を開き、再読み込み／応答回復を確認します。
  3. **舞台へ戻す**: 回復後、AI on Stage の **「🔄 舞台へ戻す」** を押すと再疎通と `stage_participation("enter")` の再取得を行い、単体非表示・舞台参加状態へ復帰します。

---

## 6. 共通感情カテゴリ対応表

AI on Stage と Desktop Mascot で感情名のズレを防ぐため、以下の 6 感情カテゴリを共通正準名とし、未知の感情名はすべて `neutral` へフォールバックします。

| 正準感情名 | 主なエイリアス |
|---|---|
| `neutral` | （未指定・その他すべて） |
| `happy` | `joy`, `laugh`, `cheerful`, `excited` |
| `gentle` | `warm`, `calm`, `kind` |
| `surprised` | `shock`, `amazed` |
| `sad` | `cry`, `down` |
| `serious` | `angry`, `warning`, `alert`, `thinking`, `tense` |

---

## 7. 静的 HTML 書き出しでの画像扱い

- Milestone 5 時点では、**キャッシュ済みアバター画像は静的 HTML 書き出しへ自動混入しません**（M4 の軽量・無音・共有安全ポリシーを維持します）。
- 将来的に静的 HTML へ立ち絵・口パク画像を含める場合も、**ユーザーが書き出し時に明示的に許可したときだけ**、共有安全 DTO を経由して組み込む方針とします。
