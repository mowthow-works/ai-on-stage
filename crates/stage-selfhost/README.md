# セルフホスト版のサーバー基盤（#58）

現段階の公開 API は HTTP の `GET /health` のみ。リポジトリのルートで実行する。

```sh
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
STAGE_DATA=./target/selfhost-data STAGE_BIND=127.0.0.1:8080 cargo run -p stage-selfhost
```

会場をまたいだ紐付けを防ぐため、開催と参加者の参照には会場 ID を含める。
今後 SQLite の接続を追加する場合も各接続で外部キー制約を有効化する。
デスクトップ版の起動手順は従来どおり。
