#!/bin/bash
set -euo pipefail
bin=${1:?pass staged bin directory}
unset KILLJOY_DATA_DIR KILLJOY_SOCKET XDG_RUNTIME_DIR XDG_DATA_HOME XDG_CONFIG_HOME
export HOME
HOME=$(mktemp -d "$PWD/mac.XXXXXX")
cleanup() {
  if [[ -n ${pid:-} ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" || true; fi
  rm -rf "$HOME"
}
trap cleanup EXIT
"$bin/killjoyd" --dashboard-port 0 &
pid=$!
for i in {1..40}; do
  if "$bin/killjoy" --json status >"$HOME/status" 2>/dev/null; then break; fi
  sleep .25
done
jq -e '.capabilities.platform == "macos"' "$HOME/status"
"$bin/killjoy" --json service status | jq -e '.api.capabilities.platform == "macos" and (.installed | type == "boolean")'
socket="$HOME/Library/Application Support/Killjoy/run/killjoy.sock"
test -S "$socket"
"$bin/killjoy" open --print | grep -Eq '^http://127\.0\.0\.1:[0-9]+/\?token=.+'
packaging/macos/app-smoke.sh "$bin"
kill -TERM "$pid"
wait "$pid"
pid=
test ! -e "$socket"
