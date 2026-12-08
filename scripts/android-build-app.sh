#!/usr/bin/env bash
# Builds the Android app, Rust core included: Gradle runs
# scripts/android-build-core.sh first. Extra arguments go to Gradle, so
# `scripts/android-build-app.sh :app:installFullDebug` builds and installs.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
cd "$root/android"
if [[ $# -eq 0 ]]; then set -- :app:assembleFullDebug; fi
exec ./gradlew "$@"
