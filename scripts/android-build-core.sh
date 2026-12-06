#!/usr/bin/env bash
# Builds the Rust core (crates/mast-ffi) for Android and generates its Kotlin
# bindings. The Android Gradle build runs this before compiling; run it by hand
# to rebuild the core without Gradle.
#
# Outputs (neither is committed):
#   android/app/src/main/jniLibs/<abi>/libmast_ffi.so
#   android/app/build/generated/uniffi/kotlin/uniffi/mast_ffi/mast_ffi.kt
#
# Needs: the Rust Android targets (rustup target add aarch64-linux-android
# x86_64-linux-android), cargo-ndk, and an NDK under $ANDROID_HOME/ndk.
# This runs local cargo, not rcargo: the build VM has no NDK.
#
# Environment:
#   ANDROID_HOME       SDK location (default ~/Android/Sdk)
#   ANDROID_NDK_HOME   NDK location (default: the newest NDK in the SDK)
#   MAST_ANDROID_ABIS  ABIs to build (default "arm64-v8a x86_64")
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

abis="${MAST_ANDROID_ABIS:-arm64-v8a x86_64}"
jni_libs="$root/android/app/src/main/jniLibs"
bindings="$root/android/app/build/generated/uniffi/kotlin"
# Matches minSdk in android/app/build.gradle.kts.
min_sdk=28

target_args=()
for abi in $abis; do target_args+=(-t "$abi"); done

cargo ndk "${target_args[@]}" --platform "$min_sdk" -o "$jni_libs" build -p mast-ffi --release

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
cargo run --quiet -p mast-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library "target/$triple/release/libmast_ffi.so" \
  --language kotlin --out-dir "$bindings" --no-format

# Strip the copies the app packages, to keep the APK small.
strip="$(find "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt" -name llvm-strip | head -n 1)"
for abi in $abis; do
  "$strip" --strip-unneeded "$jni_libs/$abi/libmast_ffi.so"
done

echo "Built libmast_ffi.so for: $abis"
echo "Kotlin bindings in ${bindings#"$root"/}"
