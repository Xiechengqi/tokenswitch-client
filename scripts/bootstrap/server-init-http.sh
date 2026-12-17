#!/usr/bin/env bash
set +x
set -euo pipefail

SERVER_URL="${TOKENSWITCH_CLIENT_URL:-http://127.0.0.1:15721}"
OWNER_EMAIL="${TOKENSWITCH_OWNER_EMAIL:?TOKENSWITCH_OWNER_EMAIL is required}"
if [[ -v TOKENSWITCH_ADMIN_PASSWORD ]]; then
  echo "Remove TOKENSWITCH_ADMIN_PASSWORD. Passwords can only be set after email verification." >&2
  exit 1
fi
ROUTER_URL="${TOKENSWITCH_ROUTER_URL:?TOKENSWITCH_ROUTER_URL is required}"
CLIENT_SUBDOMAIN="${TOKENSWITCH_CLIENT_SUBDOMAIN:-}"

echo "== wait for health =="
for _ in $(seq 1 40); do
  if curl -fsS "${SERVER_URL}/health" >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
curl -fsS "${SERVER_URL}/health" >/dev/null

echo "== setup status =="
needs_setup=$(curl -fsS "$SERVER_URL/api/setup/status" | node -e '
  const status = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
  if (typeof status.needsSetup !== "boolean") process.exit(1);
  process.stdout.write(String(status.needsSetup));
')
if [[ "$needs_setup" == false ]]; then
  echo "server setup already complete"
  exit 0
fi

echo "== bootstrap setup =="
node -e '
const payload = {
  password: "",
  ownerEmail: process.argv[1],
  routerUrl: process.argv[2],
  clientTunnelSubdomain: process.argv[3] || "",
};
process.stdout.write(JSON.stringify(payload));
' -- "$OWNER_EMAIL" "$ROUTER_URL" "$CLIENT_SUBDOMAIN" |
  curl -fsS -X POST "$SERVER_URL/api/setup/bootstrap" \
    -H 'content-type: application/json' --data-binary @- |
  node -e '
    const r = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
    if (!r.ok || r.sessionToken || r.apiToken) {
      console.error("failed or incompatible bootstrap response");
      process.exit(1);
    }
    console.log("server setup complete. Open the Client URL to verify ownership.");
  '
