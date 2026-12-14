#!/bin/bash
# Assemble a local, ad-hoc signed app from an already staged native directory.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "${1:-$here/../../desktop}"
test -f ../web/build/index.html
for tool in killjoy killjoyd killjoy-macos; do test -x "native/$tool"; done
export CSC_IDENTITY_AUTO_DISCOVERY=false
./node_modules/.bin/electron-builder --config "$here/builder.cjs" --mac --dir --publish never
case $(uname -m) in
  arm64) app=dist/mac-arm64/Killjoy.app ;;
  x86_64) app=dist/mac/Killjoy.app ;;
  *) exit 1 ;;
esac
test -x "$app/Contents/MacOS/Killjoy"
test -f "$app/Contents/Resources/app.asar"
for tool in killjoy killjoyd killjoy-macos; do
  test -x "$app/Contents/Resources/bin/$tool"
  lipo "$app/Contents/Resources/bin/$tool" -verify_arch "$(uname -m)"
done
codesign --verify --deep --strict "$app"
echo "Built $app"
