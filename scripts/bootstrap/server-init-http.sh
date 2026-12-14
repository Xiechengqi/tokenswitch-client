#!/usr/bin/env bash
set +x
set -euo pipefail

SERVER_URL="${TOKENSWITCH_CLIENT_URL:-http://127.0.0.1:15721}"
OWNER_EMAIL="${TOKENSWITCH_OWNER_EMAIL:?TOKENSWITCH_OWNER_EMAIL is required}"
unset ADMIN_PASSWORD
ADMIN_PASSWORD="${TOKENSWITCH_ADMIN_PASSWORD:?TOKENSWITCH_ADMIN_PASSWORD is required}"
unset TOKENSWITCH_ADMIN_PASSWORD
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
# Send both the password and the bootstrap response through pipes. Neither
# belongs in process arguments, a trace, or the terminal output.
printf '%s' "$ADMIN_PASSWORD" | node -e '
const payload = {
  password: require("node:fs").readFileSync(0, "utf8"),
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
    if (!r.sessionToken && !r.alreadyComplete) {
      console.error("bootstrap did not issue a session");
      process.exit(1);
    }
    console.log("server setup complete");
  '
unset ADMIN_PASSWORD
