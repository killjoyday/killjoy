#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
xcodegen generate
args=(-project Killjoy.xcodeproj -scheme Killjoy -configuration Debug)
xcodebuild "${args[@]}" -destination 'generic/platform=iOS Simulator' \
  ARCHS=arm64 CODE_SIGNING_ALLOWED=NO build-for-testing
destination() {
  xcodebuild "${args[@]}" -showdestinations > destinations.log
  awk -F'id:|,' '/platform:iOS Simulator/ && /name:iPhone/ && !/x86_64/ {
    for(i=1; i<=NF; i++) if ($i ~ /^[A-Fa-f0-9-]+$/) { print $i; exit }
  }' destinations.log
}
id=$(destination)
if [[ -z "$id" ]]; then
  cat destinations.log
  xcodebuild -downloadPlatform iOS
  id=$(destination)
fi
if [[ -z "$id" ]]; then cat destinations.log; exit 1; fi
xcodebuild "${args[@]}" -destination "platform=iOS Simulator,id=$id" \
  -parallel-testing-enabled NO -resultBundlePath Results.xcresult test
mkdir -p build
xcrun xcresulttool export attachments --path Results.xcresult --output-path build/screens
