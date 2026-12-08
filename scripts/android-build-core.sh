#!/usr/bin/env bash
# Builds the Rust core (crates/killjoy-ffi) for Android and generates its Kotlin
# bindings. The Android Gradle build runs this before compiling; run it by hand
# to rebuild the core without Gradle.
#
# Outputs (neither is committed), for each Cargo profile:
#   android/app/build/rust/<profile>/jniLibs/<abi>/libkilljoy_ffi.so
#   android/app/build/rust/<profile>/kotlin/uniffi/killjoy_ffi/killjoy_ffi.kt
#
# Needs: the Rust Android targets (rustup target add aarch64-linux-android
# x86_64-linux-android), cargo-ndk, and an NDK under $ANDROID_HOME/ndk.
# This runs local cargo, not rcargo: the build VM has no NDK.
#
# Environment:
#   ANDROID_HOME       SDK location (default ~/Android/Sdk)
#   ANDROID_NDK_HOME   NDK location (default: the newest NDK in the SDK)
#   KILLJOY_ANDROID_ABIS  ABIs to build (default "arm64-v8a x86_64")
#   KILLJOY_ANDROID_PROFILE
#                      Cargo profile (default "release"). Gradle's debug
#                      variant uses "android-debug": release speed with
#                      debug assertions, so the core's debug-only hooks exist
#                      in a debug app and in no release app (Cargo.toml).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

export PATH="$HOME/.cargo/bin:$PATH"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
  ndk="$(find "$ANDROID_HOME/ndk" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -n 1)"
  if [[ -z "$ndk" ]]; then
    echo "No NDK in $ANDROID_HOME/ndk. Install one with:" >&2
    echo "  $ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager --install 'ndk;30.0.16248370'" >&2
    exit 1
  fi
  export ANDROID_NDK_HOME="$ndk"
fi

abis="${KILLJOY_ANDROID_ABIS:-arm64-v8a x86_64}"
profile="${KILLJOY_ANDROID_PROFILE:-release}"
out="$root/android/app/build/rust/$profile"
jni_libs="$out/jniLibs"
bindings="$out/kotlin"
# Matches minSdk in android/app/build.gradle.kts.
min_sdk=28

target_args=()
for abi in $abis; do target_args+=(-t "$abi"); done

rm -rf "$jni_libs"
cargo ndk "${target_args[@]}" --platform "$min_sdk" -o "$jni_libs" build -p killjoy-ffi --profile "$profile"

# Generate the bindings from the unstripped library in target/: UniFFI reads
# the interface from metadata symbols that stripping removes.
first_abi="${abis%% *}"
case "$first_abi" in
  arm64-v8a) triple=aarch64-linux-android ;;
  armeabi-v7a) triple=armv7-linux-androideabi ;;
  x86_64) triple=x86_64-linux-android ;;
  x86) triple=i686-linux-android ;;
  *) echo "Unknown ABI $first_abi" >&2; exit 1 ;;
esac
rm -rf "$bindings"
cargo run --quiet -p killjoy-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library "target/$triple/$profile/libkilljoy_ffi.so" \
  --language kotlin --out-dir "$bindings" --no-format

# Strip the copies the app packages, to keep the APK small.
strip="$(find "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt" -name llvm-strip | head -n 1)"
for abi in $abis; do
  "$strip" --strip-unneeded "$jni_libs/$abi/libkilljoy_ffi.so"
done

echo "Built libkilljoy_ffi.so ($profile) for: $abis"
echo "Kotlin bindings in ${bindings#"$root"/}"
