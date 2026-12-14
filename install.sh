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

[[ $# == 2 || $# == 3 ]] || fail "Usage: bash install.sh ROUTER_URL OWNER_EMAIL [--password-stdin]"
router=${1%/}
owner=$2
[[ $router =~ ^https?://[^[:space:]]+$ && $owner =~ ^[^@[:space:]]+@[^@[:space:]]+$ ]] || fail "Invalid Router URL or owner email"
unset install_password
if [[ $# == 3 ]]; then
  case "$3" in
    --password-stdin)
      [[ -n ${BASH_SOURCE[0]:-} ]] || fail "Download the script before using --password-stdin"
      IFS= read -rs install_password || [[ -n $install_password ]] || fail "Unable to read password"
      ;;
    -*) fail "Unknown install option" ;;
    *)
      echo "Legacy password argument detected. Use --password-stdin to avoid shell history and process arguments." >&2
      install_password=$3
      ;;
  esac
  trimmed="${install_password#"${install_password%%[![:space:]]*}"}"
  trimmed="${trimmed%"${trimmed##*[![:space:]]}"}"
  case "$trimmed" in
    web登录密码|web-login-password|'[Web_Login_Password]') fail "Omit the password or use a private password" ;;
  esac
  [[ ${#trimmed} -ge 8 && $install_password != *$'\n'* && $install_password != *$'\r'* ]] || fail "Use at least eight characters on a single line"
  unset trimmed
fi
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
if [[ ! -v install_password && $help == *--no-password* ]]; then
  args+=(--no-password)
else
  [[ $help == *--password-stdin* ]] || fail "This release does not support secure password input"
  if [[ ! -v install_password ]]; then
    install_password=$(od -An -N32 -tx1 /dev/urandom | tr -d '[:space:]')
    [[ $install_password =~ ^[a-f0-9]{64}$ ]] || fail "Cannot generate a random legacy credential"
    echo "This old release requires a password. A random one will be discarded."
  fi
  args+=(--password-stdin)
fi
printf 'Verify the Client owner %s on %s. Installation starts in 3 seconds.\n' "$owner" "$router"
sleep 3
mv -f "$stage" "$bin"
trap - EXIT
if [[ -v install_password ]]; then
  printf '%s\n' "$install_password" | "$bin" "${args[@]}"
  unset install_password
else
  "$bin" "${args[@]}" </dev/null
fi
nohup "$bin" </dev/null >/dev/null 2>&1 &
echo "Open the Client console in Router. You can set a separate password in Settings."
