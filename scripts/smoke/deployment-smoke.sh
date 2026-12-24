#!/usr/bin/env bash
set -euo pipefail
umask 077

MODE="${MODE:-binary}"
HOST="${HOST:-127.0.0.1}"
PORT="${PORT:-18083}"
SERVER_URL="http://${HOST}:${PORT}"
if [[ "$MODE" == "binary" ]]; then
  # The offline Client no longer issues password sessions during setup.
  # Use the same disposable, loopback-only fixture as the local Share tests.
  export PORT HOST
  exec scripts/smoke/smoke-local.sh --backup-restart
fi
CONFIG_DIR="${CONFIG_DIR:-$(mktemp -d /tmp/tokenswitch-client-deploy.XXXXXX)}"
KEEP_CONFIG_DIR="${KEEP_CONFIG_DIR:-0}"
LOG_DIR="${CONFIG_DIR}/log"

cleanup() {
  case "${MODE}" in
    docker)
      docker rm -f tokenswitch-client-smoke >/dev/null 2>&1 || true
      ;;
  esac
  if [[ "$KEEP_CONFIG_DIR" != "1" ]]; then
    rm -rf "$CONFIG_DIR"
  else
    echo "kept config dir: $CONFIG_DIR"
  fi
}
trap cleanup EXIT

wait_health() {
  for _ in $(seq 1 40); do
    if curl -fsS "$SERVER_URL/health" >/dev/null 2>&1; then
      return 0
    fi
    sleep 1
  done
  echo "server did not become healthy: $SERVER_URL" >&2
  return 1
}

setup_and_login() {
  echo "== setup =="
  curl -fsS -X POST \
    -H "Content-Type: application/json" \
    -d '{"password":"password123","ownerEmail":"owner@example.com","routerUrl":"http://127.0.0.1:9","clientTunnelSubdomain":"deploytest","options":{"allowOffline":true}}' \
    "$SERVER_URL/api/setup" >/dev/null

  echo "== login =="
  TOKEN="$(curl -fsS -X POST \
    -H "Content-Type: application/json" \
    -d '{"method":"password","password":"password123"}' \
    "$SERVER_URL/api/auth/login" | node -e 'let s="";process.stdin.on("data",d=>s+=d);process.stdin.on("end",()=>process.stdout.write(JSON.parse(s).token))')"
  export TOKENSWITCH_CLIENT_TOKEN="$TOKEN"
  echo "token length: ${#TOKEN}"
}

backup_restore_smoke() {
  echo "== backup restore smoke =="
  RESTORE=1 SERVER_URL="$SERVER_URL" TOKENSWITCH_CLIENT_TOKEN="$TOKENSWITCH_CLIENT_TOKEN" \
    scripts/smoke/backup-restore-smoke.sh
}

case "$MODE" in
  docker)
    if ! command -v docker >/dev/null 2>&1; then
      echo "docker is not installed" >&2
      exit 2
    fi
    docker build -t tokenswitch-client:smoke .
    docker run -d --name tokenswitch-client-smoke \
      -p "${PORT}:15721" \
      -v "${CONFIG_DIR}:/data/tokenswitch-client" \
      tokenswitch-client:smoke >/dev/null
    wait_health
    curl -fsS "$SERVER_URL/version"
    echo
    setup_and_login
    backup_restore_smoke
    docker restart tokenswitch-client-smoke >/dev/null
    wait_health
    echo "docker restart preserved config"
    ;;
  systemd)
    cat <<'EOF'
systemd smoke requires a privileged target host.
Manual checklist:
1. cargo build --release
2. install target/release/tokenswitch-client to /usr/local/bin/tokenswitch-client
3. install deploy/tokenswitch-client.service
4. systemctl daemon-reload && systemctl restart tokenswitch-client
5. curl /health and /version
6. complete setup/login
7. run scripts/smoke/backup-restore-smoke.sh with SERVER_URL and TOKENSWITCH_CLIENT_TOKEN
8. systemctl restart tokenswitch-client
9. confirm config, diagnostics and tunnel stopped/autoStart behavior
EOF
    ;;
  *)
    echo "unsupported MODE: $MODE (binary|docker|systemd)" >&2
    exit 2
    ;;
esac
