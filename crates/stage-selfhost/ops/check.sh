#!/usr/bin/env bash
# Linux only. Local ephemeral TLS, one image, two disposable Compose volumes.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../../.."
: "${STAGE_TEST_IMAGE:?Set STAGE_TEST_IMAGE to a locally built image}"
docker image inspect "$STAGE_TEST_IMAGE" >/dev/null
python3 -c 'import httpx,h2; import sys; sys.exit(0 if __debug__ else "Enable Python assertions")'
RUN_DIR=$(mktemp -d)
COMPOSE_PROJECT_NAME="stage65$(openssl rand -hex 6)"
AI_ON_STAGE_ADMIN_PASSWORD=$(openssl rand -hex 32)
export RUN_DIR COMPOSE_PROJECT_NAME AI_ON_STAGE_ADMIN_PASSWORD
export PROXY="$COMPOSE_PROJECT_NAME-proxy"
export STAGE_PORT=18080
export COMPOSE_FILE="$PWD/compose.yaml:$RUN_DIR/image.yaml"
cat >"$RUN_DIR/image.yaml" <<'EOF'
services:
  stage:
    image: ${STAGE_TEST_IMAGE}
EOF
cleanup(){
  docker rm -f "$PROXY" >/dev/null 2>&1 || true
  for project in "$COMPOSE_PROJECT_NAME" "${COMPOSE_PROJECT_NAME}restore"; do
    docker compose -p "$project" down -v || true
  done
  docker image rm "${COMPOSE_PROJECT_NAME}restore-stage:latest" >/dev/null 2>&1 || true
  rm -f "$RUN_DIR"/{image.yaml,restore.yaml,cert.pem,key.pem}
  rmdir "$RUN_DIR"
}
trap cleanup EXIT
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=stage.test \
  -addext 'subjectAltName=DNS:stage.test,IP:127.0.0.1' \
  -keyout "$RUN_DIR/key.pem" -out "$RUN_DIR/cert.pem" 2>/dev/null
docker compose up -d --no-build
docker run --name "$PROXY" --network host -d \
  -v "$PWD/crates/stage-selfhost/ops/nginx.conf:/etc/nginx/nginx.conf:ro" \
  -v "$RUN_DIR:/etc/nginx/tls:ro" nginx:1.28-alpine >/dev/null
python3 -Bu crates/stage-selfhost/ops/check.py
