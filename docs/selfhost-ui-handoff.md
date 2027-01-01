# 舞台 UI 共通化の引き継ぎ（#79 完了時点）

次は [#82](https://github.com/mowthow-works/ai-on-stage/issues/82)。ローカル版で磨いてきた舞台を Web でも使い、以後の改善を両版へ届ける。まず同じ掛け合いを両版で再現し、表示と音声の違いを確認できるところまで進める。

## 再開場所

- Windows の既存 worktree はリポジトリ直下の `target/selfhost-58`。親ディレクトリのリポジトリは別ブランチ。親での編集や `cargo clean` を避ける。
- 起点は `origin/refactor/79-tauri-adapter`。履歴に #78 の 36b3f5f、調査 690de2e、#79 の 42e794b がある。未マージ。作業場所と差分を確認してから #82 用ブランチを切る。再開済みならその作業を継続する。
- [#28](https://github.com/mowthow-works/ai-on-stage/issues/28) → [#62](https://github.com/mowthow-works/ai-on-stage/issues/62) が親。Issue ごとにテスト、コミット、Push。対象ファイルだけを明示し、`.agents/`、個人設定、トークン、録画は含めない。main へのマージは両版検証後にユーザーと判断する。
- `feat/selfhost-prototype` は参照専用。マージしない。[初期の設計資料](https://github.com/mowthow-works/ai-on-stage/blob/97faad4083ff787e6304b8d8f9d3c038d01b696a/docs/selfhost-implementation.md) と現在の実装が違う場合は、後続の Issue と実装を確認する。

## #79 で確かめた範囲

[調査メモ](selfhost-ui-sharing.md) の検証後、`ui/src/platform/desktop.ts` に invoke と listen を再エクスポートし、main.ts と stageRecorder.ts の参照を変更した。72種類のコマンドと24種類のイベントの契約は維持。Web 用の IPC 互換実装はない。

変更前後のローカル dist 全22ファイルが一致。型チェック、単体42件、Web ビルドが成功。隔離した LOCALAPPDATA と WebView2 プロファイルで Tauri の人間参加、スレッド作成、投稿反映を確認した。実音声、録画、リプレイ、Web でのローカル UI 起動はこの試験の対象外。

## #82 で最初に読む場所

| 対象 | 読む場所と注意点 |
| --- | --- |
| ローカル舞台 | `ui/src/main.ts` の renderSpeechDisplay、setLiveSpeechDisplay、stage:post_added、stage:speech_dispatch、stage:speech_status、stage:speech_result。投稿到着と発話指示の扱いが違う。dispatch と実際の発声開始も区別する。 |
| 見た目と録画 | `ui/src/scene/speechDisplay.ts`、`ui/index.html`、`ui/src/stage/stageRecorder.ts`。自動字幕切替と録画が参照する .char-bubble 等の DOM を保つ。ライブとリプレイの両方で確認する。 |
| Web 舞台 | `ui/web/main.ts` の say、stopEffects、media.sync と `ui/web/media.ts` の WAV 予約再生、chibi-tts、キャンセル。現行の say は受信時に表示し、8.5秒で消す。 |
| 接続と権限 | ローカルの get_initial_state、get_ui_bridge_info、`ui/src/client/stageClient.ts` は端末専用。Web は `ui/web/transport.ts` の Cookie、世代、snapshot、SSE を維持。ローカルの資格情報や任意の IPC を Web に出さない。 |
| 配布 | `vite.web.config.ts` と `crates/stage-selfhost/Dockerfile.dockerignore`。共通モジュールがコンテナにも入り、Web バンドルに Tauri が入らないことを検証する。 |

ラッキー（Muse）の読解レビューでは、表示と発話の状態を小さく切り出し、Web で先に試す案を推奨。登場演出、既定アバター、口パク計算はすでに共有している。まずローカルの吹き出し・字幕・話者表示を共通部品にし、両版の入口から状態を渡す。通信・保存・端末機能は入口側に残す。ローカルの起動、Rust IPC、保存形式を維持する。Web 専用分岐がローカル側に広がる場合や回帰が出た場合は適用を止め、共有範囲を見直す。

会場ロビーは登場演出の場。舞台はスレッド単位で、登壇者を表示する。見学者や別タブの登壇状態を変えない。#82 の最後にロビー、背景、配置、演出の共有済み・未対応・端末専用の差を記録する。

## β録画を使った判定順

1. #82 で8.5秒を超える発話中に次の投稿を到着させ、感情タグ付きの発話も続ける。β録画では 03:25 ごろに前の声のまま次の吹き出しが出て、03:29 ごろに「シリアス」と読まれ、03:33 ごろには声の途中で表示が消えた。共通化後に解消していれば結果だけを記録し、個別修正を省く。
2. [#80](https://github.com/mowthow-works/ai-on-stage/issues/80) が残れば、履歴は即時更新し、発話表示は実再生に合わせる。終了・撤回・停止・古い通知・無音時を試す。先読みは維持する。
3. [#81](https://github.com/mowthow-works/ai-on-stage/issues/81) が残れば、`crates/stage-core/src/emotion.rs` の strip_emotion_tags_for_speech を確認。原文・表情・本人 WAV を保ち、chibi のみと代替再生の両方で確認する。
4. [#83](https://github.com/mowthow-works/ai-on-stage/issues/83) でローカルの司会進行、録画、リプレイ、没入表示、シーン編集と、Web の2タブ、再接続、撤回、停止、PC・Android の長い発話と話者交代を比較する。iOS は未検証。PiP は別件 #67。

## 検証コマンド

作業用 worktree のルートで実行する。依存関係が未導入なら npm ci を先に実行する。

```powershell
git status -sb
git log -3 --oneline
npm.cmd run build:ui
npm.cmd run test:unit -- --maxWorkers=3
npm.cmd run build:web
cargo build --locked -p stage-selfhost
npm.cmd run test:web
```

test:web は一時データとループバックの実サーバー、Edge の別プロファイルを使う。TTS を含める場合は [リリース検証手順](../crates/stage-selfhost/ops/release.md) を参照。初回モデル取得には外部通信が必要。実際に聞こえる音と字幕の一致は別途確認する。ローカル版は `npm.cmd run tauri:dev`。自動操作時には普段の会場・プロファイルを分離する。通常の検証に Cloudflare Tunnel は不要。
