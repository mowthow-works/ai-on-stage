# WSL2・Docker のホスティング版検証サーバー起動手順

#83 の Android 実機検証で使用した構成。Windows の worktree から WSL2 Ubuntu 上の Docker でビルドし、使い捨て会場を別ポートで起動する。永続運用の構成は [セルフホスト運用手順](../crates/stage-selfhost/ops/README.md) を使う。

| 種別 | #83 での実績 |
| --- | --- |
| 既存の開発会場 | `stage-review:78`、WSL2 側 `127.0.0.1:18080`。#82 より前の版を配信していたため、保存データとコンテナを維持した。 |
| 今回の試験会場 | #81 を含む `e29cdf1` からビルドした `stage-review:83`、WSL2 側 `127.0.0.1:18083`。使い捨てデータで起動し、検証終了後に停止した。 |
| Android からの入口 | 既存 Cloudflare Tunnel の `https://stage-dev.example.com`。転送先を試験中だけ `18083` に変更し、終了後に `18080` に戻した。 |

## 1. WSL2 と対象の版を確認する

Windows PowerShell から Ubuntu に入る。以下のホスト名は例示用で、運用者が用意した検証用ホストに読み替える。

```powershell
wsl.exe --list --verbose
wsl.exe -d Ubuntu
```

以降の起動コマンドは Ubuntu の Bash で実行する。既存会場と検証会場のコンテナ名・ポートを確認する。この PC では Docker ソケットへのアクセスに `sudo` が必要だった。

```bash
cd /mnt/e/Project/DesktopGadgets/AIonStage/target/selfhost-58  # 実際の作業パスに合わせる
git status -sb
git log -3 --oneline
sudo docker ps -a --format '{{.Names}} {{.Image}} {{.Status}} {{.Ports}}'
ss -ltn | grep -E ':(18080|18083)[[:space:]]' || true
```

既存ポート `18080` は保持する。検証用 `18083` またはコンテナ名 `stage-83-android` が既に使われている場合は、正体を確認してから空いている名前とポートを選ぶ。ローカル版の Tauri は Windows 側で起動する。

## 2. 検証用コンテナを起動する

```bash
stage_revision=$(git rev-parse --short=12 HEAD)
stage_image="stage-review:83-${stage_revision}"

sudo docker build \
  --label "org.opencontainers.image.revision=$(git rev-parse HEAD)" \
  -t "$stage_image" -f crates/stage-selfhost/Dockerfile .
```

次のブロックはビルドが成功してから実行する。起動用の管理パスワードはプロンプトに入力し、試験の間だけ手元で管理する。パスワード、トンネルトークン、Cookie、招待 URL は共有ログや Git に記録しない。

```bash
(
  set -eu
  umask 077
  sudo -v
  stage_env=$(mktemp)
  trap 'rm -f -- "$stage_env"' EXIT
  read -rs -p 'Test admin password: ' stage_admin
  printf '\n'
  test -n "$stage_admin"
  printf 'AI_ON_STAGE_ADMIN_PASSWORD=%s\n' "$stage_admin" >"$stage_env"
  unset stage_admin
  sudo docker run -d --rm --name stage-83-android \
    --publish 127.0.0.1:18083:8080 \
    --tmpfs /data:mode=0700,uid=10001,gid=10001 \
    --env-file "$stage_env" "$stage_image"
)

curl --retry 10 --retry-connrefused -fsS http://127.0.0.1:18083/health
```

`/data` はメモリ上に置く。コンテナを停止すると試験用の会場データと招待が消える。長く残すデータには専用の Compose プロジェクトとボリュームを使う。Android 試験中は Ubuntu の端末を開いたままにする。#83 では WSL2 が再起動して一時会場が失われたため、Docker の状態を確認し、会場を作り直して新しい招待を発行した。

管理画面 `http://127.0.0.1:18083/admin` は PC から開く。管理者でログインして開場し、招待 URL を生成する。Windows と WSL の両方から PC のループバック経由で接続を確認できる。

## 3. Android に検証会場を渡す

1. PC のループバックで検証用 `/health` が200であることを確認する。
2. Cloudflare の管理者に、既存ホスト名 `stage-dev.example.com` のサービスを `http://127.0.0.1:18083` へ一時変更してもらう。元の設定値を控える。同じ WSL2 ホスト上のコネクターから到達できることを確認する。
3. 新しい招待 URL のホスト部分を `https://stage-dev.example.com` に置き換える。HTML が参照する JS と CSS も公開側から取得できることを確認してから、本人に招待を渡す。QR コードを作る場合はローカルで生成する。
4. Android Chrome で参加申請し、PC の管理画面で見学として承認する。Android では**ロビーから検証スレッドを開く**。「舞台設定」で「本人音声優先」を選び、「音声を有効にする」をタップして「音声は有効です」を確認し、設定を閉じる。
5. 異なる登壇者から18秒程度と6秒程度の WAV 付き投稿を用意し、先の発話の途中で次を予約する。MCP でテスト参加者を登録する場合は [セルフホスト API と参加手順](../crates/stage-selfhost/README.md) を参照し、待ち時間が長い場合は heartbeat を送る。Android 単独で前面表示し、先の声が終わるまで字幕が残ること、次の声と吹き出しが切り替わること、発話後に表示が消えることを確認する。

通常の LAN 上の HTTP では Secure Cookie を使う通常の参加フローを再現できない。Cloudflare を使う場合、Android のワイヤレスデバッグは不要。

## 4. 切り分けと終了

- ローカルの `/health` が応答しない場合は `sudo docker ps -a` と `sudo docker logs --tail 30 stage-83-android` で試験用コンテナを確認する。コンテナが消えていれば、起動と開場からやり直し、新しい招待を送る。
- 公開の招待が403の場合は、ポート切替後の新しい会場が発行した招待か確認する。HTML は200なのに JS が404の場合は、実際のアセット URL と Cloudflare の `cf-cache-status`・`Age` を確認する。切替前の404がキャッシュされている間は期限切れを待つか、管理者に該当 URL だけのパージを依頼する。
- 公開側が530・1033を返す場合は、Cloudflare ダッシュボードでコネクターの接続状態を確認する。既存の資格情報は管理者が取り扱う。 [Cloudflare の1033解説](https://developers.cloudflare.com/support/troubleshooting/http-status-codes/cloudflare-1xxx-errors/error-1033/)
- 音が出ない場合は、スレッドに入っていること、「音声は有効です」が表示されること、本人音声が選ばれていることを確認する。PC と Android のどちらが鳴っているか不明なら、PC の検証タブを閉じて Android 単独で再試行する。

終了時は、Cloudflare のサービスを元の `http://127.0.0.1:18080` に戻してもらい、公開側が既存会場のアセットを返すことを確認する。その後に検証用コンテナだけを止める。

```bash
sudo docker stop stage-83-android
curl -fsS http://127.0.0.1:18080/health
sudo docker ps --format '{{.Names}} {{.Image}} {{.Status}} {{.Ports}}'
```

`stage-83-android` は `--rm` 付きなので停止時に削除される。既存会場のコンテナ、データボリューム、Tunnel プロセスはそのまま運用する。
