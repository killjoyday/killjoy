#!/bin/sh
# Checks that the guard works under the hardening in
# packaging/systemd/killjoy-guard.service: that the capability set and the
# system call filter there are enough for nft and for starting the DNS worker.
#
# Unlike netns.sh this needs root, through sudo. It installs nothing and does
# not touch the host's firewall: the guard runs in a transient systemd unit
# with a network namespace of its own (PrivateNetwork=yes), managing a uid
# nobody uses, and everything goes when the unit ends.
#
#   rcargo --pull killjoy-guard --pull killjoy-guard-nstest build -p killjoy-guard
#   crates/killjoy-guard/tests/systemd-sandbox.sh            # binaries from target/debug
#   DRY_RUN=1 crates/killjoy-guard/tests/systemd-sandbox.sh  # only print the command
set -eu
here=$(cd "$(dirname "$0")/../../.." && pwd)
bin=$(realpath "${1:-$here/target/debug}")
unit=$here/packaging/systemd/killjoy-guard.service

# Every sandboxing line of the real unit, as -p arguments.
settings=$(grep -E '^(CapabilityBoundingSet|AmbientCapabilities|NoNewPrivileges|Protect[A-Za-z]+|Private[A-Za-z]+|Restrict[A-Za-z]+|LockPersonality|MemoryDenyWriteExecute|SystemCall[A-Za-z]+|UMask)=' "$unit")
set --
while IFS= read -r setting; do
    set -- "$@" -p "$setting"
done <<LINES
$settings
LINES

inner='
set -eu
dir=/run/killjoy-guard-sandbox
bin=/run/killjoy-guard-sandbox-bin
cat > $dir/config.json <<JSON
{"users":[59999],"state_dir":"/var/lib/killjoy-guard-sandbox","socket":"$dir/guard.sock",
 "session_path":"$dir/session-{uid}","upstream_dns":["127.0.0.1:53"]}
JSON
$bin/killjoy-guard run --config $dir/config.json &
sleep 2
set_leases="{\"v\":1,\"op\":{\"set\":{\"leases\":[{\"restriction\":{\"block_domains\":{\"domains\":[\"example.com\"]}},\"hold_ms\":0},{\"restriction\":{\"slow_network\":{\"kbps\":64}},\"hold_ms\":0}]}}}"
answer=$(setpriv --reuid 59999 --regid 59999 --clear-groups $bin/killjoy-guard-nstest call $dir/guard.sock "$set_leases")
echo "guard answered: $answer"
rules=$(nft list table inet killjoy_guard | grep -c "skuid 59999" || true)
worker=no
pgrep -u 0 -f "killjoy-guard [d]ns-worker" >/dev/null || { pgrep -f "killjoy-guard [d]ns-worker" >/dev/null && worker=yes; }
echo "rules for the test user: $rules; DNS worker running and not as root: $worker"
case "$answer" in
    *"\"standing\""*) [ "$rules" -ge 2 ] && [ "$worker" = yes ] && { echo PASS; exit 0; } ;;
esac
echo FAIL
exit 1
'

run() {
    if [ "${DRY_RUN:-}" = 1 ]; then
        printf '%s\n' "$*"
    else
        "$@"
    fi
}
run sudo systemd-run --wait --collect --pipe --quiet \
    -p PrivateNetwork=yes \
    -p RuntimeDirectory=killjoy-guard-sandbox \
    -p StateDirectory=killjoy-guard-sandbox \
    -p "BindReadOnlyPaths=$bin:/run/killjoy-guard-sandbox-bin" \
    "$@" /bin/sh -c "$inner"
