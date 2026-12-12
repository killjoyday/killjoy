# Killjoy on iPhone

The first slice is a single scheduled block of 1–50 individual apps, for 15 minutes to three hours. It runs once. The person can start standalone or join an existing account with a pairing code. Use a device with permission to add devices to approve it. Pair before making a standalone commitment or wait for it to end. There is no account creation flow here.

## Build and test

Use an Apple silicon Mac, Xcode with an iOS simulator runtime, XcodeGen and Rust 1.94.0. From the repository root run

```sh
export RUSTUP_TOOLCHAIN=1.94.0
ios/Scripts/bindings.sh simulator
ios/Scripts/simulator.sh
```

The bindings script builds a static archive for the chosen destination and generates Swift and a Clang module from that exact archive. Change destinations by running it again with `device` or `simulator`. The second script generates the Xcode project, chooses an installed iPhone simulator and runs XCTest. Use a clean simulator for onboarding, and move the previous Results.xcresult before another run. The iPhone workflow uploads the test bundle and attached screenshots. Neither the tests nor the screenshot flow requests a pairing code or signs in.

The simulator tests exercise the real Rust node with disposable standalone storage, rule creation, reopening, invalid intervals, redaction and the setup UI. They deliberately leave Screen Time unavailable. A passing run says nothing about Apple authorization, callbacks or actual blocking.

## Validation record

At [5a2df95](https://github.com/killjoyday/killjoy/actions/runs/49013515452) the arm64 simulator archive and generated Swift passed type checking. XCTest passed both node and report tests and the first-run UI test on iPhone 16, iOS 18.5. All five screenshots were inspected. The engine, node and FFI suites passed 458 tests on Linux with no failures or ignored cases. Clippy passed with warnings denied.

The separate unsigned Release job compiles the device-only paths for arm64 iPhone. Even a successful device build cannot verify entitlements or enforcement. The physical checklist below is still outstanding.

## What leaves the phone

- The app uses the same node, account grants, relay, encrypted outbox and rule model as Android. The relay can see connection and envelope metadata. Paired devices can read the generic rule name, interval, device and a random selection reference in the encrypted rule. Another device cannot match it. A disconnected change queues normally. Sync depends on iOS giving the app runtime. Open Killjoy again to catch up.
- FamilyActivityPicker gives the app opaque application tokens. Only the app and monitor share their protected, backup-excluded schedule file. The monitor sees a fixed interval and a clock anchor. It never opens the node. The app keeps keys in device-only Keychain items and the node database in private Application Support. The last selection remains locally until the next block replaces it.
- No app names, tokens, thresholds or usage observations go into the node. There is no reporting extension. The app advertises no general foreground blocking or observation capability. Other devices’ rules, website and category shields, shared usage limits, exits and device-wide restrictions are outside this slice. A paired iPhone can still affect how other devices treat missing reports.
- Diagnostics start off and are generated on screen from four booleans. Sharing takes a separate explicit action. There is no diagnostic endpoint or stored log.

## Enforcement

The node creates a device-scoped `Matcher::Local` block with `Condition::Between`, no exit and retirement barred until its end. The monitor runs the engine’s same interval function from a monotonic anchor. Local selection commits are independent of relay acknowledgement. A registration failure prevents committing the rule. If registration succeeded but the node write failed, the local commitment remains and the status page flags it. The app also reapplies state on foreground and periodically while visible. Reopening refreshes the clock anchor after a reboot or a relay correction. A stale callback cannot clear another interval’s store. Corrupt state leaves existing settings alone. A missing token file cannot recreate a lost shield.

Apple’s [minimum schedule](https://developer.apple.com/documentation/deviceactivity/deviceactivitycenter/monitoringerror/intervaltooshort) is 15 minutes. [End callbacks](https://developer.apple.com/documentation/deviceactivity/deviceactivitymonitor/intervaldidend%28for%3A%29) depend on device use. This is not a precise alarm. A delayed callback, time-zone change or clock jump can leave enforcement late or extended until the app reopens. Individual authorization permits revocation and app deletion. The status describes the rule and registration, not proof that iOS displayed a shield.

## Owner preparation

Register explicit App IDs with these proposed identifiers. Request Family Controls distribution for **each** in [Apple’s entitlement process](https://developer.apple.com/documentation/familycontrols/requesting-the-family-controls-entitlement). Enable App Groups only for the two indicated targets and associate `group.day.killjoy.ios`. Regenerate separate distribution profiles after approval.

| Target | Identifier | App Group | Purpose |
| --- | --- | --- | --- |
| Killjoy | day.killjoy.ios | Yes | Individual consent and local app selection |
| Monitor | day.killjoy.ios.Monitor | Yes | Apply and remove shields at scheduled boundaries |
| Shield | day.killjoy.ios.Shield | No | Explain the block without reading application identity |
| Close | day.killjoy.ios.Close | No | Close the shielded app without granting access |

Suggested application wording

> Killjoy lets an individual voluntarily schedule time away from apps on their own iPhone. The person requests Screen Time access, picks individual apps using Apple’s picker and confirms one start time and duration. Device Activity wakes our monitor to apply or remove Managed Settings shields. The configuration extension explains the restriction and the action extension closes the app. No child or family supervision is involved. Opaque selections stay on the device. We do not monitor usage or send app identities to other devices. Optional pairing syncs an encrypted, device-scoped commitment with a random reference, never Apple tokens. The person can revoke access in Settings.

Before distribution, review the archive privacy report and App Store privacy answers, encryption/export compliance, policy URL, app record, identifiers and device evidence. No registration or submission is automated. For development use an authorized team and development profiles on a physical phone.

The distribution workflow is manual, restricted to main and disabled unless the repository variable `IOS_SIGNING_ENABLED` is `true`. Configure protected environments `ios-signing` and `ios-testflight` with required owner review and main-only deployment rules **before enabling**. Set `IOS_TEAM_ID` and provide the following environment secrets separately for each enabled environment.

- `IOS_DISTRIBUTION_P12_BASE64`, `IOS_DISTRIBUTION_PASSWORD` and base64-encoded App Store profiles `IOS_APP_PROFILE`, `IOS_MONITOR_PROFILE`, `IOS_SHIELD_PROFILE`, `IOS_CLOSE_PROFILE`.
- Only for TestFlight, add `ASC_KEY_ID`, `ASC_ISSUER_ID` and `ASC_PRIVATE_KEY_BASE64` for an App Store Connect team API key scoped to upload. The additional repository switch `IOS_TESTFLIGHT_ENABLED` must be `true`.

Use a fresh positive build number. The default archive option signs, checks the embedded entitlements and exports on a disposable runner. It does not upload the IPA anywhere. The explicit TestFlight option repeats that process and uploads for processing. It does not distribute to testers, submit for review or release. Neither path has been run.

## Physical iPhone acceptance checklist — outstanding

1. Deny individual access and confirm the app reports it without claiming enforcement. Grant access. Select two apps, cancel a picker edit and reject category-only and web-only choices.
2. Schedule a 15-minute block a few minutes ahead. Check both apps and an unselected control before, during and after. Confirm the shield and Close action. Repeat offline with Killjoy backgrounded, then terminated. Record actual callback and first-use timing.
3. Check a reboot, screen lock, a time-zone change, revoked authorization and missing monitoring. Verify foreground recovery and a second interval after expiry. Check an old callback cannot release the next block.
4. Pair to a test account, check the other device can see only a device-local reference and stays unrestricted. Schedule offline, reconnect and check convergence. Test cancellation, expiry and revocation. Check the opt-in report and cancel the share sheet.
5. Record iOS version, device, commit, results and cleanup. Do not attach codes, identities, selected apps, tokens, private database files or keys.
