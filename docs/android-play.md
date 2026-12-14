# Killjoy for Android on Google Play

Killjoy builds in two Android product flavours from one codebase (`android/`):

- **`full`**: direct-install APK (`day.killjoy`), unchanged in behaviour, with location/Wi-Fi place rules, device admin (uninstall protection), and the direct battery-optimisation exemption prompt.
- **`play`**: Google Play App Bundle (`day.killjoy`), trimmed to the permissions needed for core screen-time counting and blocking so the first closed-testing review has a small, clear review surface.

## Policy requirements and how `play` meets them

Where Google's policy is ambiguous for a self-imposed screen-time blocker, the `play` build takes the cautious reading.

| Requirement | Source | Status in `play` build |
| --- | --- | --- |
| **AccessibilityService API** (non-accessibility tools, `isAccessibilityTool`, prominent disclosure & consent, console declaration & video, store listing disclosure, no preventing uninstall/disable) | [Use of AccessibilityService API](https://support.google.com/googleplay/android-developer/answer/10964491) | `android:isAccessibilityTool` is omitted (`false`). `Disclosure.kt` displays a prominent in-app disclosure (what Killjoy reads, why, where it goes, and what it does not read) with explicit **Agree and open settings** and **Decline** actions before launching Accessibility Settings from first-run onboarding, Today, or Settings. Store listing (`design/android/store/listing.md`) discloses Accessibility API use. Service never prevents disabling or uninstalling apps. Console declaration text and demo video are prepared. |
| **User Data — Prominent disclosure & consent** (sensitive data access & privacy policy) | [User Data](https://support.google.com/googleplay/android-developer/answer/10144311) | Privacy policy is published at `https://killjoy.day/privacy` and linked in Settings (`About → Privacy policy`) and before sign-in. Taking the cautious reading, `Usage access` (`PACKAGE_USAGE_STATS`) and `Notification access` (`BIND_NOTIFICATION_LISTENER_SERVICE`) also show an in-app prominent disclosure with explicit **Agree and open settings** and **Decline** actions before opening system settings. |
| **User Data — Data safety** | [Google Play's Data safety section](https://support.google.com/googleplay/android-developer/answer/10787469) | Data safety answers in `design/android/store/listing.md` match `site/public/privacy.html`. Standalone mode sends nothing off the phone. Because ordinary sign-in at `accounts.killjoy.day` keeps a copy of the account's keys encrypted under a service-held key, synced data (email/account ID, installed apps, app interactions, rule/note content, browser domains) is declared as **collected (optional)** and **not shared**, encrypted in transit. |
| **User Data — Account deletion** (in-app path + public web URL) | [App account deletion requirements](https://support.google.com/googleplay/android-developer/answer/13327111) | In-app: `Settings → Account` shows a **Delete account** section linking to `https://accounts.killjoy.day/account`, which deletes email, OAuth identities, passkeys, sessions, connections and saved keys at once. On the web: `https://killjoy.day/delete-account` is readable signed out, names the app, gives those steps, and says how to have the relay's encrypted records deleted (by writing to `privacy@killjoy.day`; there is no self-serve relay deletion yet) and what stays in Cloudflare's restore points for up to 30 days. |
| **Foreground service permissions (`specialUse`)** | [Foreground service and full-screen intent requirements](https://support.google.com/googleplay/android-developer/answer/13392821), [FGS specialUse](https://developer.android.com/develop/background-work/services/fgs/service-types#special-use) | `KilljoyService` declares only `android:foregroundServiceType="specialUse"` in `play` (`FOREGROUND_SERVICE_LOCATION` is removed in `src/play/AndroidManifest.xml` and guarded in code by `BuildCapabilities.location`). The manifest carries `android.app.PROPERTY_SPECIAL_USE_FGS_SUBTYPE`. Console declaration text and demo video are prepared in `design/android/store/listing.md`. |
| **Battery-optimisation exemption (`REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`)** | [Acceptable use cases for whitelisting](https://developer.android.com/training/monitoring-device-state/doze-standby#support_for_other_use_cases), [Device and Network Abuse](https://support.google.com/googleplay/android-developer/answer/9888379) | Screen-time blockers are not on Android's acceptable use-case list for `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`. The `play` build removes the permission (`src/play/AndroidManifest.xml`), sets `BuildCapabilities.directBatteryExemption = false`, and opens the system battery settings page (`Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS`) so the person can set Killjoy to Unrestricted themselves. |
| **Device Admin (`BIND_DEVICE_ADMIN`)** | [Permissions and APIs that Access Sensitive Information](https://support.google.com/googleplay/android-developer/answer/9888170), [Device and Network Abuse](https://support.google.com/googleplay/android-developer/answer/9888379) | `KilljoyDeviceAdmin` receiver is removed in `src/play/AndroidManifest.xml`, and `BuildCapabilities.deviceAdmin = false` hides the "Prevent easy uninstall" onboarding step, Settings row, tamper checks, and `DevicePolicyManager` calls. Screen lock rules still work via `AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN` (Android 9+). |
| **Location & Wi-Fi permissions** (`ACCESS_*_LOCATION`, `FOREGROUND_SERVICE_LOCATION`, `ACCESS_WIFI_STATE`) | [Understanding location in the background permissions](https://support.google.com/googleplay/android-developer/answer/9799150) | All location permissions, `FOREGROUND_SERVICE_LOCATION`, and `ACCESS_WIFI_STATE` are removed in `src/play/AndroidManifest.xml`. `BuildCapabilities.location = false` stops `ContextObserver` from touching `LocationManager` or Wi-Fi SSIDs, reports location unavailable when a rule needs it (so place/Wi-Fi rules fail closed), and replaces permission prompts in Places, Settings, and Rule Editor with plain wording that this build cannot read location or Wi-Fi. |
| **Target API level** | [Target API level requirements](https://support.google.com/googleplay/android-developer/answer/11926878) | `compileSdk = 36` and `targetSdk = 36` (Android 16), meeting the August 31, 2026 requirement for new apps and updates. |
| **16 KB memory page size support** | [Support 16 KB page sizes](https://developer.android.com/guide/practices/page-sizes) | All 64-bit native libraries in the Play AAB (`arm64-v8a` and `x86_64` copies of `libkilljoy_ffi.so` and JNA's `libjnidispatch.so`) are verified to have `0x4000` (16 KB) `LOAD` segment alignment and 16 KB uncompressed zip alignment (AGP 8.13.0). |
| **Package visibility (`QUERY_ALL_PACKAGES`)** | [Broad package visibility (QUERY_ALL_PACKAGES)](https://support.google.com/googleplay/android-developer/answer/10158779) | Not requested. The manifest uses narrow `<queries>` intents (`MAIN`/`LAUNCHER`, `MAIN`/`HOME`, `CustomTabsService`), so no `QUERY_ALL_PACKAGES` declaration is needed. |
| **Interfering with other apps / Malware** | [Device and Network Abuse](https://support.google.com/googleplay/android-developer/answer/9888379), [Malware](https://support.google.com/googleplay/android-developer/answer/9888380) | Policy does not single out self-imposed screen-time blockers, so the cautious reading applies: Killjoy only restricts apps/sites named in rules the user explicitly created, displays a clear block screen stating which rule holds and when it ends, never hides its icon or blocks uninstall, and never sends deceptive UI. `KILL_BACKGROUND_PROCESSES` is a no-op on Android 14+ and only applies on Android 9–13 when a block rule is active. |
| **Personal account closed testing** | [App testing requirements for new personal developer accounts](https://support.google.com/googleplay/android-developer/answer/14151465) | First release uploads to a closed-testing track (minimum 12 opted-in testers continuously for 14 days before applying for production access). |

## What differs between `full` and `play`

The difference is kept in two places:

1. **Manifest overlay:** [`android/app/src/play/AndroidManifest.xml`](../android/app/src/play/AndroidManifest.xml) removes `ACCESS_WIFI_STATE`, `ACCESS_COARSE_LOCATION`, `ACCESS_FINE_LOCATION`, `ACCESS_BACKGROUND_LOCATION`, `FOREGROUND_SERVICE_LOCATION`, `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`, and the `KilljoyDeviceAdmin` receiver, and overrides `KilljoyService`'s `foregroundServiceType` to `specialUse`.
2. **Build capabilities:** [`android/app/src/full/java/day/killjoy/app/BuildCapabilities.kt`](../android/app/src/full/java/day/killjoy/app/BuildCapabilities.kt) vs [`android/app/src/play/java/day/killjoy/app/BuildCapabilities.kt`](../android/app/src/play/java/day/killjoy/app/BuildCapabilities.kt) exposes three compile-time constants (`location`, `deviceAdmin`, `directBatteryExemption`). Only the affected platform classes (`Requirement`, `TamperMonitor`, `Enforcer`, `KilljoyService`, `ContextObserver`) and screens (`Onboarding`, `SettingsScreen`, `PlacesScreen`, `RuleEditor`) check them.

Both flavours share:

- Application ID `day.killjoy`, version `0.2.2` (`versionCode = 4`), `minSdk = 28`, `targetSdk = 36`.
- The Rust core (`libkilljoy_ffi.so`) and UniFFI Kotlin bindings.
- In-app prominent disclosures and consent (`Disclosure.kt`) for Accessibility, Usage access, and Notification access.
- Account deletion links in `Settings → Account`.

## Building and signing

Signing uses Play App Signing (Google holds the app signing key; the existing release key at `~/.config/killjoy/android-signing.properties` or `KILLJOY_ANDROID_SIGNING` signs the upload bundle and direct-install `full` APK).

```sh
# Debug APKs (arm64-v8a + x86_64; pass -Pkilljoy.abis=x86_64 for smaller emulator builds)
scripts/android-build-app.sh :app:assembleFullDebug
scripts/android-build-app.sh :app:assemblePlayDebug

# Unit tests for both flavours
scripts/android-build-app.sh :app:testFullDebugUnitTest :app:testPlayDebugUnitTest

# Direct-install signed release APK (arm64-v8a only)
scripts/android-build-app.sh :app:assembleFullRelease
# Output: android/app/build/outputs/apk/full/release/app-full-release.apk

# Google Play signed release App Bundle (arm64-v8a + x86_64)
scripts/android-build-app.sh :app:bundlePlayRelease
# Output: android/app/build/outputs/bundle/playRelease/app-play-release.aab
```

### Cutting a release

1. Raise `versionCode` and `versionName` in `android/app/build.gradle.kts` and commit.
2. Build both: `scripts/android-build-app.sh :app:assembleFullRelease :app:bundlePlayRelease`.
3. Publish the `full` APK as a GitHub pre-release tagged `android-v<version>` (the asset is named `killjoy-<version>.apk`), with its SHA-256 and the signing certificate's digest in the notes.
4. Run `scripts/submit-play.sh "English release notes"` from the release commit. This stages the signed Play bundle in a temporary GitHub draft and dispatches `release-android.yml` on main. Check the run for the submitted version code.
5. Run `gh workflow run release-android.yml --ref main` with no inputs to read the Alpha track in a disposable edit. Confirm the expected version, then delete the temporary draft with the command printed in step 4. If a submission times out, check the track before retrying.

The `play-closed` GitHub environment supplies `WIF_PROVIDER` and `SERVICE_ACCOUNT`. Google trusts manual dispatches of this workflow on main in this repository. The job needs GitHub contents write access to download draft assets. It verifies the bundle SHA-256 before requesting a short-lived Google token. The signing key stays on the build machine. Play grants this identity app information and test releases for Killjoy only. The workflow targets Alpha and stops if a rollout is in progress.

Releases so far: `0.2.0` (2), on the closed-test track since 9 December 2026; `0.2.1` (3), on GitHub and on the closed-test track since 10 December 2026, carrying the earned-exit fix (an exit that already held no longer shows the block first).

Android `0.2.2` (4) was submitted to closed Alpha on 14 December 2026 with the new account setup.

### Play App Signing note for App Links

Google Play re-signs releases with keys it holds, so `accounts/wrangler.jsonc` lists their certificates beside our release key, and `https://accounts.killjoy.day/.well-known/assetlinks.json` verifies `/app/return` App Links for Play installs. Play Console (Test and release, App integrity, App signing) shows two for `day.killjoy`: the key in use, SHA-256 `7E:13:91:…:A3:46`, and one it calls the previous key, `D0:43:81:…:AD:B5`, which is the one its own Digital Asset Links snippet names. Both are listed. The first closed-test release, `0.2.0 (2)`, was sent for review on 9 December 2026 on track `4698740660329742338`.

## Before submitting

- **Account deletion web page:** use `https://killjoy.day/delete-account` as the Data safety form's deletion URL. Relay records are still deleted by request, not by a button.
- **Demo video:** the recording is served at `https://killjoy.day/media/play-demo.mp4` (`site/public/media/`, re-encoded to 720 px wide); paste that address into the Accessibility API and special-use foreground service declarations.

## Returning removed features to Play in later updates

Re-enabling a feature in `play` means removing its `tools:node="remove"` entry from `src/play/AndroidManifest.xml`, flipping its flag in `src/play/java/day/killjoy/app/BuildCapabilities.kt`, and completing Google Play's extra review steps beforehand:

1. **Location and Places (`location = true`):**
   - Add an in-app prominent disclosure and affirmative consent flow before requesting `ACCESS_FINE_LOCATION` and separately before `ACCESS_BACKGROUND_LOCATION`.
   - Complete the Play Console **Location permissions (background location)** declaration and submit a demo video showing a place rule working in the background.
   - Complete the Play Console **Foreground service (`location`)** declaration alongside `specialUse`.
   - Update **Data safety** to declare device precise location collection (optional, encrypted).
   - Revisit the **Content rating** question *"Does the app share the user's current and precise physical location with other users?"*: a device's latest position is written to the account's shared `state` stream (`docs/protocol.md`, rule model v4), which another person's device on the same account holds keys to even though no screen displays it. Either answer **Yes** or scope location sharing so another person on the account cannot decrypt it.
2. **Uninstall protection (`deviceAdmin = true`):**
   - Verify whether Google Play's current Device and Network Abuse / Malware / Accessibility policies allow `BIND_DEVICE_ADMIN` for self-imposed screen-time apps (Play has historically rejected consumer apps that use Device Admin to block uninstallation outside enterprise MDM or parental-control flows).
   - Add a clear in-app explanation showing how to turn off Device Admin and uninstall Killjoy at any time.
3. **Direct battery-optimisation prompt (`directBatteryExemption = true`):**
   - Only re-add `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` if Google expands Android's acceptable use cases to include screen-time/app-blocking tools; otherwise keep `ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS`.
