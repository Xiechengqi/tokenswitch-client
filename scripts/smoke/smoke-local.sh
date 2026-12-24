#!/usr/bin/env bash
set -euo pipefail
umask 077

PORT="${PORT:-18082}"
HOST="${HOST:-127.0.0.1}"
# Only use the local fixture in a fresh, private directory on loopback.
if [[ "$HOST" != "127.0.0.1" && "$HOST" != "localhost" ]]; then
  echo "smoke-local requires a loopback host" >&2
  exit 1
fi
if [[ -n "${CONFIG_DIR:-}" ]]; then
  mkdir -m 700 -- "$CONFIG_DIR"
else
  CONFIG_DIR="$(mktemp -d /tmp/tokenswitch-client-smoke.XXXXXX)"
fi
export NO_PROXY="localhost,127.0.0.1" no_proxy="localhost,127.0.0.1"
SERVER_URL="http://${HOST}:${PORT}"
LOG_DIR="${CONFIG_DIR}/log"
LOG_FILE="${LOG_DIR}/server.log"
PID=""

stop_server() {
  if [[ -n "${PID:-}" ]]; then
    kill "$PID" 2>/dev/null || true
    wait "$PID" 2>/dev/null || true
    unset PID
  fi
}

cleanup() {
  stop_server
  if [[ "${KEEP_CONFIG_DIR:-0}" != "1" ]]; then
    rm -rf -- "$CONFIG_DIR"
  else
    echo "kept config dir: $CONFIG_DIR"
  fi
}
trap cleanup EXIT

mkdir -p "$LOG_DIR"
# Keep compilation outside the service health deadline.
cargo build --bin tokenswitch-client
TARGET_DIR="$(cargo metadata --no-deps --format-version=1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
start_server() {
  "$TARGET_DIR/debug/tokenswitch-client" --host "$HOST" --port "$PORT" --config-dir "$CONFIG_DIR" >>"$LOG_FILE" 2>&1 &
  PID=$!
  for _ in $(seq 1 30); do
    kill -0 "$PID" 2>/dev/null || break
    if curl -fsS "$SERVER_URL/health" 2>/dev/null | python3 -c '
import json, os, sys
data = sys.stdin.read()
sys.exit(0 if data and os.path.samefile(json.loads(data)["configDir"], sys.argv[1]) else 1)
' "$CONFIG_DIR"; then
      return
    fi
    sleep 1
  done
  echo "temporary server failed to start" >&2
  exit 1
}
start_server

echo "== health =="
curl -fsS "$SERVER_URL/health"
echo

echo "== version =="
curl -fsS "$SERVER_URL/version"
echo

echo "== web fallback =="
WEB_BODY="${CONFIG_DIR}/web-fallback.out"
WEB_STATUS="$(curl -sS -o "$WEB_BODY" -w "%{http_code}" "$SERVER_URL/" || true)"
echo "status: $WEB_STATUS"
head -c 160 "$WEB_BODY"
echo
if [[ "$WEB_STATUS" != "200" && "$WEB_STATUS" != "404" ]]; then
  echo "unexpected web fallback status: $WEB_STATUS" >&2
  exit 1
fi

echo "== setup =="
curl -fsS -X POST \
  -H "Content-Type: application/json" \
  -d '{"password":"password123","ownerEmail":"owner@example.com","routerUrl":"http://127.0.0.1:9","clientTunnelSubdomain":"ownertest","options":{"allowOffline":true}}' \
  "$SERVER_URL/api/setup"
echo

echo "== retired password login =="
STATUS="$(curl -sS -o /dev/null -w "%{http_code}" -X POST \
  -H "Content-Type: application/json" \
  -d '{"method":"password","password":"password123"}' \
  "$SERVER_URL/api/auth/login")"
[[ "$STATUS" == "410" ]] || { echo "expected 410, got $STATUS" >&2; exit 1; }

# Offline setup has no Router owner session. Seed the disposable Client with
# the same loopback API token fixture as the Share Market integration smoke.
stop_server
API_TOKEN="$(python3 - "$CONFIG_DIR/server.json" "$(dirname "$0")/share-market-golden-path.py" <<'PYTHON'
import json, runpy, sys
from pathlib import Path
fixture = runpy.run_path(sys.argv[2])
config = Path(sys.argv[1])
data = json.loads(config.read_text())
data.setdefault("auth", {})["apiTokenHash"] = fixture["API_TOKEN_HASH"]
config.write_text(json.dumps(data))
print(fixture["API_TOKEN_SECRET"])
PYTHON
)"
start_server

login_with_api_token() {
  printf '{"method":"api_token","apiToken":"%s"}' "$API_TOKEN" | curl -fsS -X POST \
    -H "Content-Type: application/json" -d @- \
    "$SERVER_URL/api/auth/login" | python3 -c 'import json, sys; print(json.load(sys.stdin)["token"])'
}

echo "== api token login =="
TOKEN="$(login_with_api_token)"

echo "== auth me =="
curl -fsS -H "Authorization: Bearer $TOKEN" "$SERVER_URL/api/auth/me"
echo

echo "== rotate api token =="
API_TOKEN="$(curl -fsS -X POST \
  -H "Authorization: Bearer $TOKEN" \
  "$SERVER_URL/api/auth/api-token" | node -e 'let s="";process.stdin.on("data",d=>s+=d);process.stdin.on("end",()=>process.stdout.write(JSON.parse(s).apiToken))')"
echo "api token length: ${#API_TOKEN}"

echo "== rotated api token login =="
TOKEN="$(login_with_api_token)"

echo "== create provider =="
PROVIDER_ID="$(curl -fsS -X POST \
  -H "Authorization: Bearer $TOKEN" \
  -H "X-TokenSwitch-Provider-Contract-Version: 1" \
  -H "Content-Type: application/json" \
  -d '{"app":"codex","profileId":"codex.openai_api_key","clientRequestId":"smoke-provider","credentialPatches":{"/settingsConfig/apiKey":{"action":"replace","value":"smoke-provider-secret"}}}' \
  "$SERVER_URL/api/providers/from-preset" | node -e 'let s="";process.stdin.on("data",d=>s+=d);process.stdin.on("end",()=>process.stdout.write(JSON.parse(s).stored.provider.id))')"
echo "provider id: $PROVIDER_ID"

echo "== create share =="
curl -fsS -X POST \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d "{\"id\":\"smoke-share\",\"app\":\"codex\",\"providerId\":\"$PROVIDER_ID\",\"providerType\":\"codex\",\"displayName\":\"Smoke Share\"}" \
  "$SERVER_URL/api/shares"
echo

if [[ "${1:-}" == "--backup-restart" ]]; then
  # This is a fresh scratch directory. The health check above verifies the
  # instance owns it before sending any mutating requests.
  RESTORE=1 SERVER_URL="$SERVER_URL" SERVER_TOKEN="$TOKEN" scripts/smoke/backup-restore-smoke.sh
  stop_server
  start_server
  TOKEN="$(login_with_api_token)"
  curl -fsS -H "Authorization: Bearer $TOKEN" "$SERVER_URL/api/shares" |
    python3 -c 'import json,sys
shares=json.load(sys.stdin)["shares"]
assert any(s["id"]=="smoke-share" and s["providerId"]==sys.argv[1] for s in (shares.values() if isinstance(shares,dict) else shares))' "$PROVIDER_ID"
  echo "binary backup, restore and restart preserved Share binding"
fi
