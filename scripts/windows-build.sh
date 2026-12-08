#!/usr/bin/env bash
# Cross-compiles Killjoy for Windows (x86_64-pc-windows-msvc) on Linux and
# gathers the results in target-windows/dist/. See docs/windows.md.
#
#   scripts/windows-build.sh            the three programs, debug build
#   scripts/windows-build.sh --release  the same, optimised
#   scripts/windows-build.sh --tests    also the test programs of killjoy-windows
#                                       and killjoy-api, to copy over and run
#   scripts/windows-build.sh --check    clippy for the Windows target only
#
# Needs, once, in your home directory (no root):
#   rustup target add x86_64-pc-windows-msvc
#   cargo install cargo-xwin
# and clang with lld (clang-cl, lld-link) from the system's packages.
# cargo-xwin downloads the Microsoft C runtime and Windows SDK into
# ~/.cache/cargo-xwin on first use, which means accepting their licence:
# https://go.microsoft.com/fwlink/?LinkId=2086102
#
# The build VM (rcargo) can't cross-compile, so this runs cargo here, with
# its own target directory so it never mixes with Linux builds. It is large
# (several GB); delete target-windows/ when you are done.
set -euo pipefail

cd "$(dirname "$0")/.."
target=x86_64-pc-windows-msvc
export CARGO_TARGET_DIR="$PWD/target-windows"

profile=debug
profile_flag=()
tests=false
check=false
for arg in "$@"; do
  case "$arg" in
    --release) profile=release; profile_flag=(--release) ;;
    --tests) tests=true ;;
    --check) check=true ;;
    *) echo "unknown option: $arg" >&2; exit 2 ;;
  esac
done

for tool in cargo-xwin clang-cl lld-link; do
  command -v "$tool" >/dev/null || { echo "missing $tool (see the top of this script)" >&2; exit 1; }
done

if $check; then
  exec cargo xwin clippy --target "$target" \
    -p killjoy-windows -p killjoy-api -p killjoy-cli -p killjoy-node --all-features --all-targets -- -D warnings
fi

packages=(-p killjoy-windows -p killjoy-cli)
cargo xwin build --target "$target" "${profile_flag[@]}" "${packages[@]}" --bins

dist="$CARGO_TARGET_DIR/dist"
rm -rf "$dist"
mkdir -p "$dist"
for program in killjoy killjoy-windows-probe killjoy-windows-service; do
  command cp "$CARGO_TARGET_DIR/$target/$profile/$program.exe" "$dist/"
done

if $tests; then
  # Cargo names test programs with a hash; ask it where they are.
  cargo xwin test --target "$target" "${profile_flag[@]}" --no-run --message-format=json \
      -p killjoy-windows -p killjoy-api --all-features \
    | python3 -c '
import json, shutil, sys
dist = sys.argv[1]
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    if message.get("reason") != "compiler-artifact" or not message.get("profile", {}).get("test"):
        continue
    exe = message.get("executable")
    if not exe:
        continue
    target = message["target"]
    package = message["package_id"].split("#")[0].rsplit("/", 1)[-1]
    kind = target["kind"][0]
    name = package if kind == "lib" else package + "-" + target["name"]
    shutil.copy(exe, f"{dist}/test-{name}.exe")
' "$dist"
fi

ls -lh "$dist"
