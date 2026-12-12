#!/bin/bash
# Run from the repository root. Build one matching archive and Swift interface.
set -euo pipefail
case "${1:-simulator}" in
  simulator) triple=aarch64-apple-ios-sim; profile=dev; folder=debug ;;
  device) triple=aarch64-apple-ios; profile=release; folder=release ;;
  *) exit 2 ;;
esac
export IPHONEOS_DEPLOYMENT_TARGET=17.0
rustup target add "$triple"
cargo rustc --locked -p killjoy-ffi --lib --crate-type staticlib --profile "$profile" --target "$triple"
out=ios/Generated
mkdir -p "$out"
cp "target/$triple/$folder/libkilljoy_ffi.a" "$out/"
cargo run --locked -p killjoy-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library "$out/libkilljoy_ffi.a" --language swift --no-format --out-dir "$out"
mv "$out/killjoy_ffiFFI.modulemap" "$out/module.modulemap"
