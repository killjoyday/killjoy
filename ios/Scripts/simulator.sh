#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
xcodegen generate
args=(-project Killjoy.xcodeproj -scheme Killjoy -configuration Debug)
xcodebuild "${args[@]}" -showdestinations > destinations.log
id=$(sed -nE '/platform:iOS Simulator/ { /name:iPhone/ s/.* id:([^,]*),.*/\1/p; }' destinations.log | head -1)
if [[ -z "$id" ]]; then cat destinations.log; exit 1; fi
xcodebuild "${args[@]}" -destination "platform=iOS Simulator,id=$id" \
  -parallel-testing-enabled NO -resultBundlePath Results.xcresult test
xcrun xcresulttool export attachments --path Results.xcresult --output-path build/screens
