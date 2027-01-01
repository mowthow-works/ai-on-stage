# 舞台 UI の共通化調査（#28）

対象は 36b3f5f。ローカル版の舞台を母体にできる。最初に Tauri 呼び出しを薄いラッパーに集約し、通信と独立した舞台表示を両版から利用する。既存の Rust コマンド、保存形式、ローカルの起動手順は維持する。

## 検証結果

作業ツリーを変更せず、ui、tests、package.json、tsconfig.json と Vite・Vitest 設定を一時ディレクトリにコピーして比較した。

1. vite build で基準を作成。TypeScript AST で ui/src/main.ts と ui/src/stage/stageRecorder.ts の直接呼び出しを集計。invoke は86箇所で72種類、listen は24箇所で24種類。
2. ui/src/bridge.ts から @tauri-apps/api/core の invoke と @tauri-apps/api/event の listen を再エクスポート。上記2ファイルの import だけを差し替え、呼び出し側は維持した。
3. 再ビルド後、dist の相対パス順に各パスと内容を連結した SHA-256 は両方とも 23277e999f8f6e61f9dbcb7166abbd7e7799f5bcb78bff0a2d46a1ce399f2f22。tsc --noEmit と vitest run --maxWorkers=2（40件）も成功。
4. 別試験でラッパーを常に例外を投げるスタブに交換。Vite の generateBundle で getModuleIds() に @tauri-apps を含む場合は失敗させ、ビルド成功。依存を外せることだけを確認した。スタブでの起動、Web API 接続、実機操作は未検証。

## ラッパーの範囲

- main.ts の初期化は get_initial_state に加えて get_ui_bridge_info から client/stageClient.ts のローカル HTTP 接続を作る。マスコット探索、端末設定、録画も含む。このため invoke と listen の交換だけではブラウザで起動できない。
- ローカルは既存の初期化を保持。Web は ui/web/transport.ts の認証済みセッション、許可された操作、snapshot と SSE を維持する。欠番時に再同期し、画面破棄時に購読を解除する。ローカルの認証情報や任意の IPC コマンドを Web に公開しない。
- 舞台には表示に必要な参加者、発話、再生状態を渡す。端末固有機能の有無は起動側で決定する。既に共有している登場演出、既定アバター、口パク計算と同様に段階的に移す。Dockerfile.dockerignore の対象と Web イメージのビルドも確認する。

## 最初の実装候補

ラッキーの読解レビューとも一致した優先課題は発話表示の同期。β録画の 03:25 付近で前の話者の音声中に次の吹き出しへ切り替わる。ui/web/main.ts の say は投稿到着で表示し8.5秒で消す。ui/web/media.ts の音声待ち行列とは独立している。ローカルの main.ts は stage:post_added と stage:speech_dispatch を分けているが、dispatch だけでも実再生時刻は保証できない。

1. Web で先に、投稿履歴更新と発話表示を分離する。Web Audio の予約再生時刻または読み上げ開始で吹き出しを出し、最終区間終了、撤回、停止で消す。会場・スレッド・投稿・再生世代を照合し、遅れた通知が次の表示を消さないようにする。無音時は文字表示に切り替える。
2. chibi-tts へ本文を直接渡す経路には stage-core の strip_emotion_tags_for_speech を利用した読み上げ用テキストを検討する。原文、表情、持ち込み音声は保持する。
3. 長い音声と連投、途中撤回、再接続、複数タブ、スマホ音声有効化を確認してから共通の発話表示をローカルにも適用する。録画が参照する .char-bubble などの DOM、リプレイ、没入表示、シーン編集に回帰があれば適用を止める。ローカル側に Web 固有の分岐が広がる場合も共有範囲を表示部品に絞る。
