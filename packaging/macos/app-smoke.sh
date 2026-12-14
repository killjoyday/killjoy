#!/bin/bash
# Called with a disposable home and an already running standalone node.
set -euo pipefail
bin=$1
app="$HOME/Fixture.app/Contents"
mkdir -p "$app/MacOS"
cat > "$app/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>day.killjoy.fixture</string>
<key>CFBundleExecutable</key><string>Fixture</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
PLIST
xcrun swiftc packaging/macos/Fixture.swift -o "$app/MacOS/Fixture"
"$app/MacOS/Fixture" "$HOME" &
fixture=$!
trap 'kill "$fixture" 2>/dev/null || true; wait "$fixture" || true' EXIT
wait_for_state() {
  for i in {1..80}; do
    if grep -qx "$1" "$HOME/state" 2>/dev/null; then return; fi
    sleep .1
  done
  echo "Fixture never became $1" >&2
  return 1
}
wait_for_state active
"$bin/killjoy-macos" sample | jq -e --argjson pid "$fixture" \
  '.front.id == "day.killjoy.fixture" and .front.pid == $pid and (.idle_ms >= 0 and .idle_ms != null)'
for i in {1..40}; do
  "$bin/killjoy" --json status | jq '.capabilities' > "$HOME/caps"
  if jq -e '.enforce == ["block"]' "$HOME/caps" >/dev/null; then break; fi
  sleep .5
done
jq -e '.observe == ["foreground","idle"] and .enforce == ["block"]' "$HOME/caps"
rule=$("$bin/killjoy" --json rule add - <<'JSON' | jq -er .rule.id
{"kind":"block","name":"Mac smoke","target":{"any":[{"app":"day.killjoy.fixture"}]},"action":[{"do":"block"}],"retire":{"delay_ms":0}}
JSON
)
wait_for_state hidden
for i in {1..30}; do
  "$bin/killjoy" --json events --type core/receipt --latest | jq '[.events[].data | select(.kind=="enforced" and .app=="day.killjoy.fixture")] | length' > "$HOME/count"
  if grep -qx 1 "$HOME/count"; then break; fi
  sleep .2
done
grep -qx 1 "$HOME/count"
"$bin/killjoy" --json rule retire "$rule" >/dev/null
"$bin/killjoy" --json decide --app day.killjoy.fixture | jq -e '.allowed'
touch "$HOME/show"
wait_for_state active
sleep 2
grep -qx active "$HOME/state"
echo "Verified foreground, idle, block, receipt and recovery in the same process"
