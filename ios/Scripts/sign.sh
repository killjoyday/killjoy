#!/bin/bash
# Run only on a disposable runner in the protected distribution job.
set -euo pipefail
umask 077
[[ "$BUILD_NUMBER" =~ ^[1-9][0-9]*$ && "$TEAM_ID" =~ ^[A-Z0-9]{10}$ ]]
work=$(mktemp -d "$RUNNER_TEMP/killjoy.XXXXXX")
chain="$work/signing.keychain-db"
password=$(openssl rand -hex 24)
profiles="$HOME/Library/MobileDevice/Provisioning Profiles"
mkdir -p "$profiles"
cleanup() {
  security delete-keychain "$chain" || true
  while read -r path; do rm -f "$path"; done < "$work/installed"
  rm -rf "$work"
}
touch "$work/installed"
trap cleanup EXIT
printf %s "$P12" | base64 -D > "$work/sign.p12"
security create-keychain -p "$password" "$chain"
security unlock-keychain -p "$password" "$chain"
security set-keychain-settings -lut 3600 "$chain"
security import "$work/sign.p12" -P "$P12_PASSWORD" -k "$chain" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$chain" >/dev/null
security list-keychains -d user -s "$chain"

args=()
options="$work/export.plist"
plutil -create xml1 "$options"
plutil -insert method -string app-store-connect "$options"
plutil -insert signingStyle -string manual "$options"
plutil -insert teamID -string "$TEAM_ID" "$options"
plutil -insert manageAppVersionAndBuildNumber -bool NO "$options"
plutil -insert provisioningProfiles -xml '<dict/>' "$options"
install_profile() {
  local target=$1 id=$2 uuid
  printf %s "$3" | base64 -D > "$work/profile"
  security cms -D -i "$work/profile" > "$work/decoded"
  read_field() { /usr/libexec/PlistBuddy -c "Print :$1" "$work/decoded"; }
  [[ $(read_field Entitlements:application-identifier) == "$TEAM_ID.$id" ]]
  [[ $(read_field Entitlements:com.apple.developer.family-controls) == true ]]
  [[ $(read_field Entitlements:get-task-allow) == false ]]
  if [[ "$target" == Killjoy || "$target" == Monitor ]]; then
    read_field Entitlements:com.apple.security.application-groups | grep -Fq 'group.day.killjoy.ios'
  fi
  if [[ "$target" == Killjoy ]]; then
    read_field Entitlements:com.apple.developer.nfc.readersession.formats | grep -Eq '^[[:space:]]*TAG[[:space:]]*$'
  fi
  uuid=$(read_field UUID)
  cp "$work/profile" "$profiles/$uuid.mobileprovision"
  echo "$profiles/$uuid.mobileprovision" >> "$work/installed"
  args+=("PROFILE_$target=$uuid")
  /usr/libexec/PlistBuddy -c "Add :provisioningProfiles:$id string $uuid" "$options"
}
install_profile Killjoy day.killjoy.ios "$APP_PROFILE"
install_profile Monitor day.killjoy.ios.Monitor "$MONITOR_PROFILE"
install_profile Shield day.killjoy.ios.Shield "$SHIELD_PROFILE"
install_profile Close day.killjoy.ios.Close "$CLOSE_PROFILE"
install_profile Report day.killjoy.ios.Report "$REPORT_PROFILE"
archive="$work/Killjoy.xcarchive"
xcodebuild -project ios/Killjoy.xcodeproj -scheme Killjoy -configuration Release \
  -destination 'generic/platform=iOS' -archivePath "$archive" \
  CODE_SIGN_STYLE=Manual CODE_SIGN_IDENTITY='Apple Distribution' DEVELOPMENT_TEAM="$TEAM_ID" \
  CURRENT_PROJECT_VERSION="$BUILD_NUMBER" "${args[@]}" archive
app="$archive/Products/Applications/Killjoy.app"
for product in "$app" "$app"/PlugIns/{Monitor,Shield,Close,Report}.appex; do
  codesign --verify --strict "$product"
  codesign -d --entitlements - --xml "$product" > "$work/signed.plist"
  [[ $(/usr/libexec/PlistBuddy -c 'Print :com.apple.developer.family-controls' "$work/signed.plist") == true ]]
  if [[ "$product" == "$app" ]]; then
    /usr/libexec/PlistBuddy -c 'Print :com.apple.developer.nfc.readersession.formats' "$work/signed.plist" |
      grep -Eq '^[[:space:]]*TAG[[:space:]]*$'
  fi
done
xcodebuild -exportArchive -archivePath "$archive" -exportPath "$RUNNER_TEMP/export" -exportOptionsPlist "$options"
test -s "$RUNNER_TEMP/export/Killjoy.ipa"
