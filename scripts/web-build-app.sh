#!/usr/bin/env bash
# Builds the web app (docs/web-app.md) into web/build-app/: the Rust core
# to WebAssembly, then the page. Static files, ready to host anywhere.
#
#   KILLJOY_RELAYS=https://relay.example scripts/web-build-app.sh
#
# KILLJOY_RELAYS is a comma-separated list of the relays the page offers when a
# browser joins. The first is the default. Without it, the page uses the
# project's deployed relay. KILLJOY_RELAYS_KEPT lists relays it no longer offers
# but may still talk to, for browsers that joined through them. The page's
# Content Security Policy allows both lists and nothing else.
#
# The build is meant to be reproducible: the same commit, KILLJOY_RELAYS, KILLJOY_RELAYS_KEPT,
# rustc, wasm-bindgen and pnpm lockfile give the same bytes. It writes
# build.txt beside the page with those versions and the SHA-256 of every
# file, so two builds can be compared, and a hosted copy checked against
# one's own.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

"$root/scripts/web-build-core.sh"
(cd web && pnpm install --frozen-lockfile && pnpm build:app)

out="$root/web/build-app"
{
  echo "commit: $(git -C "$root" rev-parse HEAD)$(git -C "$root" diff --quiet HEAD -- . ':!web/build-app' || echo ' (with uncommitted changes)')"
  echo "relays: ${KILLJOY_RELAYS:-https://relay.killjoy.day}"
  echo "relays kept: ${KILLJOY_RELAYS_KEPT:-}"
  echo "rustc: $(rustc -V)"
  echo "wasm-bindgen: $("${WASM_BINDGEN:-wasm-bindgen}" --version)"
  echo "node: $(node --version)"
  echo "pnpm: $(pnpm --version)"
  echo
  (cd "$out" && find . -type f ! -name build.txt | LC_ALL=C sort | xargs sha256sum)
} > "$out/build.txt"
cat "$out/build.txt"
