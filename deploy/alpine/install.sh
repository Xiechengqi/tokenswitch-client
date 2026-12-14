#!/bin/sh
# Owner-operated, offline asset installation. No package or service downloads.
set -eu
umask 077
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
fail() { echo "$*" >&2; exit 1; }
[ "$(id -u)" = 0 ] && [ -f /etc/alpine-release ] || fail "Use root on Alpine with OpenRC."
[ "$#" -ge 3 ] || fail "Use install.sh install FILE SHA256 ROUTER OWNER [--no-password|--offline] or install.sh upgrade FILE SHA256"
action=$1
asset=$2
expected=$3
case "$action:$#" in install:5|install:6|upgrade:3) ;; *) fail "Invalid arguments." ;; esac
case "$expected" in *[!a-f0-9]*) fail "Invalid SHA-256." ;; esac
[ "${#expected}" = 64 ] || fail "Invalid SHA-256."
[ -f "$asset" ] && [ -s "$asset" ] || fail "Missing local binary."
for tool in rc-service rc-update supervise-daemon su flock sha256sum install wget stat df; do
    command -v "$tool" >/dev/null || fail "Missing $tool."
done
[ -s /etc/ssl/certs/ca-certificates.crt ] && [ "$(date +%s)" -ge 1735689600 ] || fail "Check CA certificates and system time."
base=$(CDPATH='' cd "$(dirname "$0")" && pwd)
service=tokenswitch-client
init=/etc/init.d/$service
dir=/var/lib/$service
bin=/usr/local/bin/$service
exec 9>/run/tokenswitch-client-install.lock
flock -n 9 || fail "Another install is in progress."
for path in "$dir" "$bin" "$init"; do
    [ ! -L "$path" ] || fail "Refusing symbolic link $path."
done
[ ! -e "$dir/shutdown-latch.json" ] && [ ! -L "$dir/shutdown-latch.json" ] || fail "Router shutdown is latched. Use resume."
# Only migrate exact known init scripts, leaving local edits untouched.
legacy_init=60976d916aaa33075d3d850d0ea062116c04103ed2be7f1f86de4291d53a6ea0
adaptive_init=1da9aed24b73ed881aa22a7f87d62e79c5470ef22bfb5806380c5b1d9e39be85
replace_init=0
if [ -e "$init" ] && ! cmp -s "$init" "$base/$service"; then
    [ "$action" = upgrade ] && [ -f "$init" ] || fail "Review the existing OpenRC service before replacement."
    case "$(sha256sum <"$init" | cut -d' ' -f1)" in
        "$legacy_init"|"$adaptive_init") replace_init=1 ;;
        *) fail "Review the existing OpenRC service before replacement." ;;
    esac
fi
[ "$(sha256sum <"$asset" | cut -d' ' -f1)" = "$expected" ] || fail "Binary checksum mismatch."
if [ "$action" = upgrade ]; then
    [ "$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo)" -ge 32768 ] || fail "Upgrade deferred due to memory pressure."
    if rc-service "$service" status >/dev/null 2>&1; then
        fail "Drain new orders and stop the OpenRC service before offline upgrade."
    fi
fi
# Size this window before init creates a new database. On slow storage
# recovery and creation of derived indexes may take several minutes.
ready_seconds=60
if [ -s "$dir/server-store.sqlite3" ]; then
    ready_seconds=360
fi
mkdir -p /usr/local/bin
# The old executable stays linked. Reserve space for the complete staged
# executable before copying, plus filesystem metadata and a small margin.
asset_bytes=$(stat -L -c %s -- "$asset")
available_kib=$(df -Pk /usr/local/bin | awk 'END {print $4}')
[ "$available_kib" -ge "$(( (asset_bytes + 1023) / 1024 + 4096 ))" ] || fail "Insufficient disk for staging."
if [ "$action" = install ]; then
    case "${6:-}" in
        ''|--no-password) case "$4" in https://*) ;; *) fail "Use an HTTPS Router." ;; esac
            host=${4#https://}
            host=${host%%/*}
            host=${host%%:*}
            [ -n "$host" ] && timeout 10 nslookup "$host" >/dev/null || fail "Router DNS check failed." ;;
        --offline) [ "$4" = http://127.0.0.1:9 ] || fail "Offline mode is for the loopback fixture only." ;;
        *) fail "Unknown install option." ;;
    esac
    if [ -e "$bin" ]; then
        [ -f "$init" ] && [ "$(sha256sum "$bin" | cut -d' ' -f1)" = "$expected" ] || fail "Existing installation differs. Use upgrade."
    fi
    if ! id tokenswitch >/dev/null 2>&1; then
        addgroup -S tokenswitch
        adduser -D -H -S -G tokenswitch -h "$dir" -s /sbin/nologin tokenswitch
    fi
    if [ ! -d "$dir" ]; then
        mkdir "$dir"
        chown tokenswitch:tokenswitch "$dir"
    fi
else
    [ -x "$bin" ] && [ -x "$init" ] && [ -s "$dir/server.json" ] || fail "No managed installation."
fi
[ "$(id -u tokenswitch)" != 0 ] && [ "$(stat -c %u "$dir")" = "$(id -u tokenswitch)" ] && [ "$(stat -c %a "$dir")" = 700 ] || fail "Check service user and private data directory."
case "$(stat -f -c %T "$dir")" in tmpfs|ramfs) fail "Use a persistent data volume." ;; esac
stage=$(mktemp /usr/local/bin/.ts-install.XXXXXX)
trap 'rm -f "$stage"' EXIT
cat <"$asset" >"$stage"
[ "$(sha256sum "$stage" | cut -d' ' -f1)" = "$expected" ] || fail "Binary checksum mismatch."
chmod 755 "$stage"
export TOKENSWITCH_CLIENT_CONFIG_DIR=$dir
as_owner() {
    su -s /bin/sh -c 'exec "$@"' -- tokenswitch sh "$@" 9>&-
}
if [ "$action" = upgrade ]; then
    # The old executable stays available by hard link. Startup on incompatible
    # data needs operator review, never automatic downgrade after migration.
    as_owner "$stage" doctor --startup-contracts-only
    old=$(sha256sum "$bin" | cut -d' ' -f1)
    previous="$bin.rollback.$old"
    [ ! -L "$previous" ] || fail "Invalid rollback asset."
    if [ -e "$previous" ]; then
        [ "$(sha256sum "$previous" | cut -d' ' -f1)" = "$old" ] || fail "Invalid rollback asset."
    else
        ln "$bin" "$previous"
    fi
else
    as_owner "$stage" version --json >/dev/null
    if [ ! -s "$dir/server.json" ]; then
        # Preserve stdin for existing automation and disconnected fixtures.
        mode=${6:-}
        set -- init --router-url "$4" --owner-email "$5"
        case "$mode" in
            --no-password) as_owner "$stage" "$@" --no-password </dev/null ;;
            --offline) as_owner "$stage" "$@" --password-stdin --allow-offline --skip-router-claim --client-subdomain edgefixture ;;
            '') as_owner "$stage" "$@" --password-stdin ;;
            *) fail "Unknown install option." ;;
        esac
    fi
fi
if [ ! -e "$init" ] || [ "$replace_init" = 1 ]; then
    service_stage=$(mktemp /etc/init.d/.ts-install.XXXXXX)
    install -m 755 "$base/$service" "$service_stage"
    mv -f "$service_stage" "$init"
fi
if [ ! -f "$bin" ] || [ "$(sha256sum "$bin" | cut -d' ' -f1)" != "$expected" ]; then
    mv -f "$stage" "$bin"
    sync
fi
# Use elapsed boot time. Slow probes must count against the same deadline.
wait_for_client() {
    read -r up rest </proc/uptime || return 1
    deadline=$((${up%%.*} + ready_seconds))
    while [ "${up%%.*}" -lt "$deadline" ]; do
        if wget -q -T 1 -O /dev/null http://127.0.0.1:15721/ready 2>/dev/null &&
            rc-service "$service" status >/dev/null 2>&1; then
            return 0
        fi
        sleep 1
        read -r up rest </proc/uptime || return 1
    done
    return 1
}
started_here=0
rc-update add "$service" default 9>&-
if ! rc-service "$service" status >/dev/null 2>&1; then
    rc-service "$service" start 9>&-
    started_here=1
fi
if wait_for_client; then
    echo "Client ready on loopback."
    exit 0
fi
# A check during an idempotent install must never stop an existing service.
if [ "$started_here" = 1 ]; then
    rc-service "$service" stop 9>&- || true
    rc-update del "$service" default 9>&- || true
fi
fail "Client not ready within $ready_seconds seconds. Inspect startup-state.json and data compatibility before rollback."
