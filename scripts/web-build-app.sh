#!/usr/bin/env bash
# Builds the web app (docs/web-app.md) into web/build-app/: the Rust core
# to WebAssembly, then the page. Static files, ready to host anywhere.
#
#   MAST_RELAYS=https://relay.example scripts/web-build-app.sh
#
# MAST_RELAYS is a comma-separated list of the relays the page may talk to;
# its Content Security Policy allows those and nothing else. The first is
# the default. Without it, the page uses the project's deployed relay.
#
# The build is meant to be reproducible: the same commit, MAST_RELAYS,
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
  echo "relays: ${MAST_RELAYS:-https://mast-relay.callumalpass.workers.dev}"
  echo "rustc: $(rustc -V)"
  echo "wasm-bindgen: $("${WASM_BINDGEN:-wasm-bindgen}" --version)"
  echo "node: $(node --version)"
  echo "pnpm: $(pnpm --version)"
  echo
  (cd "$out" && find . -type f ! -name build.txt | LC_ALL=C sort | xargs sha256sum)
} > "$out/build.txt"
cat "$out/build.txt"
