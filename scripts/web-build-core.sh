#!/usr/bin/env bash
# Builds the Rust core the web app runs in the browser (crates/killjoy-web) to
# WebAssembly and generates its JavaScript glue with wasm-bindgen.
#
# Output (not committed): web/src/core/generated/{killjoy_web.js,killjoy_web_bg.wasm,killjoy_web.d.ts}
#
# Needs: the wasm32-unknown-unknown target (rustup target add
# wasm32-unknown-unknown) and the wasm-bindgen command at exactly the version
# crates/killjoy-web pins:
#   cargo install wasm-bindgen-cli --version 0.2.130 --locked
# This runs local cargo, not rcargo, because the page build needs the output
# here. Set WASM_BINDGEN to use a wasm-bindgen that isn't on the PATH.
#
# The build is meant to be reproducible: the same commit and the same rustc
# give the same bytes. Paths are remapped so the checkout's location and the
# cargo home don't end up in the module. scripts/web-build-app.sh builds this
# and the page, and records the versions and the hash of every file.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

version="0.2.130"
bindgen="${WASM_BINDGEN:-wasm-bindgen}"
if ! command -v "$bindgen" >/dev/null 2>&1; then
  echo "wasm-bindgen is not installed. Install it with:" >&2
  echo "  cargo install wasm-bindgen-cli --version $version --locked" >&2
  exit 1
fi
found="$("$bindgen" --version | awk '{print $2}')"
if [[ "$found" != "$version" ]]; then
  echo "wasm-bindgen $found found, but crates/killjoy-web needs $version:" >&2
  echo "  cargo install wasm-bindgen-cli --version $version --locked" >&2
  exit 1
fi

target_dir="${CARGO_TARGET_DIR:-$root/target}"
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
export RUSTFLAGS="--remap-path-prefix=$root=/killjoy --remap-path-prefix=$cargo_home=/cargo ${RUSTFLAGS:-}"
cargo build --release --locked --target wasm32-unknown-unknown -p killjoy-web

out="$root/web/src/core/generated"
rm -rf "$out"
"$bindgen" --target web --out-dir "$out" "$target_dir/wasm32-unknown-unknown/release/killjoy_web.wasm"
echo "wrote $out"
