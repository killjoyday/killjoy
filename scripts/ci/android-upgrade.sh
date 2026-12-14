#!/usr/bin/env bash
# Use only the disposable emulator started by this hosted Actions job.
set -euo pipefail
[[ "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${GITHUB_ACTIONS:-}" == true ]]
export ANDROID_SERIAL=emulator-5554 KILLJOY_ANDROID_ABIS=x86_64
export RUSTUP_TOOLCHAIN="$KILLJOY_RUST"
export ANDROID_AVD_HOME="$HOME/.android/avd"
mkdir -p "$ANDROID_AVD_HOME"
sdk=$ANDROID_HOME/cmdline-tools/latest/bin
image='system-images;android-35;default;x86_64'
"$sdk/sdkmanager" --install emulator platform-tools "$image"
export PATH="$ANDROID_HOME/platform-tools:$PATH"
adb start-server
"$sdk/avdmanager" create avd -f -n upgrade -d pixel -k "$image" <<<no
"$ANDROID_HOME/emulator/emulator" -list-avds | grep -Fx upgrade
sudo chmod 666 /dev/kvm
"$ANDROID_HOME/emulator/emulator" -avd upgrade -port 5554 -no-window -noaudio -no-snapshot -gpu swiftshader_indirect &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT

tag=$(gh release list --limit 100 --json tagName,isDraft | jq -er '[.[] | select(.isDraft == false) | .tagName | select(test("^android-v[0-9]+\\.[0-9]+\\.[0-9]+$"))][0]')
git fetch --depth=1 origin "refs/tags/$tag"
mkdir previous
git archive FETCH_HEAD | tar -x -C previous
ln -s "$PWD/target" previous/target
# Both APKs need the same disposable debug certificate. Never sign in CI.
(cd previous && bash scripts/android-build-app.sh :app:assembleFullDebug -Pkilljoy.abis=x86_64)
bash scripts/android-build-app.sh :app:assembleFullDebugAndroidTest :miniviewer:assembleDebug :miniviewer:assembleDebugAndroidTest
timeout 180 adb wait-for-device
timeout 180 bash -c 'until [[ $(adb shell getprop sys.boot_completed | tr -d "\r") == 1 ]]; do sleep 2; done'
apk=android/app/build/outputs/apk/full/debug/app-full-debug.apk
adb install "previous/$apk"
adb install android/miniviewer/build/outputs/apk/debug/miniviewer-debug.apk
adb install -t android/app/build/outputs/apk/androidTest/full/debug/*.apk
adb install -t android/miniviewer/build/outputs/apk/androidTest/debug/*.apk
run_test() {
  local phase=$1 package=$2 test_class=$3
  echo "Testing $phase"
  timeout 90 adb shell am instrument -w -e phase "$phase" -e class "$test_class" \
    "$package.test/androidx.test.runner.AndroidJUnitRunner" | tee "$phase.log"
  grep -Fq 'OK (1 test)' "$phase.log"
}
viewer_test() {
  run_test "$1" day.killjoy.miniviewer day.killjoy.miniviewer.BlockScreenTest
}
viewer_test control
run_test write-rule day.killjoy day.killjoy.app.EnforcementUpgradeTest
adb shell settings put secure enabled_accessibility_services day.killjoy/day.killjoy.app.platform.KilljoyAccessibilityService
adb shell settings put secure accessibility_enabled 1
viewer_test seed
adb install -r "$apk"
viewer_test upgrade
