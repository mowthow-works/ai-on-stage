# AI on Stage 場面の中段 設計書 v0.1（Issue #6）

本設計書は、Issue #4「場面の軽い縦切り」を土台に、住人の自由配置・ログ移動/ドッキング/リサイズ・背景動画・編集モード拡充および 3 点の磨き込みを実装するための仕様を定義する。

## 1. スコープと境界

- **実装範囲**:
  1. ログのドラッグ移動・ドッキング（右／左／下／フローティング）・リサイズ・場面ごとの位置/サイズ保存とリセット
  2. 住人の自由配置（ドラッグ移動・拡大縮小・重なり順）・自動配置プリセット（等分／スポットライト）復帰
  3. 背景動画（MP4 / WebM、無音ループ再生、暗転・ぼかし制御連動、初回フレーム輝度サンプリング）
  4. 編集モード拡充（通常時は配置固定＋ドッキングリサイズのみ許可、編集モード時のみ自由移動・拡大縮小・重なり順・グリッド／スナップ／整列・フロート移動を有効化、編集中もリレー・口パク・字幕を止めない）
  5. 磨き込み（キャラ基準サイズを一回り拡大 `112px → 140px`、暗転のみ自動既定＋ぼかし手動、EXIF Orientation=6 実 JPEG の向き検証）
- **厳守境界**:
  - 既存の安全条件（停止・復帰・下書き保護・UI/MCP トークン分離・マスコット秘密境界）を一切壊さない。
  - 住人は常にちょうど 1 回だけ表示し、配置や `z_index` に関わらず発話中強調（リング発光・オーラ・最前面吹き出し）が分かること。
  - 画面外へ消えない最小寸法・座標クランプを強制し、参加者が増えても誰も消えない。
  - ユーザー背景画像・背景動画は静的 HTML 書き出しへ自動混入しない。
  - ユーザー素材の権利確認は利用者の責任とし、UI に明示する。

## 2. 配置データ形式（`scene_changed` 後方互換拡張・`schema_version: 2`）

既存の v1 `scene_changed`（`background_kind`, `background_id`, `dim_override`, `speech_display_mode`）をそのまま読み戻せるよう、追加項目はすべて既定値補完とする。

```json
{
  "schema_version": 2,
  "background_kind": "preset | user | user_video",
  "background_id": "preset_stage_dark | usr_<24hex> | vid_<24hex>",
  "dim_override": "auto | light | strong | off",
  "blur_override": "off | light | strong",
  "speech_display_mode": "bubble | subtitle",
  "layout_preset": "auto_even | auto_spotlight | custom",
  "cast_placements": [
    {
      "participant_id": "p_mio",
      "display_name_hint": "ミオ",
      "x_pct": 0.35,
      "y_pct": 0.90,
      "scale": 1.0,
      "z_index": 2
    }
  ],
  "log_layout": {
    "mode": "dock_right | dock_left | dock_bottom | floating",
    "open": true,
    "dock_size": 390,
    "float_x_pct": 0.62,
    "float_y_pct": 0.08,
    "float_w_pct": 0.34,
    "float_h_pct": 0.72
  }
}
```

### 2.1 配置アンカーとクランプ規則
- **住人配置アンカー**: `x_pct` / `y_pct` はステージ領域（`#stage-arena`）に対する **キャラクター足元中央アンカー** とし、CSS は `left: calc(x_pct * 100%); top: calc(y_pct * 100%); transform: translate(-50%, -100%) scale(scale); transform-origin: center bottom;` で統一する。拡大縮小や窓リサイズ・振り返り再生でも床面・スポットライト円からズレない。
- **クランプ範囲**: `x_pct ∈ [0.08, 0.92]`, `y_pct ∈ [0.24, 0.96]`, `scale ∈ [0.65, 1.80]`, `z_index ∈ [1, 20]`。
- **ID 安定性**: 配置解決は `participant_id` 完全一致を優先し、一致しない場合は `display_name_hint` によるフォールバック照合を行う。未登録の新規参加者が増えた場合は空きスロットへ自動補完配置する。
- **ログパネルクランプ**: ドッキング幅は `260..=640px`、下ドッキング高は `170..=480px`。フローティング時は最小 `260×180px` かつ `workspace` 内に収まるようクランプする。狭幅（`width <= 960 || height > width`）で左右ドッキング設定のときは表示上のみ下ドッキングへフォールバックする（保存値は破壊しない）。

## 3. 正本（`scene_changed`）と場面別既定値（`scene_layouts.json`）の関係

- **スレッド JSONL 正本（`scene_changed`）が上演記録の正本**。スレッド選択時および振り返り再生時は常に `scene_changed` を優先し、`scene_layouts.json` で上書きしない。
- **`%LOCALAPPDATA%\AIonStage\scene_layouts.json`** は、背景ごとの識別キー `scene_key = "<background_kind>:<background_id>"`（例: `preset:preset_stage_dark`, `user:usr_...`, `user_video:vid_...`）に対する「次にその場面を開いた時の初期配置（既定値）」を原子保存する。
- 背景を切り替えたタイミングで対応する `scene_key` の保存済み配置を適用し、スレッドへ新しい `scene_changed` を追記する。再起動後も場面ごとの配置が復元される。

## 4. ログ操作・編集モードのポリシー

- **通常モード**: 住人の配置およびログのフローティング移動は固定（誤操作防止）。**ドッキング中のログ幅／高さリサイズのみ通常時でも可能**とする。
- **編集モード（`✏️ 場面編集` ON）**:
  - 住人のドラッグ移動・右下リサイズハンドル／ボタンによる拡大縮小・重なり順（前へ／奥へ）・グリッド表示・5% スナップ・整列（水平揃え／均等配置／サイズ統一）・自動配置復帰（等分／スポットライト）を有効化。
  - ログのヘッダドラッグによるフローティング移動、左右下端 64px でのスナップドッキング、フローティング右下リサイズ、およびワンクリック切替（右／左／下／フロート／リセット）を有効化。
  - すべての編集操作はリレー・デモ・口パク・字幕・読み上げを一切止めない。

## 5. 背景動画と暗転／ぼかし制御

- **暗転とぼかしの分離**:
  - `dim_override="auto"` の既定ぼかし量は **`0px`（暗転のみ）**。
  - `blur_override`（`off=0px`, `light=2.5px`, `strong=6px`）を独立した手動操作として提供する。
- **背景動画の検証と上限（fail-closed）**:
  - 形式: **MP4（ISO BMFF `ftyp`） / WebM（EBML `1A 45 DF A3`）** のみ（バックエンドでマジックバイト検証）。
  - 上限: **25 MB** / **解像度 1920×1080（Full HD）以下** / **長さ 60 秒以下**。
  - アップロード前に一時 `<video>` 要素で WebView2 実再生可否（HEVC 等非対応コーデック除外）・解像度・長さを事前検査し、不可時は理由を表示して拒否する。
  - 送信は raw binary `POST /api/v1/backgrounds/video`（UI 専用 Bearer トークン、26MB ボディ上限）、取得は Bearer fetch → Blob URL（動画 LRU 最大 3 件・切替／終了時に `pause()`・`src=""`・`revokeObjectURL` で確実解放、URL クエリへトークンを出さない）。
  - `<video autoplay muted loop playsinline>` で無音ループ再生し、`loadeddata` 時に初回フレームを 1 回だけオフスクリーン Canvas で輝度サンプリング（毎フレーム解析は行わない）＋動画向け暗転下駄（`+0.08`）を適用する。

## 6. ローカル UI HTTP API 拡張（UI 専用トークン分離維持）

| エンドポイント | 用途 |
|---|---|
| `GET /api/v1/capabilities` | 動画上限・`supports_video_backgrounds`・`supports_scene_layouts` を返却 |
| `POST /api/v1/backgrounds/video` | MP4 / WebM raw binary アップロード（25MB 上限・SHA-256 重複排除） |
| `GET /api/v1/backgrounds/{bg_id}` | 画像 (`usr_*`) および動画 (`vid_*`) の配信（`Accept-Ranges: bytes` / `206` 対応） |
| `GET /api/v1/scene-layouts` | 保存済み場面別レイアウト一覧取得 |
| `PUT /api/v1/scene-layouts/{scene_key}` | 場面別レイアウトの保存・更新 |
| `DELETE /api/v1/scene-layouts/{scene_key}` | 場面別レイアウトのリセット（削除） |
| `POST /api/v1/threads/{thread_id}/scene` | v2 `SceneState` を JSONL `scene_changed` へ記録 |

※ 上記すべて MCP トークン（`/mcp`）では **HTTP 401 Unauthorized** で拒否される。
