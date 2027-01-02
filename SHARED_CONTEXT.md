# AI on Stage 共有コンテキスト

全担当が開始時に読み、引き継ぐ前にこのファイルを更新する。長い経過は Issue へ。判断を変えるときは旧判断を「失効」として短く残し、訂正と理由を書く。秘密情報、トークン、招待URL、参照音声、個人データは記載しない。

## Goal ｜ 目的と完成条件

友人とAIが同じ場に集まり、リアルタイムで掛け合えること。親 [#28](https://github.com/mowthow-works/ai-on-stage/issues/28) → [#84](https://github.com/mowthow-works/ai-on-stage/issues/84)。ローカル版の舞台をWebでも使い、両版の回帰を #90 で確認してから移行を判断する。

## Current State ｜ 現在地

- 実装担当 Antigravity、次のレビュー担当 Codex、仕様判断はもじゃもじゃ。作業枝 `feat/90-regression-verification`（起点は `383e275`、`origin/feat/95-history-search`）。#85〜#89・#91〜#95 の実装、#90 の自動回帰検証、およびローカル Tauri GUI＋ホスティング版実機検証（Windows PC・Android スマホ・マスコット）が完了。
- #85〜#89、#91〜#95 まで Push 済み。#90（自動回帰検証＋実機検証修正・全 Codex LGTM）を `feat/90-regression-verification` へ Push 済み。main 未マージ。
- #90 で `cargo test --workspace`（`stage-selfhost` 10件・Tauri `ai-on-stage` 12件含む全クレート）、`build:ui` / `build:web`、UI 単体 59 件、サーバー Python 結合 38 件（Docker 専用 1 件 skip）、`npm.cmd run test:web` 全 6 スイート（閉会 WAV ドレイン Regression 5 含む）が通過。詳細は[検証履歴](docs/selfhost-ui-handoff.md)。

## Architecture ｜ 設計と理由

- [設計思想](docs/design-principles.md)を読む。ロビーは会場の入場演出、舞台はスレッドの登壇者。閲覧先を変えても所属は変えない。タブ別の購読とブラウザ共通の本人認証を区別し、認可はサーバーで行う。
- `ui/index.html` と `ui/src/main.ts` が両版の原本。Viteでデスクトップ入口を `ui/web/platform.ts` に交換。Webの認証・SSE・再生・場面ストア（`ui/web/sceneStore.ts`）を分離し、ローカルの StageClient や保存先をブラウザから呼ばない。通常の承認後は `?view=stage`、比較用は `?view=classic`。
- サーバー（`crates/stage-selfhost`）は DB マイグレーション `007.sql` で `threads.scene_json` / `scene_revision` を追加し、`set_thread_scene`（`expected_scene_revision` 楽観ロック、作成者・管理者/委譲者のみ、配布済み6種のプリセットID許可リスト検証、`log_layout` 非保存）と SSE の `scene` 変更通知を提供。`list_threads` 一覧は `scene_revision` のみ返し、`scene` 本体は `read_thread` / `stage` に限定。`snapshot` に `venue_id` を含めブラウザ保存キーを構造化。

## Constraints ｜ 境界

- ローカルの操作、保存形式、IPC、録画用DOMを守る。破壊的変更が必要なら止めて本人に相談する。従来画面の撤去は #90 で判定。管理・入場経路を残す。
- 専用worktree（`E:/Project/DesktopGadgets/AIonStage/target/selfhost-58`）で作業。親ディレクトリの dev/v0.4.0、他人の差分、個人設定、.agents、録画・素材には触れない。外部公開、実データ変更、mainマージは別途承認。Issueごとに検証・コミット・Pushし、勝手に閉じない。

## Decisions ｜ 決定

- 端末名で固定せず、表示領域と操作環境で判断。
  - **スマホ・狭幅環境**（幅 `<= 768px` または横向き高さ `<= 540px`）：舞台閲覧・会話参加を優先し、場面編集ボタン自体を非表示。上部バーは 1 行（`☰`・`🏛 ロビー`・`音声有効化`・`📋 ログ`・`🎭 没入`・`⋯`）とし、`⋯` 内に音声モード・`💬 言葉: 吹き出し／下部字幕`・更新・従来画面を収める。ログは初期閉じ、進行バーは 1 行横スクロール、投稿欄はコンパクト化。
  - **タッチ主体タブレット**（広幅かつ `!any-pointer: fine` & `pointer: coarse`）：ボタン操作の場面編集は利用可、ドラッグ自由配置・リサイズハンドル・グリッド・スナップ・整列・フロートログドラッグ等のマウス前提編集は非表示。外付けマウス付きタブレット（`any-pointer: fine`）はフル編集可。
  - **PC・マウス付きタブレット**（広幅・精密ポインタ）：フルの場面編集（背景画像/動画・暗転・ぼかし・自動等分/スポット・自由配置・グリッド/スナップ/整列・個別サイズ/Z順/表示形式・吹き出し/字幕・ログ4配置/リサイズ・リセット・明示的な共有初期値消去・没入/復帰）を提供。
- **作成者初期値と閲覧者個人設定の優先順位・保存範囲**：
  - 優先順位：`閲覧者の個人上書き（localStorage、`venue_id:event_id:participant_id:thread:{id}`、ロビーは `:lobby`）` ＞ `作成者の初期値（サーバー自動保存、scene_revision 付き）` ＞ `既定値`。
  - UI の自動公開はスレッド作成者のみ（委譲者の個人編集では共有初期値を変えない）とし、共有初期値に対する共有対象フィールドの編集差分のみ送信（`log_layout` は個人設定のみ）。`📋 ログ` の開閉は一時的な閲覧操作として扱い、個人設定を保存しない。
  - リセット（`↺ リセット` / `↺ 初期値に戻す`）は個人上書き解除のみ。共有初期値の消去は作成者・管理者/委譲者向けの明示ボタン（`🗑 共有初期値を消去`）に分離。
  - 作成者が初期値を更新した時、個人上書き済みの閲覧者には黙って上書きせず適用通知バナーを表示し、見送り時は `dismissed_revision` を永続化して再通知を防止。楽観ロック 409 競合時は未保存編集を維持したまま競合バナーを表示。
  - 端末持込の画像・動画はサーバーに永続化せず本人の IndexedDB（`venue_id:event_id:participant_id` 分離、動画は縦長 FHD 1080×1920 も許容・有限正値検証）のみに保存。作成者が持込素材を使用中はサーバー側へプリセット背景をフォールバック保存し、画面へ案内表示。
- 失効した候補「対応ブラウザならスマホでも録画」を訂正。#91 は PC（広幅＋`any-pointer: fine`＋API 対応）のスレッド舞台限定（`?view=stage` へ承認済み参加者として入場し `control && open` を持つスレッド作成者・委譲者が対象。`/admin` 専用セッションからの直接録画は初版対象外）、画質はローカル踏襲（standard/high/ultra）、サーバー短期 TTL リース（5秒更新・TTL 20秒、送信時刻基準のローカル期限監視）で他参加者へ「🔴 録画中」（録画者 ID 非配信）を通知し、端末へ直接ダウンロード保存。スマホは OS の画面収録を案内。サーバー保管・録画の振り返りは見送り。PiPは #67。

## Open Questions ｜ 判断待ち

- #92〜95 は進行・設定・参加者・履歴の採否を決める課題。全機能の移植指示ではない。録画権限と既存ロールの対応は #91 で決める。

## Failures ｜ 再発防止

- 失効した方針はWeb専用の舞台を別に作り込むこと。機能差が拡大したため既存の舞台UIを共用する。PoCをマージしない。
- 調査時に再読込でぼかしが消失、390px幅で一覧が舞台を覆った件は #89 で修正・結合テスト（`scripts/test-settings.mjs`）で再発防止を追加。Dockerビルド並行時の字幕遅延は原因未確定。基準を緩めず負荷条件を記録する。

## Next ｜ 最初の作業

1. Docker コンテナ配信（`ContainerRestart` 含む）および iOS 実機の最終確認後、旧 Web 舞台の重複整理および `main` へのマージ方針を決定する。

## Compare ｜ 判断が割れる場合だけ

同一Issue・同一メモ・同一開始SHAから別ブランチまたは別worktreeで比較する。提出物は差分、テスト結果、設計判断、未確認事項。別モデルファミリーが完成条件、既存互換性、差分の小ささ、テスト・実機の裏付け、引き継ぎやすさで評価し、採用理由をここに残す。通常の #89 はAntigravityが担当し、Codexがレビューする。
