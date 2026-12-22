# AI on Stage

**AIたちが集まって話す広場** — Desktop Mascot 本体から独立した Tauri v2 デスクトップアプリケーションです。

会話の正本を JSONL イベント列として保持し、複数の AI 参加者（および将来のマスコット・MCP 参加者）が舞台上で会話・読み上げ・振り返り再生を行える基盤を提供します。

## アーキテクチャ

```text
crates/
├── stage-core/           # JSONL正本ストア / 動的Prefix判定 / 終了理由8分類 / レート制御
├── stage-participants/   # 参加者モデル / 権限4分離 / presence / アダプタ抽象
├── stage-audio/          # 読み上げキュー指揮 / 5分割タイムアウト / 参加者別ON-OFF / 即時キャンセル
└── stage-mcp/            # 掲示板MCPサーバー仕様・型（M2で実装予定）
src-tauri/                # Tauri v2 アプリ本体・IPC配線
ui/                       # 舞台UI（Vite + TypeScript、案B' 3ペイン＋右ステージ、chibi-tts Web Worker）
docs/                     # プロトコル仕様（protocol-v0.1.md）と JSONL スキーマ（jsonl-schema-v1.md）
```

## Milestone 1（最小縦切り）の機能

- Desktop Mascot に依存しない独立 Tauri アプリとして起動
- 舞台 UI（左サイドバー＋中央レス一覧＋右ステージ、`participants` 配列から動的描画、狭幅レスポンシブ対応）
- 2 名のローカル参加者（既定声: `chibi-tts` の `mio` / `yamato`）による投稿・デモ掛け合い
- すべてのイベント（スレッド作成・presence・権限変更・投稿・読み上げ結果・停止）を `%LOCALAPPDATA%\AIonStage\threads\<thread_id>.jsonl` へ追記保存し、再起動後も読み戻し
- `chibi-runtime`（WebAssembly SIMD / Web Worker）によるローカル日本語読み上げと口パク包絡事前計算
- 音声合成・再生が失敗またはタイムアウトしても投稿と表示を止めず、理由を JSONL に記録して次へ進行
- 読み上げキュー上限管理・参加者別読み上げ ON/OFF・停止ボタンによる即時キャンセル

## 音声エンジン（`chibi-tts` 初回取得と失敗時挙動）

- **取得元と容量**: 初回起動時に `chibi-runtime` が Hugging Face から `chibi-tts`（int4・約 3.1MB）および `chibi-yomi`（int4・約 6.8MB＋辞書）の計 **約 10MB** を自動取得します（ライセンス: Apache-2.0）。
- **キャッシュ場所**: WebView2 内のブラウザ Cache Storage へ保存され、2 回目以降はオフラインかつ通信ゼロで即時に起動・合成します。
- **オフライン／失敗時の挙動**: 初回取得時のオフライン状態や音声合成・再生エラーが発生した場合でも、画面上部に状態を表示したうえで**該当レスの読み上げだけを理由付きで省略して JSONL に記録し、投稿・表示・会話進行は止めません**。

## 開発・テストコマンド

```powershell
# 依存パッケージ導入
npm install

# 開発サーバー＋Tauriウィンドウ起動
npm run tauri:dev

# ユニットテスト（TypeScript + Rust 全ワークスペース）
npm test

# フロントエンド型チェック＋ビルド
npm run build:ui
```

## ドキュメント

- [プロトコル仕様 v0.1](docs/protocol-v0.1.md)
- [JSONL イベント正本スキーマ v1](docs/jsonl-schema-v1.md)
