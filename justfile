# Developer tasks for Mast.
#
# Why a `justfile` instead of `cargo xtask`:
# - On machines that offload Rust compiles through `rcargo` (a remote build VM),
#   a `cargo xtask` binary would either force local Rust compilation or run on
#   the remote VM without local services, sockets, or the Android NDK.
# - Keeping tasks in a `justfile` avoids adding a workspace crate and lets
#   compilation commands switch cleanly between `cargo` (default) and `rcargo`
#   via `MAST_CARGO=rcargo`.
#
# Usage:
#   just                       # list recipes
#   just test                  # run Rust tests with `cargo`
#   MAST_CARGO=rcargo just ci  # run checks using the remote build wrapper

set shell := ["bash", "-euo", "pipefail", "-c"]
set windows-shell := ["pwsh.exe", "-NoLogo", "-Command"]

# Override the Cargo command for compile/test recipes (e.g. MAST_CARGO=rcargo).
# File-mutating and metadata-only commands (`fmt`, `deny`) always use local `cargo`.
cargo := env("MAST_CARGO", "cargo")
relay_port := env("MAST_RELAY_PORT", "18787")

# List available tasks.
default:
    @just --list

# --- Rust workspace ---

# Typecheck every crate and test target.
check *args:
    {{cargo}} check --workspace --all-targets {{args}}

# Run all Rust unit and integration tests.
test *args:
    {{cargo}} test --workspace {{args}}

# Run Clippy across all targets with warnings denied.
lint:
    {{cargo}} clippy --workspace --all-targets -- -D warnings

# Verify wasm32-unknown-unknown crates stay portable.
wasm-check:
    {{cargo}} check --target wasm32-unknown-unknown -p mast-model -p mast-crypto -p mast-engine -p mast-view -p mast-web

# Format all Rust code (runs locally because it edits files).
fmt:
    cargo fmt --all

# Check Rust formatting without modifying files.
fmt-check:
    cargo fmt --all -- --check

# Audit dependencies with cargo-deny (advisories, bans, sources).
deny:
    cargo deny check advisories bans sources

# Check dependency licences against deny.toml (informational until Mast picks a licence).
deny-licenses:
    cargo deny check licenses

# --- Relay (Cloudflare Worker) ---

# Install relay JavaScript dependencies from the lockfile.
relay-install:
    cd relay && pnpm install --frozen-lockfile

# Run the relay locally with Wrangler on http://localhost:8787.
relay-dev *args:
    cd relay && pnpm dev {{args}}

# Typecheck the relay Worker, tests and scripts.
relay-typecheck:
    cd relay && pnpm typecheck

# Run the relay test suite against local Durable Objects.
relay-test *args:
    cd relay && pnpm test {{args}}

# --- Android ---

# Cross-compile libmast_ffi.so and generate Kotlin UniFFI bindings (local NDK required).
android-core:
    @if [[ ! -f scripts/android-build-core.sh ]]; then \
      echo "scripts/android-build-core.sh is not present on this branch yet." >&2; \
      exit 1; \
    fi
    bash scripts/android-build-core.sh

# Build the Android app (passes extra arguments to Gradle, default :app:assembleDebug).
android-app *args:
    @if [[ ! -f scripts/android-build-app.sh ]]; then \
      echo "scripts/android-build-app.sh is not present on this branch yet." >&2; \
      exit 1; \
    fi
    bash scripts/android-build-app.sh {{args}}

# --- Web dashboard ---

# Install web dashboard JavaScript dependencies from the lockfile.
web-install:
    cd web && pnpm install --frozen-lockfile

# Build the web dashboard into `web/build` so `mast-api` embeds it in `mastd`.
web-build:
    @if [[ ! -d web/node_modules ]]; then (cd web && pnpm install --frozen-lockfile); fi
    cd web && pnpm build

# Typecheck the web dashboard.
web-typecheck:
    cd web && pnpm typecheck

# Run the web dashboard unit tests.
web-test *args:
    cd web && pnpm test {{args}}

# Run the web app's end-to-end suite against a local relay (args go to Playwright, e.g. --browser=firefox).
web-e2e-app *args:
    cd web && pnpm e2e:app {{args}}

# Run the web app's end-to-end suite in WebKit, in Playwright's container (for hosts where WebKit can't start).
web-e2e-app-webkit *args:
    scripts/web-e2e-webkit.sh {{args}}

# Run the web app's end-to-end suite against the published page and the deployed relay. Makes accounts there.
web-e2e-deployed *args:
    scripts/web-e2e-deployed.sh {{args}}

# --- Local service ---

# Build the web dashboard and run `mastd` locally against a temporary data directory under target/ (forwards extra args to `mastd`).
service *args: web-build
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ ! -d crates/mastd ]]; then
      echo "crates/mastd is not present on this branch yet." >&2
      exit 1
    fi
    if [[ "{{cargo}}" == "rcargo" ]]; then
      rcargo --pull mastd build -p mastd --bin mastd
    else
      {{cargo}} build -p mastd --bin mastd
    fi
    mkdir -p target
    work="$(mktemp -d target/mastd-dev.XXXXXX)"
    cleanup() {
      rm -rf "$work"
    }
    trap cleanup EXIT INT TERM
    mkdir -p "$work/data"
    echo "Data dir: $work/data"
    echo "Socket:   $work/mast.sock"
    echo "In another shell: MAST_SOCKET=$PWD/$work/mast.sock mast status"
    ./target/debug/mastd --data-dir "$work/data" --socket "$work/mast.sock" {{args}}

# --- End-to-end checks against a local relay ---

# Run `mast-interop` against an ephemeral local Wrangler relay.
e2e-interop:
    @just _run-e2e interop

# Run `mast-node-e2e` against an ephemeral local Wrangler relay.
e2e-node:
    @just _run-e2e node

# Run both `mast-interop` and `mast-node-e2e` against one ephemeral local Wrangler relay.
e2e:
    @just _run-e2e all

# Internal helper: build requested e2e binaries, start a local relay, run them, and stop the relay.
_run-e2e suite:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ ! -d relay/node_modules ]]; then
      (cd relay && pnpm install --frozen-lockfile)
    fi
    case "{{suite}}" in
      interop)
        if [[ "{{cargo}}" == "rcargo" ]]; then
          rcargo --pull mast-interop build -p mast-interop --bin mast-interop
        else
          {{cargo}} build -p mast-interop --bin mast-interop
        fi
        ;;
      node)
        if [[ "{{cargo}}" == "rcargo" ]]; then
          rcargo --pull mast-node-e2e build -p mast-node --bin mast-node-e2e
        else
          {{cargo}} build -p mast-node --bin mast-node-e2e
        fi
        ;;
      all)
        if [[ "{{cargo}}" == "rcargo" ]]; then
          rcargo --pull mast-interop --pull mast-node-e2e build -p mast-interop --bin mast-interop -p mast-node --bin mast-node-e2e
        else
          {{cargo}} build -p mast-interop --bin mast-interop -p mast-node --bin mast-node-e2e
        fi
        ;;
      *)
        echo "Unknown e2e suite: {{suite}}" >&2
        exit 2
        ;;
    esac

    mkdir -p target
    work="$(mktemp -d target/e2e-work.XXXXXX)"
    relay_pid=""
    cleanup() {
      local status=$?
      if [[ -n "$relay_pid" ]]; then
        kill "$relay_pid" 2>/dev/null || true
        wait "$relay_pid" 2>/dev/null || true
      fi
      # A failed run deletes the relay's log with the rest, so show its end.
      if [[ "$status" -ne 0 && -n "${log:-}" && -f "$log" ]]; then
        echo "==> The local relay's log, last 80 lines:" >&2
        tail -n 80 "$log" >&2
      fi
      rm -rf "$work"
      exit "$status"
    }
    trap cleanup EXIT INT TERM

    port="{{relay_port}}"
    token="mast-local-e2e-token"
    url="http://127.0.0.1:${port}"
    log="$work/relay.log"

    (
      cd relay
      exec pnpm exec wrangler dev \
        --ip 127.0.0.1 \
        --port "$port" \
        --var "SIGNUP_TOKEN:${token}" \
        --var "PRUNE_MIN_AGE_MS:1" \
        --persist-to "$PWD/../$work/wrangler-state" \
        --show-interactive-dev-session=false
    ) >"$log" 2>&1 &
    relay_pid=$!

    ready=0
    for _ in $(seq 1 60); do
      if ! kill -0 "$relay_pid" 2>/dev/null; then
        echo "Local relay exited early; log:" >&2
        cat "$log" >&2
        exit 1
      fi
      if curl -fsS "${url}/v1/time" >/dev/null 2>&1; then
        ready=1
        break
      fi
      sleep 0.5
    done
    if [[ "$ready" -ne 1 ]]; then
      echo "Timed out waiting for local relay on ${url}; log:" >&2
      cat "$log" >&2
      exit 1
    fi

    if [[ "{{suite}}" == "interop" || "{{suite}}" == "all" ]]; then
      echo "==> Running mast-interop against ${url}"
      ./target/debug/mast-interop "$url" "$token"
    fi
    if [[ "{{suite}}" == "node" || "{{suite}}" == "all" ]]; then
      echo "==> Running mast-node-e2e against ${url}"
      # The relay above deletes pruned events however new they are, so the
      # pruning step can expect storage to go down.
      MAST_E2E_PRUNE_FLOOR_LOWERED=1 ./target/debug/mast-node-e2e "$url" "$token" "$work/node-data"
    fi

# --- Icons ---

# Write every icon file from the drawing in scripts/icons.mjs (needs rsvg-convert).
icons:
    node scripts/icons.mjs

# Fail if an icon file is not what scripts/icons.mjs writes.
icons-check:
    node scripts/icons.mjs --check

# --- Combined pre-push check ---

# Run the main Rust, web dashboard and relay checks before pushing.
ci: icons-check fmt-check web-typecheck web-test web-build lint test wasm-check deny relay-typecheck relay-test
