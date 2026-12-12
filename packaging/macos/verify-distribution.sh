#!/bin/bash
# Read-only checks for a future Developer ID build. Never sign or submit.
set -euo pipefail
app=${1:?path to a signed Killjoy.app}
test "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" = day.killjoy.app
codesign --verify --strict --deep "$app"
team=$(codesign -dv --verbose=4 "$app" 2>&1 | sed -n 's/^TeamIdentifier=//p')
[[ "$team" =~ ^[A-Z0-9]{10}$ ]] || { echo "Missing Developer ID team" >&2; exit 1; }
for item in "$app" "$app/Contents/Resources/bin/"{killjoy,killjoyd,killjoy-macos}; do
  detail=$(codesign -dv --verbose=4 "$item" 2>&1)
  grep -Fxq "TeamIdentifier=$team" <<<"$detail"
  grep -Fq 'Authority=Developer ID Application:' <<<"$detail"
  grep -Eq '^CodeDirectory .*flags=.*runtime' <<<"$detail"
  grep -q '^Timestamp=' <<<"$detail"
done
if [[ ${2:-} == --stapled ]]; then
  xcrun stapler validate "$app"
  spctl --assess --type execute --verbose "$app"
fi
