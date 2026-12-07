#!/usr/bin/env bash
# Builds the Rust device node for the browser extension (crates/mast-extension)
# to WebAssembly and generates its JavaScript glue with wasm-bindgen.
#
# Output (not committed):
#   extension/src/core/generated/{mast_extension.js,mast_extension_bg.wasm,mast_extension.d.ts}
#
# Uses `rcargo --pull` when available (unless MAST_LOCAL_CARGO=1 or CI=true),
# then runs local `wasm-bindgen` 0.2.130.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

version="0.2.130"
bindgen="${WASM_BINDGEN:-}"
if [[ -z "$bindgen" ]]; then
  if command -v wasm-bindgen >/dev/null 2>&1; then
    bindgen="wasm-bindgen"
  elif [[ -x "$HOME/w/wasm-bindgen-${version}/bin/wasm-bindgen" ]]; then
    bindgen="$HOME/w/wasm-bindgen-${version}/bin/wasm-bindgen"
  else
    echo "wasm-bindgen is not installed. Install it with:" >&2
    echo "  cargo install wasm-bindgen-cli --version $version --locked" >&2
    exit 1
  fi
fi

found="$("$bindgen" --version | awk '{print $2}')"
if [[ "$found" != "$version" ]]; then
  echo "wasm-bindgen $found found, but crates/mast-extension needs $version:" >&2
  echo "  cargo install wasm-bindgen-cli --version $version --locked" >&2
  exit 1
fi

target_dir="${CARGO_TARGET_DIR:-$root/target}"
wasm_rel="wasm32-unknown-unknown/release/mast_extension.wasm"

if [[ -z "${MAST_LOCAL_CARGO:-}" && -z "${CI:-}" ]] && command -v rcargo >/dev/null 2>&1; then
  rcargo --pull "$wasm_rel" build --release --locked --target wasm32-unknown-unknown -p mast-extension
else
  cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  export RUSTFLAGS="--remap-path-prefix=$root=/mast --remap-path-prefix=$cargo_home=/cargo ${RUSTFLAGS:-}"
  cargo build --release --locked --target wasm32-unknown-unknown -p mast-extension
fi

out="$root/extension/src/core/generated"
rm -rf "$out"
mkdir -p "$out"
"$bindgen" --target web --out-dir "$out" "$target_dir/$wasm_rel"
echo "wrote $out"
