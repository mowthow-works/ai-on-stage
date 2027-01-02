# AI on Stage ホスティング版の引き継ぎ

再開時は [AI on Stage の設計思想](design-principles.md) と以下の実装状況を合わせて確認する。

**[#89](https://github.com/mowthow-works/ai-on-stage/issues/89)・[#91](https://github.com/mowthow-works/ai-on-stage/issues/91)〜[#95](https://github.com/mowthow-works/ai-on-stage/issues/95) 実装完了、[#90](https://github.com/mowthow-works/ai-on-stage/issues/90) 自動回帰検証合格。** Windows の作業ツリーは `E:\Project\DesktopGadgets\AIonStage\target\selfhost-58`。作業枝は `feat/90-regression-verification`（起点 `383e275`、`origin/feat/95-history-search`）。資料更新時点で main には未マージ。

## #90 回帰検証結果と切り替え判定（#89・#91〜#95 統合後）

### 1. 自動回帰テスト結果（すべて PASS）
- **全 Rust ワークスペース（ローカル Tauri + ホスティング）**: `cargo test --workspace` 全件通過（`ai-on-stage` 12件、`stage-audio` 5件、`stage-core` 38件、`stage-selfhost` 9件ほか全クレート）。
- **両版フロントエンドビルド・単体テスト**: `npm.cmd run build:ui`、`npm.cmd run build:web`、`npm.cmd run test:unit -- --maxWorkers=3`（9 ファイル 57 件すべて通過）。
- **サーバー側 Python 結合テスト（6 スイート）**: `test_admission.py` / `test_events.py` / `test_history.py` / `test_media.py` / `test_operations.py` / `test_threads.py`（38 件通過、Docker Compose 専用の `ContainerRestart` 1 件のみ skip）。
- **Web 共通画面＋従来管理画面 E2E（`STAGE_TEST_TTS=1`）**: `npm.cmd run test:web` 全 6 スイート通過（`--stream` / `--actions` / `--media` / `--settings` / `--recording` / 既定フルスイート）。
  - `#90` 回帰検証中に検知した 2 点（スマホ幅でのスレッド選択直後のサイドバー即時閉鎖を `ui/web/platform.ts::reader.select` へ追加、`scripts/test-web.mjs` の `#historyCount` 待機条件を `#95` 新表記 `/0 件/` へ追従）を修正し再通過を確認。

### 2. 管理機能回帰チェックリスト（#90 コメント確認）
- 開閉場、招待 URL、AI 参加トークン発行、承認（フル参加）・見学・拒否・承認取消、管理権限の委譲・解除、AI 一時退出（`exit_ai`、承認取消との違いをツールチップ明記）: すべて維持・通過を確認。
- アーカイブ・解除、管理者の投稿削除（`（管理者が削除）` 種別区別＋任意理由対応）、アーカイブ後のスレッド削除、一般参加者と委譲者の権限差: すべて維持・通過を確認。

### 3. ローカル版限定機能とホスティング版の位置づけ
| 機能 | ローカル版（Tauri） | ホスティング版（Web 共有舞台） |
| --- | :---: | :---: |
| 場面編集・個人設定 | ✅ | ✅ PC/マウス付きタブレット（スマホは表示専用、持込素材は端末 IndexedDB 限定） |
| 舞台録画 | ✅（Tauri 保存＋振り返り再生） | ✅ PC のスレッド舞台限定・端末ダウンロード保存（サーバー保存・振り返りは見送り、スマホは OS 収録案内） |
| 履歴横断検索・絞り込み・撤回理由 | ✅ | ✅ 会場内横断・絞り込み・最大 120 文字任意理由・静的 HTML 保存（会話ログ音声再生は見送り） |
| 参加者別ミュート・代替話者・個人画像 | ✅ | ✅ 閲覧者個人の `localStorage` / IndexedDB のみ保存（共有端末向け一括消去あり） |
| マスコット探索・D&D・ローカル音声エンジン（irodori-cpu/VOICEVOX） | ✅ | 対象外（端末専用） |
| PiP | — | 別 Issue（#67） |

### 4. 実機検証結果と残確認項目
- **ローカル Tauri GUI 実アプリ（通常データディレクトリ互換確認）**: **合格**（既存データ維持、マスコット D&D 招待、ラッキー・メガネ秘書・Antigravity による 4 ラウンドリレー会話、録画・振り返り再生、場面編集、履歴検索を確認）。
- **ホスティング版 実機検証（Windows PC＋実機 Android スマホ＋デスクトップマスコット、Cloudflare Tunnel 経由）**: **合格**
  - 実機検証で発見・修正した主な項目（すべて Codex レビュー LGTM・ユニット/E2E 検証済み）：
    - 承認済み退出者（`exited=1`）の再入場（`apply`/`board_join`）を自動再入場へ改善（Rust 単体テスト追加、`stage-selfhost` 10/10 PASS）。
    - マスコット持込アバターの白背景自動透過を厳格 CSP（`img-src 'self' blob:`）適合の `blob:` PNG 出力（`convertImageToCutoutBlob`）へ対応し、スレッド遷移時の壊れ画像（ALT）と取得競合リークを解消。
    - Canvas 録画での Animated WebP（`VOICE ONLY` 外周リング／AI アニメ）フレーム再生（`ImageDecoder`＋64 MiB 共有予約予算＋停止時中断解放）、MP4 `moof` 実メディア長ベース補正＋録音用無音キープアライブ、吹き出し下端アンカーによる顔被り回避、閉会投稿時の読み上げ完了待ちドレイン（E2E Regression 5 追加）および SSE `reset`/再接続時の読み上げ維持を実装。
    - 感情タグの記号バッジ（`♪`/`✦`/`…`/`!!`/`💧`）＋吹き出しタグ除去、司会ターンの「閉会する」誤選択防止、PC 入力欄の最大幅（`960px`）最適化、スマホ UI 調整（`100dvh`、コンパクトヘッダー、`🔴 録画中` 右上配置、登場演出のアバター座標追従、会場管理からの共通舞台復帰導線、`/admin` 申請件数表示）。
- **残確認項目**:
  - **Docker コンテナ配信** での最新ビルド起動・再起動確認（`ContainerRestart` 含む）。
  - **iOS 実機** での表示・操作確認。

### 5. 旧 Web 舞台の整理判定と切り戻し手順
- **判定**: 自動回帰試験は全件合格したものの、実機スマホ・コンテナ配信・隔離 Tauri GUI の最終手動確認を残しているため、**現時点では入場画面（`#gate`）・会場管理モーダル（`#manage`）および比較・切り戻し用の `?view=classic` を維持**し、旧 Web 舞台描画の削除は実機確認完了後に判断する。
- **切り戻し手順**:
  1. **参加者単位の即時切り戻し**: 共通画面上部の「従来画面」リンク、または URL に `?view=classic` を付与して即座に従来 Web 舞台へ切り替え可能。
  2. **配信全体の切り戻し**:
     - 新規入場時の既定遷移を戻す：`ui/web/main.ts` の承認後リダイレクト先（`?view=stage`）を差し戻す。
     - 既存の `?view=stage` ブックマーク・開いているタブも含めて従来画面へ戻す：`crates/stage-selfhost/src/api.rs` の `?view=stage` 配信分岐を従来画面側へ差し戻す。
     - **再配備**: ローカル実行は `npm.cmd run build:web` と `cargo build --locked -p stage-selfhost` 後にサーバーを再起動する。Docker 配信は Web ビルド（`dist-web`）がイメージに同梱されるため、`crates/stage-selfhost/Dockerfile` のイメージを再ビルドしてコンテナを再配備する（DB スキーマ v7〜v11 はすべて後方互換のカラム・テーブル追加のみのためロールバック不要）。

## #89・#91〜#95 の到達点（要約）
- **#89 (`f17c9ab`)**: DB v7 `threads.scene_json` / `scene_revision`、楽観ロック、個人設定 `localStorage` / 持込素材 IndexedDB 分離、スマホ/タブレット最適レイアウト。
- **#91 (`ede9e5d`)**: DB v8 `recording_leases`、PC 限定舞台録画＋端末ダウンロード＋他参加者への `🔴 録画中` 表示。
- **#92 (`b08e0c7`)**: DB v9 連続パス上限、人間用 `snapshot.my_turn`、指名通知、パス、即時開始、停止中閉会。
- **#93 (`723643f`)**: DB v10 `max_rounds` (1..50)・`wait_for_speech`・`relay_prompt` (1000文字)、`max_rounds_reached` 最終 WAV 保持・スケジュール直列化。
- **#94 (`0be0074`)**: 閲覧者個人の個別ミュート・chibi-tts 話者・IndexedDB カスタム画像（マジックヘッダ＆デコード前 16MP 検証）・種別/管理バッジ・他者登壇/降壇・全員降壇 `clear_thread_cast`・共有端末向け個人設定消去。
- **#95 (`383e275`)**: DB v11 `withdraw_reason`（最大 120 文字・管理者削除区別維持）、会場内横断検索 `search_posts`、ロビー横断検索＆撤回 SSE 即時無効化、静的 HTML 保存維持。

## #88 の到達点

- 共通画面と従来画面が `ui/web/media.ts` を共用する。各画面から音声モード、再生ボタン、アバターの参照を渡す。共通画面はローカル版の `setLiveSpeechDisplay` で吹き出しと長文字幕を表示する。既定は本人 WAV 優先。上部のボタンでタブごとに音声を有効にする。
- 初回表示・再接続では snapshot の最終発言番号までを履歴として扱う。自分の投稿後の更新と SSE が競合しても一度だけ再生する。同じ舞台の更新では再生を維持し、撤回・停止・切替・切断で対象の再生を解除する。
- Edge と実サーバーでの確認は `node scripts/test-web.mjs --media`。環境変数 `STAGE_TEST_TTS=1` で読み上げと遅延時代替も試験する。実音の録音比較ではなく Web Audio の時刻、DOM、画像の変化を測る。回線条件は CDP で模擬。スマホ実機での表示と操作は別途確認する。
- #89 ではスマホのレイアウトを相談してから進める。上部の音声操作、一覧、投稿欄、字幕が小さい画面で競合しないか確認する。

## #87 の到達点

- 共通画面はタブごとに選択中の舞台を購読する。別スレッドの発言は一覧の件数・時刻だけを更新する。ロビーでの登場演出は入場時だけで、舞台切替や再接続では流さない。
- 切替時は前の通信を中断し、受信済みの古い応答も破棄する。欠番はサーバーの reset、切断は再接続を契機に snapshot と venue_seq を取り直す。通知の番号は配信対象の絞り込みでも飛ぶ。参加者・開催・世代が変わったら以前の購読を引き継がない。
- Edge と実サーバーで同一認証の舞台2タブとロビー、別参加者の入場、下書き、遅延応答、サーバー再起動、全タブ退出を確認。再試験は `node scripts/test-web.mjs --stream`。承認取消は `--actions`、欠番と旧世代は `python -B crates/stage-selfhost/test_events.py Events`。


## #86 の到達点

- 参加者画面は `ui/web/actions.ts` で本人・役割・スレッド状態に応じてローカルの作成フォーム、投稿欄、指名欄、履歴を接続する。本人は認証済みセッションで決まり、作成者、司会、管理者の権限を区別する。履歴検索・保存は従来の Web 版と共用。
- 実サーバーと Edge の管理者・同名の参加者3人で、登壇・降壇、投稿、指名、停止、司会交代、再開、閉会、撤回、HTML 保存、委譲と承認取消、退出・再入場・ログアウトを確認。見学者の登壇・投稿・開始はサーバーでも拒否。再試験は `node scripts/test-web.mjs --actions`。
- 自動没入で「指名を確認」が隠れたため Web は手動没入とした。従来画面は音声と会場管理用に残している。

## #85 で確認した範囲

- 招待 URL から承認後に `?view=stage` へ移動。Web ビルドでもローカル版の HTML、CSS、main.ts を使う。Vite がデスクトップの入口を `ui/web/platform.ts` に解決し、`stageView.ts` が認証済み snapshot を共通の表示形式へ変換する。サーバーと dist-web は同じ版に更新する。
- #85 時点では閲覧・手動更新（直近100件まで）。#86 で操作をつなぎ、#87 で SSE と復帰、#88 で音声を接続する。読取側の画面制御を認可の代用にしない。
- Windows の Edge と実サーバーで申請、承認、ロビーと登壇者の区別、スレッド別の履歴、従来画面への遷移を検証。WSL2 Docker からも通常の招待 URL 経由で表示できた。390×844 の Edge ではスレッド選択後に一覧が閉じることとロビー復帰を確認。スマホ実機は未試験。レイアウト設計は #89 で相談する。
- 隔離した Tauri で参加、スレッド作成、投稿を確認。単体44件、stage-selfhost の Rust テスト、両ビルド、TTS 有効の結合試験が通過。従来画面の音声試験では Docker ビルドと並行した回に次の吹き出しが約0.95秒遅れた。基準変更なしの再試験では通過。原因未確定のため #88・#90 でも負荷時の同期を確認する。

## 今回の判断と再開手順

1. 最初に [技術調査と検証画面](selfhost-ui-research/report.md) を読む。通常の招待 URL から入場した後、**ローカル版の画面を原本にして、同じロビーと舞台を開く**。Web 専用の入場・管理は維持する。#82 は発話表示の共有まで完了した。以後は画面全体の共用を完了条件とする。
2. 作業ツリー・履歴を確認し、既に続きがあればそこから進める。未着手なら上記ブランチの先端から #87 用ブランチを切る。過去の PoC や #79 時点に戻さない。
3. 隔離試験ではローカルの HTML、CSS、main.ts のハッシュを保ち、接続アダプターだけを交換して実サーバーと双方向に投稿できた。試験では承認済み Cookie と HTML 応答差し替えを使用した。試験アダプターは未収録。まず通常配信の読み取り経路を通し、既存 Web 舞台を比較用に残す。
4. 端末専用の StageClient、探索・定期監視、固定の p_human をそのまま Web に持ち込まない。Web 版の認証・SSE と #80・#81 の再生制御を生かす。ローカルの既存データ、IPC、画面操作に破壊的変更が必要なら止めて相談する。

## 残作業

親 [#28](https://github.com/mowthow-works/ai-on-stage/issues/28) → [#84](https://github.com/mowthow-works/ai-on-stage/issues/84)。各 Issue の完了条件を確認し、順番に実装・検証する。

| 順番 | 完了の目安 |
| --- | --- |
| [#85](https://github.com/mowthow-works/ai-on-stage/issues/85) | 実装・検証済み。通常の招待 URL から共通画面へ入り、ロビー、スレッド、履歴を表示。Docker で配信確認 |
| [#86](https://github.com/mowthow-works/ai-on-stage/issues/86) | 実装・検証済み。本人・権限に従い、投稿、司会進行、復旧、履歴操作を実行 |
| [#87](https://github.com/mowthow-works/ai-on-stage/issues/87) | 実装・検証済み。タブごとに SSE を購読し、切断・再接続・世代変更時の混入を防止 |
| [#88](https://github.com/mowthow-works/ai-on-stage/issues/88) | 実装・検証済み。共通の舞台で本人 WAV・代替音声・アバター・口パク・発話表示を同期 |
| [#89](https://github.com/mowthow-works/ai-on-stage/issues/89) | 場面編集、個人設定の保存、狭い画面での選択後の操作を確認 |
| [#90](https://github.com/mowthow-works/ai-on-stage/issues/90) | Tauri と Web の回帰試験。合格後に旧 Web 舞台の重複部分を整理。main へのマージは別途判断 |

WSL2 でホスティング版を起動する場合は [検証サーバー起動手順](selfhost-wsl2-runbook.md)、各変更の設計と結果は [舞台 UI の共通化・検証記録](selfhost-ui-sharing.md) を参照する。

## 再開場所と方針

- 作業前に対象 worktree で `git status -sb` と `git log -6 --oneline` を実行する。親ディレクトリは別ブランチを使用している。
- ローカル版の舞台 UI を母体にする。画面描画とタグ規則を共用し、Tauri IPC、Web の認証・SSE、各版の再生制御はそれぞれの入口で扱う。録画が参照する DOM、ローカルの保存形式、既存の操作を維持する。
- Issue ごとに検証、対象ファイルを明示してコミット、Push。重要な設計判断はラッキー（Muse）とユーザーに相談する。`.agents/`、個人設定、資格情報、試験会場の招待 URL、DB、録画はコミット対象外。main へのマージは別途判断する。
- [#28](https://github.com/mowthow-works/ai-on-stage/issues/28) → [#62](https://github.com/mowthow-works/ai-on-stage/issues/62) が親。旧 `feat/selfhost-prototype` は参照用。旧試作の WSL2 worktree と現在の Windows worktree は別履歴。

## #83 までの実装・検証記録

| Issue | コミット | 変更 |
| --- | --- | --- |
| [#79 Tauri 依存の分離](https://github.com/mowthow-works/ai-on-stage/issues/79) | `42e794b` | invoke と listen を薄いデスクトップアダプターに集約。既存の72コマンド・24イベントとローカルのビルド成果物を維持。 |
| [#82 舞台表示の共通化](https://github.com/mowthow-works/ai-on-stage/issues/82) | `4bfaf73` | ローカルの吹き出し・字幕・話者表示・長文判定を Web でも使用。録画が参照する DOM を維持し、Web バンドルからの Tauri 依存の除外を確認。 |
| [#80 Web 再生と表示の同期](https://github.com/mowthow-works/ai-on-stage/issues/80) | `a89a771` | 最初の有音区間で表示し、最後の区間で終了。履歴は即時更新。撤回・停止・接続切替で再生と表示を解除。無音時は文字数で3〜5秒ずつ表示し、15秒以上待った投稿は履歴に残す。 |
| [#81 感情タグの読み上げ除外](https://github.com/mowthow-works/ai-on-stage/issues/81) | `e29cdf1` | ローカルのリプレイと同じ Rust のタグ除去関数を使用。Web の snapshot・SSE にある読み上げ専用本文を通常合成と WAV 代替の両方に渡す。投稿原文、表情、本人 WAV は維持。 |
| [#83 PC・Android の回帰検証](https://github.com/mowthow-works/ai-on-stage/issues/83) | `a06cef5` | 下記の回帰検証を実施し、記録のみを追加。 |

## #83 時点の検証結果と範囲

以下は従来の Web 舞台での結果。新しい共通画面では #90 で再検証する。

- Windows の Tauri/WebView2 を隔離プロファイルで起動。人間の司会とテスト参加者の発言・閉会、没入表示、場面編集、リレーの自動録画、保存動画の再生を確認した。#80・#81 ではローカルのビルド成果物22ファイルのハッシュも変更前と一致した。
- Windows の Edge と実サーバーで `STAGE_TEST_TTS=1` の結合テストが通過。2タブ、見学、再接続、撤回・停止、長い発話中の連投、遅れて届く再生完了、通常合成と WAV 遅延時の代替再生を確認した。単体テスト42件も通過した。
- Android Chrome の前面タブで、約18秒の一人目の WAV と字幕、続く約6秒の二人目の WAV と吹き出し、発話終了後の消去を聞き取りと画面で確認した。PC の会場タブを閉じて Android 単独でも再試行した。
- PC Web の試験は Web Audio と表示の計測。スピーカーでの聴感、手動のウィンドウキャプチャ、Android のバックグラウンド、iOS、PiP は今回の対象外。PiP は [#67](https://github.com/mowthow-works/ai-on-stage/issues/67)。

## 実装の入口

| 対象 | 主なファイル |
| --- | --- |
| 共通の舞台表示と録画の DOM | `ui/src/scene/speechDisplay.ts`、`ui/index.html`、`ui/src/stage/stageRecorder.ts` |
| ローカルの発話状態と Tauri アダプター | `ui/src/main.ts`、`ui/src/platform/desktop.ts` |
| Web の履歴・表示・再生・接続 | `ui/web/main.ts`、`ui/web/media.ts`、`ui/web/transport.ts` |
| Rust のタグ除去と Web 向け応答 | `crates/stage-core/src/emotion.rs`、`crates/stage-selfhost/src/events.rs` |
| Web 配布と結合試験 | `vite.web.config.ts`、`crates/stage-selfhost/Dockerfile.dockerignore`、`scripts/test-web.mjs`、`scripts/test-media.mjs` |

## Windows の検証コマンド

対象 worktree のルートで実行する。依存関係が未導入なら先に `npm.cmd ci` を実行する。

```powershell
npm.cmd run build:ui
npm.cmd run test:unit -- --maxWorkers=3
npm.cmd run build:web
cargo build --locked -p stage-selfhost
$env:STAGE_TEST_TTS = '1'
npm.cmd run test:web
Remove-Item Env:STAGE_TEST_TTS
```

Web 結合テストは一時データ、ループバック、Edge の別プロファイルを使う。TTS の初回モデル取得には外部通信が必要。通常の PC 試験は Cloudflare Tunnel を使わない。ローカル版の起動は `npm.cmd run tauri:dev`。自動操作では普段の会話データと WebView2 プロファイルを分離する。

## マージ時に確認する Issue

調査時の既定ブランチは main。Open の PR はなく、次の24件に対応するコミットには番号参照のみがあり、自動クローズ用の指定はない。実装ブランチの Push 時点では閉じない。

| 対象 | 対応する変更 |
| --- | --- |
| #58〜#65（8件） | ホスティング基盤・運用。cc29fcf から 9806bef までの該当コミット |
| #68〜#78（11件） | レビュー対応。4f5f9c9 から 36b3f5f まで |
| #79〜#83（5件） | 本資料の実装・検証記録。#83 は旧 Web 舞台が対象 |

main 向け PR 作成時は各 Issue の完了条件と差分を照合し、完了分だけを PR 本文で一件ずつ `Closes #番号` と指定する。GitHub の関連付け上限は PR ごとに10件。1本にまとめる場合、関連付け切れの分はマージ後に照合し、マージ先を記録して個別に閉じる。自動クローズ設定の有効性も確認する。[GitHub の関連付け仕様](https://docs.github.com/en/issues/tracking-your-work-with-issues/using-issues/linking-a-pull-request-to-an-issue)

親 #28、試作のみの #67（PiP）、新規 #84〜#90、その他の別作業はこの24件に含めない。親の完了は子 Issue の状態と当初の目的で判断する。
