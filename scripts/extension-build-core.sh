#!/usr/bin/env bash
# Builds the Rust device node for the browser extension (crates/killjoy-extension)
# to WebAssembly and generates its JavaScript glue with wasm-bindgen.
#
# Output (not committed):
#   extension/src/core/generated/{killjoy_extension.js,killjoy_extension_bg.wasm,killjoy_extension.d.ts}
#
# Uses `rcargo --pull` when available (unless KILLJOY_LOCAL_CARGO=1 or CI=true),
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
  echo "wasm-bindgen $found found, but crates/killjoy-extension needs $version:" >&2
  echo "  cargo install wasm-bindgen-cli --version $version --locked" >&2
  exit 1
fi

target_dir="${CARGO_TARGET_DIR:-$root/target}"
wasm_rel="wasm32-unknown-unknown/wasm-release/killjoy_extension.wasm"

if [[ -z "${KILLJOY_LOCAL_CARGO:-}" && -z "${CI:-}" ]] && command -v rcargo >/dev/null 2>&1; then
  rcargo --pull "$wasm_rel" build --profile wasm-release --locked --target wasm32-unknown-unknown -p killjoy-extension
else
  cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  export RUSTFLAGS="--remap-path-prefix=$root=/killjoy --remap-path-prefix=$cargo_home=/cargo ${RUSTFLAGS:-}"
  cargo build --profile wasm-release --locked --target wasm32-unknown-unknown -p killjoy-extension
fi

out="$root/extension/src/core/generated"
rm -rf "$out"
mkdir -p "$out"
"$bindgen" --target web --out-dir "$out" "$target_dir/$wasm_rel"

# Run wasm-opt -Oz when available (Binaryen) to shrink the bundled WASM further.
wasm_opt="${WASM_OPT:-}"
if [[ -z "$wasm_opt" ]]; then
  if command -v wasm-opt >/dev/null 2>&1; then
    wasm_opt="wasm-opt"
  else
    for candidate in "$HOME"/.cache/worker-build/wasm-opt-*/bin/wasm-opt "$HOME"/.cache/.wasm-pack/wasm-opt-*/bin/wasm-opt; do
      if [[ -x "$candidate" ]]; then
        wasm_opt="$candidate"
        break
      fi
    done
  fi
fi

wasm_file="$out/killjoy_extension_bg.wasm"
if [[ -n "$wasm_opt" ]]; then
  before="$(wc -c < "$wasm_file")"
  "$wasm_opt" -Oz \
    --strip-debug \
    --enable-bulk-memory \
    --enable-nontrapping-float-to-int \
    --enable-sign-ext \
    --enable-mutable-globals \
    "$wasm_file" -o "${wasm_file}.opt"
  mv "${wasm_file}.opt" "$wasm_file"
  after="$(wc -c < "$wasm_file")"
  echo "wasm-opt -Oz: ${before} -> ${after} bytes"
fi
echo "wrote $out"
