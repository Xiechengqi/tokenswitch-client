#!/usr/bin/env bash
# The second profile has a fixed HTTPS origin. Test it on loopback, with
# process-local trust and no possible route to a real supplier.
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
exec unshare --net --mount --propagation private bash -se -- "$here" "$@" <<'ISOLATED'
set -euo pipefail
here=$1; shift
ip link set lo up
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
printf '127.0.0.1 localhost openrouter.ai integrate.api.nvidia.com\n::1 localhost\n' > "$tmp/hosts"
mount --bind "$tmp/hosts" /etc/hosts
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=LoopbackTestCA \
  -addext basicConstraints=critical,CA:TRUE -keyout "$tmp/ca.key" -out "$tmp/ca.crt" 2>/dev/null
openssl req -new -newkey rsa:2048 -nodes -subj /CN=openrouter.ai \
  -keyout "$tmp/server.key" -out "$tmp/server.csr" 2>/dev/null
openssl x509 -req -days 1 -in "$tmp/server.csr" -CA "$tmp/ca.crt" -CAkey "$tmp/ca.key" \
  -extfile <(printf 'subjectAltName=DNS:openrouter.ai,DNS:integrate.api.nvidia.com\nextendedKeyUsage=serverAuth\n') \
  -out "$tmp/server.crt"
export SSL_CERT_FILE="$tmp/ca.crt" TOKENSWITCH_TEST_LOOPBACK_TLS="$tmp"
python3 -B "$here/share-market-golden-path.py" --token-market "$@"
ISOLATED
