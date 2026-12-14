#!/bin/bash
# Bootstrap a disposable copy. Leave the user's LaunchAgents directory alone.
set -euo pipefail
bin=$1
home=$(mktemp -d "$PWD/login.XXXXXX")
label="day.killjoy.test.$$"
domain="gui/$(id -u)"
job="$domain/$label"
plist="$home/$label.plist"
cleanup() {
  launchctl bootout "$job" 2>/dev/null || true
  rm -rf "$home"
}
trap cleanup EXIT
"$bin/killjoy-macos" agent-plist >"$plist"
plutil -lint "$plist"
plutil -replace Label -string "$label" "$plist"
plutil -insert EnvironmentVariables -xml '<dict/>' "$plist"
plutil -insert EnvironmentVariables.HOME -string "$home" "$plist"
launchctl bootstrap "$domain" "$plist"
for i in {1..60}; do
  if HOME="$home" "$bin/killjoy" --json status 2>/dev/null | jq -e '.capabilities.platform == "macos"'; then
    launchctl bootout "$job"
    exit 0
  fi
  sleep .25
done
exit 1
