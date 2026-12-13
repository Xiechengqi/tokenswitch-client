#!/bin/sh
# Run from a dedicated directory containing the probe and synthetic seed.
# Network isolation is mandatory even when an upstream is configured by accident.
set -eu
umask 077
if [ "$1" != --isolated ]; then
    exec unshare -n sh "$0" --isolated "$@"
fi
shift
[ "$(awk -F : 'NR>2{gsub(/ /,"",$1);print $1}' /proc/net/dev)" = lo ] || exit 2
ip link set lo up
binary=$1
name=$2
profile=$3
shift 3
case "$name" in *[!a-zA-Z0-9_-]*|'') exit 2 ;; esac
case "$profile" in alpine-128|default) export TOKENSWITCH_RESOURCE_PROFILE="$profile";; *) exit 2 ;; esac
case "$binary" in *[!a-zA-Z0-9_-]*|'') exit 2 ;; esac
fixture=${FIXTURE:-seed}
case "$fixture" in *[!a-zA-Z0-9_-]*|'') exit 2 ;; esac
test -f "$fixture/server.json" && test -f secret && test -x ./probe
mkdir "$name"
cp -a "$fixture" "$name/db"
export HOME="$PWD/$name"
run_client(){
    series=$1
    shift
    "./$binary" --config-dir "$PWD/$name/db" --host 127.0.0.1 --port 18766 >"$name/$series.log" 2>&1 &
    SERVER_PID=$!
    trap 'kill "$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" || true' EXIT
    export SERVER_PID SAMPLES="$name/$series.csv"
    ./probe "$@" >"$name/$series.jsonl"
    kill -TERM "$SERVER_PID"
    wait "$SERVER_PID"
    trap - EXIT
    tail -1 "$name/$series.jsonl"
}
run_client live "$@"
# A warm restart may finish in less than one second. Always capture
# the entire login and shutdown path at short-test resolution.
export SAMPLE_MS=20
run_client restart read
for phase in live restart; do
    grep -q '"stage":"verified"' "$name/$phase.jsonl"
    test -s "$name/$phase.csv"
done
after=$(sed -n 's/.*"after":\([0-9]*\).*/\1/p' "$name/live.jsonl")
before=$(sed -n 's/.*"before":\([0-9]*\).*/\1/p' "$name/restart.jsonl")
test -n "$after" && test "$after" = "$before" || exit 1
last=$(grep '"stage":"page"' "$name/live.jsonl" | tail -1)
test -n "$last" && test "$last" = "$(grep '"stage":"page"' "$name/restart.jsonl" | head -1)" || exit 1
echo "$name verified"
