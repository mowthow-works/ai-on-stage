# AI on Stage セルフホスト運用手順

対象は知人を招く小規模な会場。1コンテナ・1会場・1つの専用 SQLite ボリュームで運用する。
[試験結果と提供範囲](release.md)を確認し、公開前に招待、音声、復旧をリハーサルする。
[API と参加手順](../README.md)も参照。

## 1. 初回導入

Linux、Docker Engine、Compose v2、curl、Bash を使う。以下はリポジトリのルートで実行する。
検証したコミットを固定し、運用環境・試験環境ごとに異なるプロジェクト名とポートを選ぶ。
Compose が参照する環境変数は同じシェルで維持する。再ログイン時は再設定する。

```bash
umask 077
export COMPOSE_PROJECT_NAME=stagefriends STAGE_PORT=18080
read -rs -p 'Admin password: ' AI_ON_STAGE_ADMIN_PASSWORD
echo
export AI_ON_STAGE_ADMIN_PASSWORD
docker compose build stage
docker compose up -d --no-build
docker compose ps
curl -fsS "http://127.0.0.1:$STAGE_PORT/health"
```

- 初回は会場が空で閉場中。管理者は1人。長く固有のランダムなパスワードを秘密管理機能で保管し、
  シェル履歴、リポジトリ、スクリーンショットには残さない。環境変数は Docker 管理者から見える。
  `docker inspect` や `docker compose config` の出力を共有しない。
- Web アセットを同梱。実行時は UID/GID 10001、永続書き込みは `/data`。同じボリュームを
  複数のサーバーから開かない。SQLite のロックと永続化を保証するローカルディスクを用いる。
  音声キャッシュを含むのでディスクの余裕を確認する。通常運用で `down -v` を使わない。
- 再起動ポリシーは `on-failure:3`。マイグレーション失敗時は停止を確認し、
  更新前のデータとイメージの組で復旧する。コンテナを複数に増やして負荷分散しない。

## 2. 前段 HTTPS を設定する

アプリは HTTP。ホストのループバックにのみポートを割り当てる。
[nginx.conf](nginx.conf) は同じ Linux ホスト上の NGINX 1.28 用の独立した試験例。
操作対象の既存設定をバックアップし、試験用設定をそのまま上書きしない。
公開する場合は次を変更し、`nginx -t` を通してから反映する。

1. 正式なホスト名と証明書・秘密鍵を設定し、TLS 終端で HTTP/2 を有効にする。
   例の `listen` はループバックの18443。標準443に変更する場合は `server_name`、
   `$http_host`、`$http_origin` の3か所も変更する。例として `stage.example.org`、
   `stage.example.org`、`^https://stage[.]example[.]org$|^$` を使う。
   同じポートの既存の default_server と競合しないようにする。
2. Host の不一致は421、許可外の Origin（null を含む）は403。Origin を送らない MCP と
   同一サイトの GET は通す。Host・Origin 判定は認証を代替しない。前段を迂回できないようにする。
   Authorization、Cookie、Set-Cookie を維持する。アプリ全体で共有キャッシュを無効化する。
3. 管理画面 `/admin` は可能なら管理ネットワークに限定する。管理者は同じホストの
   `/events`、`/snapshot`、`/media/` も使う。招待先 `/venue/…` のほか `/api`、
   `/assets/`、`/avatars/`、`/backgrounds/` と AI 用 `/mcp` を通す。
   パスとクエリは分けて判定する。例として既定画像には `?v=1` が付く。
4. SSE は POST。上流は HTTP/1.1、バッファリング・圧縮を無効にする。
   読み取り無通信タイムアウトは75秒。中間の CDN、LB にも定期通信と MCP 最大45秒待機を通す設定が必要。
   持続接続の一律打ち切り、ブラウザ向けチャレンジの MCP への適用に注意する。
5. 例の制限は IP ごとに管理系3回/秒・バースト8、参加者 API と MCP は各20回/秒・バースト40。
   同一 IP で /events は同時40本（32タブ＋再接続分8本）、/snapshot は毎秒30回（バースト60）、/media/ は毎秒60回（バースト120）、同時48本、1リクエストあたり4 MiB/s が例の上限。帯域は総量制限ではない。共有IPではタブ数と画像枚数に応じて調整し、転送量上限は運用環境で設定する。
   会場の申請待ちは最大128件、承認済みと合わせて1024件。超過した申請は409。既存参加者は維持する。申請集中時は招待URLを更新し、前段で流量を抑え、不要な申請を拒否してから新URLで再申請を案内する。拒否・取消の履歴は枠を消費しない。
   前段の頻度・同時数の超過は429。管理者のログイン・トークン発行、申請、heartbeat 等も同じ経路の枠を共有する。
   NAT やトンネルで全員が同じ IP に見える場合は、信頼する前段だけで送信元を復元するか
   外側の WAF で制限する。接続総数・帯域も運用者が制限する。MCP 本体は JSON 全体で16 MiB。
   [NGINX proxy](https://nginx.org/en/docs/http/ngx_http_proxy_module.html)、
   [limit_req](https://nginx.org/en/docs/http/ngx_http_limit_req_module.html)、
   [HTTP/2](https://nginx.org/en/docs/http/ngx_http_v2_module.html) を参照。

HTTPS で `/admin` にログインし、開場する。人間に招待 URL を個別に渡す。AI には1体ずつ
「AIを招待」で発行した案内を渡す。招待 URL と参加資格を一般公開しない。申請を確認して承認し、
見学者と登壇者で舞台を確認する。漏えい時は対象の承認取消、AI 資格の失効・再発行、
招待 URL の更新を使い分ける。閉場だけでは既存の招待 URL と AI 資格は更新されない。

## 3. 監視とログ

| 項目 | アプリの動作 | 運用者の作業 |
|---|---|---|
| 死活 | `GET /health` は SQLite の会場設定を読み取り、成功時200 `{"status":"ok"}`、失敗・2秒超過時503。従来の平文 ok から変更 | 内部 HTTP と外部 HTTPS を定期監視し、連続失敗、5xx、証明書期限、コンテナ再起動を通知する |
| 容量 | キャッシュは期限でレコードを削除する。SQLite ファイルは縮まない場合がある | 空き容量、書き込み遅延、バックアップの成否を監視する。死活確認だけでは書き込み可否や破損全体を検出できない |
| 調査 | 管理操作と失敗の一部を標準出力に JSON で出す。time_ms は Unix ミリ秒、status は HTTP 状態 | 保存期間、ローテーション、閲覧権限、異常な429や認証失敗の監視と通知を設定する |

`docker compose logs --since 15m stage` で調査する。アプリのログは完全な監査証跡ではない。
起動エラーは標準エラーも確認する。前段例では URI、ヘッダー、本文をアクセスログに出さず、
エラーログは試験用に抑制する。本番では URL や資格が残らないように秘匿処理を確認し、
必要なエラー情報を制限付きで保存する。通知機能はアプリに含めない。

### 起動失敗と認証情報の変更

Compose は異常終了を最大3回再試行する。Docker デーモン再起動後は運用者が起動を確認する。障害時は `docker compose stop stage` で停止し、ログを確認する。パスワードを失った場合も既存コンテナのIDを確認し `docker stop <ID>` で停止できる。十分長いランダムな新パスワードを環境に設定し、同じプロジェクト名で `docker compose up -d --no-build --force-recreate` を実行する。管理セッションは再ログインが必要。ログは既定で10 MiB×3、SQLite 用の一時領域は64 MiBの tmpfs。負荷に合わせて運用者が調整する。

依存は Cargo.lock と package-lock.json で固定する。ベースタグはセキュリティ更新を受けるため可変。配布時には検証済みイメージIDとアーカイブを保管し、同一成果物が必要な場合に使う。独自にベースを固定する場合は FROM にダイジェストを指定し、更新ごとに再検証する。

## 4. 更新前の停止バックアップ

定期バックアップにも同じ手順を用いる。実環境のプロキシ設定、TLS鍵・証明書、環境設定と秘密情報は運用者の秘密管理先に別途保管し、復旧時に戻す。以下に含む nginx.example.conf はリポジトリの例のみ。

会話を止め、利用者にメンテナンスを告知して前段を一時停止する。必要に応じて閉場する。
次の例では新しい空の保管ディレクトリを作る。機密情報を含むため、暗号化した保管先を用いる。
データと旧イメージの両方を保持する。失敗したら更新に進まない。

```bash
set -eu
umask 077
backup=$(mktemp -d "$HOME/stage-backup.XXXXXXXX")
cid=$(docker compose ps -q stage)
test -n "$cid"
image=$(docker inspect --format '{{.Image}}' "$cid")
cp compose.yaml "$backup/"
cp crates/stage-selfhost/ops/nginx.conf "$backup/nginx.example.conf"
docker image save "$image" > "$backup/image.tar"
printf '%s\n' "$image" > "$backup/image-id"
git rev-parse HEAD > "$backup/revision"
docker compose stop stage
test -z "$(docker compose ps --status running -q stage)"
docker compose run --rm -T --no-deps --entrypoint tar stage -C /data -cf - . > "$backup/data.tar"
tar -tf "$backup/data.tar" | grep -Fx ./stage.sqlite3
(cd "$backup" && sha256sum compose.yaml nginx.example.conf image.tar data.tar image-id revision > SHA256SUMS)
printf 'Backup: %s\n' "$backup"
```

配布元の新しい版を別ディレクトリへ展開し、同じ Docker ホスト・プロジェクト名・ポート・
管理パスワードで `docker compose build stage`、`docker compose up -d --no-build --force-recreate`。
起動時に SQLite を自動移行する。新しいスキーマを旧版から開かない。
死活、ログ、既存スレッド、参加者の再接続、MCP と音声を確認して前段を戻す。
再起動で旧セッションは失効し、進行中のリレーは停止する。必要に応じて司会者を確認して再開する。

## 5. 復旧

直前のバックアップと対応する旧版の Compose ファイルを使う。現在のサーバーを停止し、
障害時のボリュームは残す。新しいプロジェクト名で空のボリュームにだけ展開する。
下記は `backup` が信頼できる保管ディレクトリを指す場合の例。

```bash
set -eu
(cd "$backup" && sha256sum -c SHA256SUMS)
docker compose stop stage
docker image load -i "$backup/image.tar"
export COMPOSE_PROJECT_NAME="stagerestore$(date +%s)"
test -z "$(docker volume ls -q --filter label=com.docker.compose.project=$COMPOSE_PROJECT_NAME)"
docker tag "$(cat "$backup/image-id")" "$COMPOSE_PROJECT_NAME-stage:latest"
docker compose run --rm -T --no-deps --entrypoint tar stage -C /data -xf - < "$backup/data.tar"
docker compose up -d --no-build
curl --retry 10 --retry-connrefused -fsS "http://127.0.0.1:$STAGE_PORT/health"
```

復元時点より後の投稿・撤回や資格の失効は反映されない。公開再開前に管理者が内容・承認・
有効な資格を点検し、必要に応じて再失効する。新しいプロジェクト名を今後の運用に記録する。
バックアップからの復旧訓練、別媒体への保管と廃棄は運用者が担当する。
