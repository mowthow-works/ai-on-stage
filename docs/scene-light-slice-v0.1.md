# AI on Stage 設計書: Issue #4「場面の軽い縦切り」（v0.1）

- **対象 Issue**: `mowthow-works/ai-on-stage#4`（場面の軽い縦切り：背景画像・言葉表示選択・ログ開閉・小さな編集モード）
- **対象ブランチ**: `feat/issue-4-scene-light-slice`（`main` `d419308` から分岐）
- **関連仕様**: `docs/protocol-v0.1.md`, `docs/jsonl-schema-v1.md`, `docs/mascot-bridge-v0.1.md`
- **非対象（本 Issue スコープ外）**:
  - ログのドラッグ移動・リサイズ、参加者の自由配置、背景動画／HTML、場面プリセット保存
  - ドラッグ参加（#3）・退出、ユーザー素材持ち込みの権利・容量ポリシー策定
  - ブラウザ UI 単体ホスティング化そのもの（本 Issue では境界と能力宣言の布石まで）
  - 手動投稿＆読み上げの既存不具合修正（別フェーズでまとめて対応）
  - `v0.1.0` リリースビルド・タグ付け・GitHub Release 公開

---

## 1. 全体像とレイアウト設計

現行 M1〜M5 では「中央に広い掲示板ログ、右端に狭いステージ」という構成だったものを、Issue #4 では **「背景とキャラクターが画面いっぱいに広がる没入ステージ＋開閉式ログドロワー」** へ再構成します。

### 1.1 通常時（準備・操作モード）と会話中（没入ステージモード）の 2 状態
- **準備・操作時（待機中）**: Left Sidebar（参加者・MCP・スレッド作成/一覧）・Topbar・Bottom Composer を表示。
  - ※スレッド作成・スレッド一覧の配置（Left Sidebar でよいか）は今後の見直し対象とし、独立セクションとして疎結合に保つ。
- **会話中（リレー・デモ・振り返り再生中：没入ステージモード）**:
  - **Topbar・Left Sidebar・Bottom Composer を自動で収納（非表示）**し、背景画像と横並びキャラクターがウィンドウ全面に広がるシアター表示へ切り替える（手動トグル「🎬 没入表示」で待機中にも切替可能、自動収納の ON/OFF も可）。
  - **安全不変条件（「いつでも停止できる」・下書き保護・非干渉）の担保**:
    - 没入表示中も画面右上にフローティング操作ピル（`■ 停止`・`📋 ログ`・`✏️ 編集`・`☰ メニュー`）を常設する。**`■ 停止` ボタンはホバー前提にせず常時くっきり読める濃さ（赤）で表示**し、タッチ操作でも確実に押せるようにする（初回没入時のみ「`Esc` でメニューへ戻れます」の小さな案内を表示）。
    - **下書き・フォーカス保護**: 下部入力欄や左サイドバーのお題入力欄にフォーカス中、または書きかけのテキストがある間は自動収納を保留する。手動で収納した場合も入力値（DOM 値）は破棄せず、`Esc`／復帰時に下書きをそのまま復元する。
    - **吹き出しと操作ピルの非干渉・多人数時の安定配置**: 操作ピルは常に最前面（高 `z-index`）とし、舞台上部にピル高さ分の安全余白（`padding-top`）を確保して右端キャラの頭上吹き出しがピルに潜り込まないようにする。横並びキャラには最小幅と折り返し／均等縮小ルールおよび発話中キャラの前面表示（`z-index`）を設け、人数が増えても誰も隠れないようにする。
    - `Esc` キーでも Topbar / Sidebar を即復帰でき、リレー終了・停止時は自動で操作バーへ復帰する。

```text
【会話中（没入ステージモード）】
+--------------------------------------------------------------------------------+
|                                              [■ 停止] [📋 ログ] [✏️ 編集] [☰]   |
|         ╭──────────────────╮                                                   |
|         │ 今日はいい天気！  │        (背景画像が画面いっぱいに広がり、             |
|         ╰────────┬─────────╯         明るい場合は自動暗転＋ぼかし)                |
|            ▼                                                                   |
|        [ ミオ ]             [ ヤマト ]              [ ラッキー ]                |
|        ● ミオ                ● ヤマト                ● ラッキー                  |
|   (横並びステージ・発話中キャラはスポットライト風の柔らかな発光強化)                 |
|  [下部字幕バー (字幕モード選択時 または 3行超長文時のみ表示)]                      |
+--------------------------------------------------------------------------------+
※「📋 ログ」を開くと右側（狭い窓／縦長では下側 flex 領域）にログドロワーが展開
※「✏️ 編集」を押すと上部に非オーバーレイの小さな編集バーが展開（リレーは止めない）

【待機中（準備・操作モード）】
+--------------------------------------------------------------------------------+
| Topbar: [☰] [状態] [各 0/5 回] [chibi-tts] [キュー]                             |
|         [▶ リレー] [🎬 デモ] [🎞 振り返り] [📄 HTML] [✏️ 場面編集] [📋 ログ] [■ 停止] |
+-----------------+----------------------------------------+---------------------+
| Left Sidebar    | [✏️ 場面編集バー (ON時のみ・非オーバーレイ flex 押下げ)]        |
| (会話中は自動収納)+----------------------------------------+---------------------+
| - 参加者/権限    | Main Stage (<img>背景 + 横並びキャラ)    | Log Drawer (開閉式)  |
| - 掲示板MCP     |    [ミオ]     [ヤマト]     [ラッキー]     |  既定: 右            |
| - マスコット接続 |    (頭上吹き出し / 下部字幕)             |  狭幅/縦長: 下       |
| - スレッド作成*  |                                        |  [↓ 最新へ戻る]      |
| - スレッド一覧*  |  [下部字幕バー]                          |                     |
+-----------------+----------------------------------------+---------------------+
| Bottom Composer (会話中は自動収納・本Issueスコープ外)                             |
+--------------------------------------------------------------------------------+
(* スレッド作成・一覧の配置は将来見直し予定のため独立セクション維持)
```

### 見た目・表示の不変条件
1. **参加者は舞台上に常にちょうど 1 回だけ表示する**（同一参加者の重複カード描画を禁止）。
2. **横並びステージ表現**: 縦積みリストではなく、背景上にキャラクター（立ち絵 `<img>` またはアバター）を横並び（下揃え）で大きく配置し、足元に参加者名＋固定色の小さなネームピルを置く。
3. **発話者色は参加者固定**（`participant.manifest.accent_color` をサニタイズ済み `#RGB`/`#RRGGBB` で固定使用）。
4. **発話中は発光を強める**（発話中キャラクターへのスポットライト風グロー・外周発光、および吹き出し／字幕バーのアクセント枠を強調）。
5. **単体マスコット側の吹き出し抑止は維持**（`{prefix}_stage_participation` リース制御は一切緩めず、吹き出しは AI on Stage 舞台側のみに表示）。

---

## 2. UI ↔ コア境界と将来ホスティングへの布石

Issue #4 の方針補足（ローカル版は Tauri＋ローカルサーバー前提、将来ブラウザ UI 化・セルフホスティングで作り直しにならない境界を守る）に従い、通信境界を明確に分離します。

### 2.1 新設クライアント境界：`ui/src/client/stageClient.ts`
- Issue #4 で追加するすべての UI コンポーネント（場面編集・背景管理・ドロワー・吹き出し／字幕）は **`@tauri-apps/*` を直接 import しない**。
- 新規の場面・背景・能力宣言通信は **`stageClient.ts` 経由の HTTP（`127.0.0.1` ループバック API）** を実経路として通す。
- **トークン分離と保管原則**:
  - **UI 操作用トークン（`/api/v1/*`）と外部参加者用 MCP トークン（`/mcp`）は完全に別々の乱数トークンへ分離する**。これにより、参加者として招待された外部 AI が背景アップロードや場面変更を叩く権限昇格を構造的に防ぐ。
  - UI 用トークンは **JS メモリ保持のみとし、`localStorage` / `sessionStorage` へは絶対に保存しない**。
  - **認証トークンを URL（クエリ文字列等）へ絶対に埋め込まない**。すべての HTTP 呼び出しは `Authorization: Bearer <ui_token>` ヘッダを使用する。
- **Blob URL の LRU キャッシュと解放**:
  - ユーザー背景画像は `<img src="...?token=...">` を使わず、`fetch(..., { headers: { Authorization: "Bearer ..." } })` で Blob 取得 → `URL.createObjectURL(blob)` で描画する。
  - `stageClient.ts` 内に `bg_id -> objectUrl` の **軽量 LRU キャッシュ（上限 12 件）** を持ち、同一 `bg_id` の再 fetch とシーク時チラつきを防ぎつつ、上限超過時および終了時に必ず `URL.revokeObjectURL` で解放する。

### 2.2 ローカル HTTP 場面 API（`crates/stage-mcp/src/server.rs` 配下の独立認証スコープ）
既存の `127.0.0.1` ループバック HTTP サーバーに UI 向け `/api/v1/*` を追加します（`/mcp` は MCP トークン検証、`/api/v1/*` は **独立した UI 専用トークン** 検証に厳格分離）。

- **セキュリティ必須要件（全 `/api/v1/*` 共通）**:
  - **`Host` ヘッダ厳格検証**: `127.0.0.1:<port>` / `localhost:<port>` のみ許可し、DNS リバインディングを防止する。
  - **CORS とプリフライト（`OPTIONS`）**: ワイルドカード（`*`）は禁止。Tauri WebView の許可 Origin（`http://127.0.0.1:1420`, `http://localhost:1420`, `http://tauri.localhost`, `https://tauri.localhost`, `tauri://localhost`）のみ許可し、`OPTIONS` プリフライトに対し `Access-Control-Allow-Origin: <一致Origin>` / `Access-Control-Allow-Headers: Authorization, Content-Type` / `Access-Control-Allow-Methods: GET, POST, OPTIONS` を返す。
  - **認証トークン分離**: 定数時間比較で **UI 専用 Bearer トークン** のみ受理（外部参加者 MCP トークンでは `401 Unauthorized` を返す）。

| メソッド & パス | 用途 | 認証・制約 |
|---|---|---|
| `OPTIONS /api/v1/*` | CORS プリフライト応答 | 許可 Origin のみ応答（ワイルドカード禁止） |
| `GET /api/v1/capabilities` | コア側が提供する能力宣言を返却 | UI 専用 `Bearer` 必須（UI 定数ではなくコアから動的取得） |
| `GET /api/v1/backgrounds` | 同梱プリセット＋キャッシュ済みユーザー背景一覧を返却 | UI 専用 `Bearer` 必須 |
| `POST /api/v1/backgrounds` | ユーザー背景画像をアップロード・検証・ハッシュ保存 | UI 専用 `Bearer` 必須、最大 5MB（Base64 受信時も上限明示） |
| `GET /api/v1/backgrounds/{bg_id}` | キャッシュ済みユーザー背景バイナリを返却 | UI 専用 `Bearer` 必須、URL クエリ認証禁止 |
| `POST /api/v1/threads/{thread_id}/scene` | 場面変更（背景・暗転上書き・言葉表示）を JSONL へ記録し UI へ通知 | UI 専用 `Bearer` 必須、同一状態の重複記録スキップ |

### 2.3 コア提供の能力宣言（`GET /api/v1/capabilities`）
```json
{
  "schema_version": 1,
  "runtime_mode": "local_tauri",
  "capabilities": {
    "scene_http_api": true,
    "user_background_upload": true,
    "local_mascot_lease": true,
    "native_download_dir": true,
    "window_exit_auto_leave": true
  }
}
```
将来ホスティング版で `local_mascot_lease: false` や `native_download_dir: false` になった場合も、UI は同じ問い合わせ結果を見て表示・操作を安全に切り替えられます。

### 2.4 本 Issue で Tauri 固有 API が残る箇所（理由と将来代替案）
既存 M1〜M5 の全 `invoke` / `listen` を今回一気に書き換えるとリグレッション範囲が過大になるため、以下のみ Tauri 固有 API を維持します（いずれも `stageClient.ts` または既存 `ui/src/main.ts` 内に局所化）。

| Tauri 固有箇所 | 今回残す理由 | 将来のブラウザ／ホスティング代替案 |
|---|---|---|
| ブート時の接続情報取得（`get_mcp_status` / ローカル UI トークン取得） | 認証トークンを URL へ埋め込まずに安全に WebView へ渡すため | セッション Cookie / ログイン認証（OIDC 等）へ置換 |
| 既存 M1〜M5 の `invoke` / `listen`（リレー・投稿・承認・HTML書き出し等） | 既存 32 Rust テスト＋実機動作済みの安定経路を壊さないため | `stageClient.ts` に HTTP + SSE / WebSocket を段階移植 |
| アプリ終了時（`RunEvent::Exit`）の即時 `leave` 送信 | ブラウザのタブ閉じフックは不安定なためローカル版では Rust 側で保証 | TTL 自動復帰（45秒）＋明示「解除」ボタンで担保 |
| 静的 HTML の OS ダウンロードフォルダ直接保存（`app.path().download_dir()`） | ローカルデスクトップ体験の維持 | `native_download_dir: false` 時にブラウザ Blob ダウンロードへ切替 |

---

## 3. 機能別詳細設計

### 3.1 背景画像の差し替えと自動暗転・ぼかし

#### 同梱プリセット（4 点・外部通信ゼロ・スクリプト非含有の自作素材）
`ui/public/backgrounds/` に外部参照を含まない軽量 WebP イラスト（4 点・計約 615KB）として同梱します。
1. `preset_stage_dark`: 深い夜ステージ（既定・ダークトーン）
2. `preset_warm_lounge`: 暖色ラウンジ／カフェ風（中明度）
3. `preset_daylight_sky`: 明るい青空と雲のテラス（高明度 — **自動暗転・ぼかしの動作検証にも最適**）
4. `preset_board_minimal`: 明るい掲示板・スタジオ風（高明度）

#### ユーザー画像キャッシュ（新規モジュール `crates/stage-core/src/background_cache.rs`）
- **配置**: 場面正本に近い `crates/stage-core/src/background_cache.rs` に配置（`stage-mcp` と `src-tauri` の両方から参照しやすく循環依存がない）。
- **保存先**: `%LOCALAPPDATA%\AIonStage\cache\backgrounds\<bg_id>.<ext>`（`<bg_id>` は `usr_` + 画像バイナリ SHA-256 先頭 24 hex 文字。内容ハッシュにより重複保存を自動防止）。
- **安全検証（ヘッダ先行・fail-closed）**:
  - 許可フォーマット: **PNG / WebP / JPEG** のみ（マジックバイト検査。ユーザー画像の SVG / HTML / GIF 等は完全拒否）
  - ファイルサイズ上限: **5 MB**（5,242,880 bytes）
  - **ヘッダ先行の展開爆弾検査**: 画像全体をメモリ展開せず、PNG（IHDR）/ WebP（VP8/VP8L/VP8X）/ JPEG（SOF）ヘッダのみ先行パースして寸法検証を行う
  - 寸法上限: **幅 4096 px・高さ 4096 px**
  - **総ピクセル数上限: 8 MP（8,388,608 px）**（`4096 × 4096` 等の展開爆弾を拒否）
  - パストラバーサル拒否（`bg_id` は `^[a-z0-9_-]{4,48}$` のみ許可）
  - 原子書き込み（`.tmp` → rename）
- **背景描画方式と EXIF 回転補正**:
  - CSS の `background-image` では `image-orientation` が効かない環境があるため、**背景は必ず専用の `<img class="stage-bg-img">` 要素（`object-fit: cover; image-orientation: from-image;`）で描画する**（スマホ写真の横倒し事故を確実に防止）。
  - Canvas 輝度解析時も `createImageBitmap(blob, { imageOrientation: "from-image" })`（非対応時は `<img>` 経由）を使用する。
- **キャッシュ不在時フォールバック**: 過去スレッド再生時に `background_kind: "user"` の `background_id` がキャッシュから見つからない（削除・別 PC へ移動等）場合、既定の暗い背景（`preset_stage_dark`）を表示し、舞台隅に控えめな案内「背景画像が見つからないため既定背景を表示しています」を表示。

#### 自動暗転・ぼかし（輝度解析＋手動上書き）
- **解析モジュール**: `ui/src/scene/luminance.ts`（純粋関数として Vitest 単体テスト可能にする）。
- **アルゴリズム**:
  1. 背景画像をオフスクリーン Canvas（例: 最大 `96 × 54` へ縮小サンプリング）へ描画し、各ピクセルの相対輝度 $L = 0.2126 R + 0.7152 G + 0.0722 B$（`0.0..=1.0`）を算出。
  2. **全体平均輝度 `meanL`** に加え、**明るい側上位 10% ピクセルの平均輝度 `top10L`** を算出（画面の半分が白い空・字幕裏だけ明るいケースを拾うため）。
  3. 自動判定テーブル:
     - `meanL >= 0.52 || top10L >= 0.72` → **強暗転＋ぼかし**（暗転オーバーレイ `rgba(15, 23, 42, 0.56)`、ぼかし `blur(5px)`）
     - `meanL >= 0.36 || top10L >= 0.56` → **軽暗転＋微ぼかし**（暗転オーバーレイ `rgba(15, 23, 42, 0.30)`、ぼかし `blur(2px)`）
     - それ未満 → **暗転最小**（オーバーレイ `rgba(15, 23, 42, 0.12)`、ぼかし `0px`）
  4. **解析失敗フォールバック**: 将来の別オリジン配信等で Canvas 解析が `SecurityError` 等の例外を出した場合でも処理は落とさず、安全側の **軽暗転（`light` 相当: 暗転 `0.34` / ぼかし `2px`）** へフォールバックする。
- **白縁防止**: 背景 `<img class="stage-bg-img">` は `overflow: hidden` な舞台コンテナ内で **`transform: scale(1.06)`** を掛けてから `filter: blur(...)` を適用し、ぼかし端の白い縁を完全に防ぐ。
- **手動上書き（`dim_override`）**:
  - `auto`（既定・自動判定） / `light`（暗転を弱める） / `strong`（暗転を強める） / `off`（暗転・ぼかしなし）を編集モードで選択可能。

---

### 3.2 タイムラインイベント（JSONL 正本）と振り返り再生再現

#### JSONL イベント追加：`type: "scene_changed"`（`crates/stage-core/src/store.rs`）
`participant_presence` や `permission_changed` と同じく **`seq` は消費するが `res_no` は消費しない**。
ユーザー画像の生データ・ローカルフルパス・トークンは **一切記録しない**。

```json
{
  "event_version": 1,
  "schema_version": 1,
  "type": "scene_changed",
  "seq": 5,
  "thread_id": "conv_20261223_220000_ab12cd",
  "background_kind": "preset",
  "background_id": "preset_daylight_sky",
  "dim_override": "auto",
  "speech_display_mode": "bubble",
  "actor": "human",
  "created_at": "2026-12-23T22:00:05+09:00"
}
```

- **初期状態の記録**:
  - スレッド作成時（`create_thread`）に、その時点の場面設定（既定は `preset_stage_dark` / `dim_override: "auto"` / `speech_display_mode: "subtitle"`）を初期 `scene_changed` イベントとして 1 件記録する。
  - `scene_changed` を 1 件も持たない既存の過去スレッドを読み込んだ場合は、既定値（`preset_stage_dark` / `auto` / `subtitle`）へ安全フォールバックする。
- **連打・肥大化防止**:
  - コア側（`store.rs` / HTTP ハンドラ）で直前の場面状態と完全一致する `scene_changed` は追記せずスキップする。
  - UI 側でも連続切替時は短いデバウンス（例: 250ms）または確定クリック単位で送信する。

#### 振り返りタイムライン（`crates/stage-core/src/timeline.rs`）での `at_ms` 対応付け
壁時計 `created_at` の差分は待ち時間や中断で歪むため使用せず、**JSONL の `seq` 順序と再生キュー列（`TimelineCue`）の再生クロックへ決定論的に対応付け**ます。

- `ReplayTimeline` へ以下を追加（既存フィールドは破壊しない後方互換拡張）：
  - `initial_scene: TimelineSceneState`（最初の投稿 `first_post.seq` より前の最後の `scene_changed`、無ければ既定値）
  - `scene_events: Vec<TimelineSceneEvent>`（`seq`, `at_ms`, `state: TimelineSceneState`）
- `at_ms` の計算規則：
  1. `scene.seq < posts[0].seq`（または投稿 0 件）→ `at_ms = 0`
  2. `posts[i].seq < scene.seq < posts[i+1].seq` → `at_ms = cues[i].start_ms + cues[i].duration_ms`（直前レスの発話終了直後）
  3. `scene.seq > posts.last().seq` → `at_ms = total_duration_ms`
- **再生・シーク適用ルール（`ui/src/replay/helpers.ts`）**:
  - 任意の再生時刻 `currentMs` に対し、**`event.at_ms <= currentMs` を満たす最後の `scene_event`（無ければ `initial_scene`）** を適用する。
  - これにより、再生開始時の冒頭再現・途中切替・巻き戻しシーク・レスクリック頭出しのすべてで背景・暗転上書き・言葉表示モードが決定論的に一致します。
  - **仕様上の注記（発話途中切替の粒度）**: ライブ進行中に「あるレスの読み上げ途中」で背景や言葉表示を切り替えた場合、`scene_changed` は直前レスの `post` より後の `seq` として記録されるため、振り返り再生では**直前キュー終了後（次キュー開始前）のタイミングで切り替わる仕様**とします（壁時計差分に依存しない決定論的再現を優先）。
  - **シーク時プリロードとスムーズ切替**: 振り返り再生の開始時に、対象スレッドの `scene_events` に登場するユーザー `bg_id` を `stageClient.ts` の LRU キャッシュへ先読み（プリロード）し、背景切替時は短いクロスフェード（`opacity` transition）でチラつきを抑えます。

#### 静的 HTML 書き出しとの境界（`crates/stage-core/src/export_html.rs`）
- **ユーザー背景画像は静的 HTML へ自動混入しない**（`background_kind == "user"` は既定テーマへフォールバックし、ローカルパスや画像バイナリを一切埋め込まない）。
- プリセット名や `speech_display_mode` の最小メタのみ共有安全 DTO として扱うか、現行の軽量無音プレイヤーの安全境界を厳守する。

---

### 3.3 言葉表示の選択式（吹き出し／下部字幕）

- **2 モード**:
  - **`bubble`（頭上吹き出し）**: 発話中キャラクターの**頭上に丸い吹き出し＋しっぽ（tail）** をぽわんと表示（コンセプトアート準拠）。参加者名ラベル＋固定の参加者色（`accent_color`）の枠＋発話中はキャラへのスポットライト風発光を強化。
  - **`subtitle`（下部字幕）**: 舞台下部の固定字幕バーに表示。参加者名バッジ＋固定の参加者色＋発話中発光。
- **長文の自動字幕フォールバック（日本語 3 行超判定・1 レス単位固定）**:
  - `bubble` 選択中でも、吹き出しへ表示すると **3 行を超える長文** は吹き出しに詰め込まず、自動で下部字幕バーへ表示する（吹き出し側には短い「💬 字幕へ表示中」インジケータ、または下部字幕のみへ切替）。
  - **発話途中のジャンプ防止**: 1 レスの発話開始時点（テキスト確定時）に 1 回だけ「吹き出しに収まるか／字幕へ逃がすか」を判定してそのレス中は固定し、発話途中で表示位置がワープしないようにする。
  - 判定ロジック（`ui/src/scene/speechDisplay.ts`）:
    - ブラウザ実描画時は吹き出し幅に合わせた非表示測定要素で `scrollHeight > lineHeight * 3.2` を判定。
    - テスト／オフスクリーン環境や改行多数のテキストでは「明示改行 4 行以上」または「全角換算 66 文字超（22文字×3行相当）」をフォールバック基準とする。
  - 全文の正本は常にログドロワー（JSONL 正本）で閲覧可能。
- **単体マスコット抑止の維持**:
  - Desktop Mascot の `{prefix}_stage_participation` リース中は単体マスコット側吹き出し・TTS が抑止されている前提を維持し、吹き出しは AI on Stage 舞台側だけに表示する。

---

### 3.4 ログ開閉ドロワー

- **状態管理（UI ローカル状態・JSONL 非記録）**:
  ```ts
  interface LogDrawerState {
    open: boolean;                  // 既定: true（トップバーの「📋 ログ」ボタンで開閉）
    autoFollow: boolean;            // 既定: true（新着投稿時に最下部へ自動スクロール）
    placement: "right" | "bottom";  // 自動切替
  }
  ```
- **レスポンシブ配置（自動切替・重なり防止・バタつき防止）**:
  - 既定は **右ドロワー**（舞台の右側に配置、幅 360〜420px 程度）。
  - ウィンドウ幅 **`<= 960px`** または縦長（**`window.innerHeight > window.innerWidth`**）では自動で **下ドロワー**（舞台コンテナの**外・下側 flex 領域**、高さ 35〜42vh 程度）へ切り替わる。舞台内の下部字幕バーと物理的に分離されるため、下ドロワーに字幕が隠れることはない。
  - リサイズ時の境界付近でのバタつきを防ぐため、配置判定は短いデバウンス（例: 120ms）＋CSS レイアウトで滑らかに切り替え、ドロワー開閉時も参加者カードの跳ねを最小限に抑える。
  - 閉じている間は舞台が幅・高さ 100% へ広がる。
- **最新追随と手動スクロール停止**:
  - ログコンテナの `scroll` イベントで `const distFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;` を監視。
  - `distFromBottom > 40` でユーザー手動スクロールとみなし `autoFollow = false` にして自動追随を停止し、ドロワー下部にフローティングの **「↓ 最新へ戻る」** ボタンを表示。
  - `distFromBottom <= 20` へ戻るか「↓ 最新へ戻る」を押すと `autoFollow = true` に復帰して最下部へスクロール。

---

### 3.5 小さな編集モード

- **操作導線**: トップバーに **「✏️ 場面編集」** トグルボタンを配置（既定 OFF）。
- **通常モード（OFF）**: 編集パネルは非表示、舞台・参加者・ドロワーの配置は固定。
- **編集モード（ON）**:
  - 舞台コンテナの**上側に非オーバーレイの flex 領域としてコンパクトな編集バーを展開**（舞台を下に押し下げる配置とするため、上段参加者の吹き出しや顔に一切被らない）。リレー・口パク・音声読み上げ・字幕表示は一切止めず、裏で動作し続ける。
  - 編集できる項目は仕様どおり以下に限定：
    1. **背景画像**: 同梱プリセット 4 点のサムネイル選択 ＋ 「🖼 画像を選択」ボタン（ユーザー画像アップロード） ＋ キャッシュ済みユーザー背景の選択
    2. **暗転・ぼかし上書き**: `自動` / `弱` / `強` / `なし`（現在の自動判定結果も小さく表示）
    3. **言葉表示**: `💬 吹き出し` / `📝 下部字幕`
  - 変更すると即座に舞台へ反映し、アクティブなスレッドがあれば `stageClient.setScene(...)` 経由で `scene_changed` を JSONL へ記録する（振り返り再生中は読み取り専用のため編集パネルの記録を無効化または閲覧専用表示にする）。

---

## 4. 変更対象ファイル一覧（見込み）

| ファイル（リポジトリルート相対パス） | 変更概要 |
|---|---|
| `crates/stage-core/src/background_cache.rs` | **新規**: ユーザー背景キャッシュ（PNG/WebP/JPEG 検証・5MB/4096px/8MP 制限・SHA-256 重複防止・原子保存） |
| `crates/stage-core/src/store.rs` | `SceneChangedRecord` と `append_scene_changed` 追加（`res_no` 非消費・重複スキップ）、`ThreadDetail.scene_events` 読込 |
| `crates/stage-core/src/timeline.rs` | `TimelineSceneState` / `TimelineSceneEvent` 追加、`seq` ベースの `at_ms` 対応付け |
| `crates/stage-core/src/lib.rs` | `background_cache` モジュール公開 |
| `crates/stage-mcp/src/server.rs` | UI 向け `/api/v1/capabilities`, `/api/v1/backgrounds`, `/api/v1/backgrounds/{id}`, `/api/v1/threads/{id}/scene` ルート追加（Bearer 認証・Origin/Host 検証） |
| `src-tauri/src/lib.rs` | `BackgroundCache` 初期化、スレッド作成時の初期 `scene_changed` 記録、`stage:scene_changed` イベント転送、UI 用ローカル HTTP ブリッジ情報提供 |
| `ui/public/backgrounds/*.webp` | **新規**: 同梱プリセット背景 4 点（外部通信ゼロ・WebP） |
| `ui/src/client/stageClient.ts` | **新規**: UI ↔ コア境界クライアント（HTTP 場面 API・Bearer 経由 Blob 取得・能力宣言取得） |
| `ui/src/scene/luminance.ts` | **新規**: 平均＋上位 10% 輝度解析・自動暗転/ぼかし判定（純粋関数） |
| `ui/src/scene/speechDisplay.ts` | **新規**: 吹き出し／下部字幕切替・3 行超長文の自動字幕フォールバック判定 |
| `ui/src/replay/helpers.ts` | 再生時刻 `currentMs` に対する `resolveSceneAtMs` ヘルパー追加 |
| `ui/src/types/stage.ts` | 場面・背景・能力宣言・ドロワー・`TimelineSceneEvent` 型追加 |
| `ui/index.html` / `ui/src/style.css` / `ui/src/main.ts` | 舞台主役レイアウト、背景＋白縁防止ぼかし、吹き出し／下部字幕、右/下自動切替ログドロワー、小さな編集モード統合 |
| `docs/jsonl-schema-v1.md` / `README.md` | `scene_changed` イベント仕様および Issue #4 機能説明の追記 |
| `tests/unit/stage_ui.test.ts` | 輝度判定（平均＋上位 10%）・3 行超長文判定・`resolveSceneAtMs`（冒頭/途中/巻き戻しシーク）テスト追加 |

---

## 5. 検証計画（完了条件 6 項目の対応）

| 完了条件 | 自動テスト | CUA 実機確認 |
|---|---|---|
| 1. 背景画像を切り替えられ、明るい背景でも字幕と顔が読める | `background_cache.rs`（`.png` 偽装 SVG/テキスト拒否、`../` パストラバーサル、`4097px`/8MP 超ダミーヘッダ拒否、同一内容 SHA-256 重複防止）、`luminance.ts`（高平均・夜景＋一部真っ白での `top10L` 発動・青空強暗転・Canvas 失敗時 `light` フォールバック・手動上書き） | 明るいプリセット（`preset_daylight_sky`）＋ユーザー画像へ切替し、暗転・ぼかし・白縁なし・可読性をスクリーンショット確認 |
| 2. 吹き出し／下部字幕を切り替えられ、発話者と色が分かる | `speechDisplay.ts`（3 行超え長文の自動字幕フォールバック・参加者色保持） | 吹き出し／下部字幕を切替え、発話者名・固定色・発話中発光強化を確認 |
| 3. ログドロワーを開閉でき、狭い窓では下に回る | ドロワー配置判定ロジック（幅 `<= 960px` / 縦長）＋手動スクロール追随停止テスト | ドロワー開閉・狭いウィンドウサイズでの下配置自動切替・スクロール追随停止を確認 |
| 4. 編集モード中もリレーが止まらない | 既存 `relay.rs` テスト＋編集トグル状態非干渉確認 | デモ掛け合い／モックリレー進行中に「✏️ 場面編集」を開き背景・言葉表示を切り替えて停止しないことを確認 |
| 5. 背景・言葉表示の切替が振り返り再生で再現される | `store.rs`（`scene_changed` 永続・`res_no` 非消費・重複スキップ）、`timeline.rs`（`at_ms` 付与）、`resolveSceneAtMs`（冒頭/途中/巻き戻し） | スレッド内で背景・言葉表示を切り替えた後、振り返り再生＋シークで再現されることを確認 |
| 6. 既存の参加・リレー・リース動作が壊れていない | `npm test`（Vitest 全件 + Rust ワークスペース全件・警告 0） | 既存モックマスコット接続・`🎭 舞台参加中`・解除が壊れていないことを確認 |
