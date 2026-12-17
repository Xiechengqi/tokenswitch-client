#!/usr/bin/env bash

#
# 2026/07/13
# install tokenswitch-client
#

# Explicit local Alpine installation. This branch also works under BusyBox ash.
if [ "${1:-}" = --alpine ] || [ "${1:-}" = --alpine-128 ]; then
    shift
    exec /bin/sh "$(dirname "$0")/deploy/alpine/install.sh" "$@"
fi

# This entry point installs the latest GitHub release without a service
# manager. The Router-hosted installer also supports pinned releases.
set +x
set -euo pipefail
umask 077
fail() { echo "$*" >&2; exit 1; }

[[ $# == 2 ]] || fail "Usage: bash install.sh ROUTER_URL OWNER_EMAIL (verify email after startup)"
router=${1%/}
owner=$2
[[ $router =~ ^https?://[^[:space:]]+$ && $owner =~ ^[^@[:space:]]+@[^@[:space:]]+$ ]] || fail "Invalid Router URL or owner email"
set --
config=${TOKENSWITCH_CLIENT_CONFIG_DIR:-$HOME/.tokenswitch-client}/server.json
[[ ! -e $config && ! -L $config ]] || fail "A configuration exists. Start or upgrade the existing Client."
if command -v pidof >/dev/null && pidof tokenswitch-client >/dev/null; then
  fail "A Client is already running."
fi
case "$(uname -m)" in
  x86_64|amd64) arch=amd64 ;;
  aarch64|arm64) arch=arm64 ;;
  *) fail "Unsupported architecture" ;;
esac
bin=/usr/local/bin/tokenswitch-client
mkdir -p /usr/local/bin
stage=$(mktemp /usr/local/bin/.tokenswitch-client.XXXXXX)
trap 'rm -f "$stage"' EXIT
url="https://github.com/Xiechengqi/tokenswitch-client/releases/download/latest/tokenswitch-client-linux-$arch"
download() { curl --proto '=https' --proto-redir '=https' -fsSL "$@"; }
download "$url" -o "$stage"
digest=$(download "$url.sha256" | awk 'NF {print tolower($1)}')
[[ $digest =~ ^[a-f0-9]{64}$ ]] || fail "Invalid SHA-256"
printf '%s  %s\n' "$digest" "$stage" | sha256sum -c -
chmod 0755 "$stage"
help=$("$stage" init --help)
args=(init --router-url "$router" --owner-email "$owner")
[[ $help == *--no-password* ]] || fail "Upgrade Client to a release supporting --no-password"
args+=(--no-password)
printf 'Verify the Client owner %s on %s. Installation starts in 3 seconds.\n' "$owner" "$router"
sleep 3
mv -f "$stage" "$bin"
trap - EXIT
"$bin" "${args[@]}" </dev/null
nohup "$bin" </dev/null >/dev/null 2>&1 &
echo "Open the Client URL and verify the owner email on Router. You can then set a password or skip."
