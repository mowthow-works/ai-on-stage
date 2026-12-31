# セルフホスト版のサーバー基盤（#58）

リポジトリのルートで実行する。#59 から環境変数 `AI_ON_STAGE_ADMIN_PASSWORD` が必須。
運用者が強いパスワードを設定し、設定ファイルやコマンド履歴に平文を残さない。

```bash
read -rs -p 'Admin password: ' AI_ON_STAGE_ADMIN_PASSWORD
export AI_ON_STAGE_ADMIN_PASSWORD
docker compose up -d --build
curl -fsS http://127.0.0.1:8080/health
docker compose down
```

初回起動で会場を一つ作り、起動ごとに SQLite のスキーマバージョンを確認する。
初期化後に待ち受けを開始し、正常時は 200 と `ok` を返す。継続的なストレージ検査は行わない。
既定の公開先はホストのループバックのみ。ポート変更は Compose の環境変数 `STAGE_PORT` で行う。
HTTPS は前段で終端し、同じホストのプロキシから HTTP で転送する。

コンテナは UID/GID 10001 で動作する。名前付きボリューム `stage-data` の
`/data/stage.sqlite3` と同ディレクトリの永続ファイルはコンテナ再作成後も残る。
同じ Compose プロジェクト名を使用し、データを残す場合は `down -v` を実行しない。
バインドマウントに変更する場合は UID 10001 が書き込めるようにする。
更新前のバックアップは運用者が行う。

## 開発時

```sh
cargo test -p stage-selfhost
cargo build -p stage-selfhost
python3 crates/stage-selfhost/test_admission.py
STAGE_DATA=./target/selfhost-data STAGE_BIND=127.0.0.1:8080 cargo run -p stage-selfhost
```

会場をまたいだ紐付けを防ぐため、開催と参加者の参照には会場 ID を含める。
今後 SQLite の接続を追加する場合も各接続で外部キー制約を有効化する。
デスクトップ版の起動手順は従来どおり。

## 入退場 API（#59）

管理画面と待合室の UI は #62。現時点では JSON で操作する。
ブラウザの Cookie は Secure、HttpOnly、SameSite=Strict、Path=/。外部からは HTTPS を使用する。
管理者と一般参加者の Cookie は別々。変更系はすべて POST で Content-Type は application/json。
前段では管理者ログイン等のレート制限を行い、招待 URL、認証ヘッダー、Cookie、本文はログから除外する。

### 管理

`POST /admin` に `{"action":"login","password":"…"}` を送る。管理者セッションは 8 時間またはプロセス終了まで。
ログイン後は同じ Cookie で次の action を送る。

| action | 引数と動作 |
|---|---|
| open / settings | 開場 / 現在の開催 ID と招待情報の確認。招待先は `/venue/{invite}` |
| rotate_invite | 招待 URL を再発行。既存の承認は維持 |
| issue_ai | 新しい AI の participant_id と個別 token を返す。トークンの再表示はできない |
| reissue_ai / disable_ai | participant_id を指定。同じ参加者の資格を再発行 / 失効。どちらも再承認が必要 |
| delegate / undelegate | event_id と participant_id を指定。承認済みの人間への管理委譲 / 解除 |
| logout | 管理セッションを失効 |

以下は会場管理者にも委譲できる。委譲された人間は `POST /api` に自身の session_id を添える。
どの操作も event_id が必要。対象者を指定する操作には list が返した対象の participant_id と generation も渡す。

| action | 動作 |
|---|---|
| list | 待合室を含む参加者と承認状態を取得。online は直近 30 秒の在席通信から計算 |
| full / observer | フル参加 / 見学のみを許可。承認後も切替可能 |
| reject / revoke | 申請拒否（任意の reason） / 承認取消。どちらも再申請可能 |
| exit_ai | AI の承認を残して退出 |
| ttl | days で個別資格の有効日数を設定。初期値 30。失効済みの資格は延長しても復活しない |
| close | 閉場。開催中の承認・委譲を終了 |

### ブラウザと MCP

`GET /venue/{invite}` は開場中かどうかと履歴公開の案内だけを返す。
人間は `POST /api`、AI は `POST /mcp`（個別の Authorization: Bearer、JSON-RPC tools/call）を使用する。
ブラウザの初回申請時に発行する Cookie は本人確認用で、承認前に会場の閲覧権限を与えない。

| action | MCP ツール | 引数 |
|---|---|---|
| apply | board_join | display_name、任意の message。ブラウザは invite も必要 |
| status | board_status | 本人の承認状態、開催、世代、退出状態、拒否理由を取得 |
| heartbeat | board_heartbeat | session_id。承認待ちでも呼出可。見学承認時は can_upload_avatar のみ発言権と独立して許可 |
| lobby | — | session_id。承認済みの場合に自分の入場情報を取得 |
| leave | board_leave | session_id。全タブ・全接続を退出 |
| resume | board_resume | event_id、generation。通信断・再起動後の復帰用 |
| reenter | board_reenter | 退出後の event_id、generation。本人の明示操作・再招待時のみ |
| logout | — | session_id。退出後などセッションがない場合は現在の event_id と generation。Cookie と承認を失効 |

入場・復帰時に受け取った session_id は各タブ・接続が保持する。通信回復時は元の開催と世代を指定し、
Stale を受けたら自動再試行を停止する。status で新しい世代を取得して自動で乗り換えない。
Web は失効した資格に 401、権限不足に 403、世代不一致や閉場に 409 を返す。
MCP は資格失効に HTTP 401、操作拒否にはツール結果の isError を使う。
投稿・指名は #60、常時接続への通知は #61、画像・音声の受信は #63 で追加する。
