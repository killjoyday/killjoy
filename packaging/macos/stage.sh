#!/bin/bash
set -euo pipefail
dest=${1:?pass the path to desktop/native}
mkdir -p "$dest"
dest=$(cd "$dest" && pwd)
cd "$(dirname "$0")/../.."
profile=${PROFILE:-release}
if [[ "$profile" == release ]]; then
  test -f "${KILLJOY_WEB_BUILD:-web/build}/index.html" || { echo "Build web first" >&2; exit 1; }
  cargo build --locked --release --bin killjoy --bin killjoyd
elif [[ "$profile" == debug ]]; then
  cargo build --locked --bin killjoy --bin killjoyd
else
  exit 64
fi
for tool in killjoy killjoyd; do
  install -m755 "${CARGO_TARGET_DIR:-target}/$profile/$tool" "$dest/$tool"
done
xcrun swiftc -O -swift-version 5 -target "$(uname -m)-apple-macosx13.0" \
  crates/killjoy-macos/native/{main,Login}.swift -o "$dest/killjoy-macos"
