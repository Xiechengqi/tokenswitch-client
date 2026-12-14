#!/usr/bin/env bash
set +x
set -euo pipefail

CONFIG_DIR="${TOKENSWITCH_CLIENT_CONFIG_DIR:-${HOME}/.tokenswitch-client}"
OWNER_EMAIL="${TOKENSWITCH_OWNER_EMAIL:?TOKENSWITCH_OWNER_EMAIL is required}"
unset ADMIN_PASSWORD
if [[ -v TOKENSWITCH_ADMIN_PASSWORD ]]; then
  ADMIN_PASSWORD=$TOKENSWITCH_ADMIN_PASSWORD
  unset TOKENSWITCH_ADMIN_PASSWORD
  [[ -n "$ADMIN_PASSWORD" && "$ADMIN_PASSWORD" != *$'\n'* && "$ADMIN_PASSWORD" != *$'\r'* ]] || {
    echo "Use a nonempty, single-line password or omit TOKENSWITCH_ADMIN_PASSWORD" >&2
    exit 1
  }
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
if [[ -v ADMIN_PASSWORD ]]; then
  printf '%s\n' "$ADMIN_PASSWORD" | "$BIN" "${INIT_ARGS[@]}" --password-stdin
  unset ADMIN_PASSWORD
else
  "$BIN" "${INIT_ARGS[@]}" --no-password
fi

echo "== config validate =="
"${BIN}" --config-dir "${CONFIG_DIR}" config validate

echo "setup written to ${CONFIG_DIR}"
