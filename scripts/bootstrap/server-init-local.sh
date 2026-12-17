#!/usr/bin/env bash
set +x
set -euo pipefail

CONFIG_DIR="${TOKENSWITCH_CLIENT_CONFIG_DIR:-${HOME}/.tokenswitch-client}"
OWNER_EMAIL="${TOKENSWITCH_OWNER_EMAIL:?TOKENSWITCH_OWNER_EMAIL is required}"
if [[ -v TOKENSWITCH_ADMIN_PASSWORD ]]; then
  echo "Remove TOKENSWITCH_ADMIN_PASSWORD. Passwords can only be set after email verification." >&2
  exit 1
fi
ROUTER_URL="${TOKENSWITCH_ROUTER_URL:?TOKENSWITCH_ROUTER_URL is required}"
CLIENT_SUBDOMAIN="${TOKENSWITCH_CLIENT_SUBDOMAIN:-}"
BIN="${TOKENSWITCH_CLIENT_BIN:-tokenswitch-client}"

INIT_ARGS=(
  --config-dir "${CONFIG_DIR}"
  init
  --owner-email "${OWNER_EMAIL}"
  --router-url "${ROUTER_URL}"
)

if [[ -n "${CLIENT_SUBDOMAIN}" ]]; then
  INIT_ARGS+=(--client-subdomain "${CLIENT_SUBDOMAIN}")
fi

echo "== cli init =="
"$BIN" "${INIT_ARGS[@]}" --no-password </dev/null

echo "== config validate =="
"${BIN}" --config-dir "${CONFIG_DIR}" config validate

echo "setup written to ${CONFIG_DIR}. Open the Client URL to verify ownership."
