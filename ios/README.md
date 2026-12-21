# Killjoy on iPhone

Start standalone, pair by code, or sign in or create an account through the browser. Finish joining before scheduling standalone commitments. From Account access you can inspect pairing codes, link devices, grant limited app or agent access, remove access, review other rules, decide proposals and answer unlock requests where permitted.

Choose 1–50 apps, categories or websites in total. A fixed block lasts 15 minutes to 23 hours. A usage allowance counts the combined selection from the chosen start until midnight, then from midnight on subsequent days. It does not include time before the first window. Browser coverage depends on Screen Time support. The usage screen shows seven days of Screen Time totals.

Choose once, daily, Monday–Friday or any combination of weekdays. A dated series covers up to 14 calendar days inclusive. Alternatively, select **Repeat until retired** for a single ongoing registration in the displayed time zone. An ongoing daily allowance begins on the first full day, no earlier than tomorrow. There are 18 slots across all selections. Dated occurrences take one each. Each slot has its own shield store so overlapping blocks end independently.

## Ways through and removal

- A scheduled block can offer a pass, a wait, a scan of a MIFARE or ISO 15693 tag, or approval from another person, app or agent. Choose the opening duration and daily cap before committing. Each dated occurrence is a separate rule. The default is no exception. A tag must have a stable identifier. It can be copied and only adds friction.
- Open Killjoy to use a way through or collect a wait or approval. The node checks eligibility and accounts for each use. Sync may be required. The app only opens the selection after registering another callback to reapply its shield. If registration fails the use can still count. Screen Time callbacks can arrive late, including the one ending a temporary opening.
- A dated usage limit can award a single bonus. Choose activities outside the limited group. Screen Time tracks the original allowance, earning goal and maximum allowance independently. The goal opens the extra minutes automatically. The maximum closes them even if events arrive out of order. This is local Screen Time credit, independent of the account’s usage ledger.
- Fixed blocks cannot retire early. Ongoing iPhone rules have a 24-hour removal delay. The node handles retirement and cancellation for published rules. A private allowance or a commitment that never reached the node uses a local elapsed-time deadline. Reopen Killjoy after the delay. A missing rule or a failed sync is insufficient evidence of retirement.

## Link a schedule from another device

Under **Devices, apps and rules**, choose **Link to this iPhone**, review the source rule and pick local targets. Only a single plain blocking schedule lasting 15 minutes through 23 hours is eligible. Device-relative schedules use the iPhone zone at linking. The original rule controls retirement. The iPhone mirrors its hours on the selected items, independent of any overlapping allows. A new or replacement rule requires a new selection. The app never infers Apple tokens from package names.

The usage screen shows account totals reported by other devices separately from Apple’s local report. Screen Time observations do not feed shared budgets. General foreground monitoring, blocking a feature inside a third-party app, uninstall protection and continuous background sync remain unavailable.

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

- The app uses the same node, account grants, relay, encrypted outbox and rule model as Android. The relay can see connection and envelope metadata. Paired devices can read the generic rule name, schedule, device, configured way through (including a chosen NFC tag ID) and a random selection reference in the encrypted rule. Another device cannot match it. A disconnected change queues normally. Sync depends on iOS giving the app runtime. Open Killjoy again to catch up.
- FamilyActivityPicker gives the app opaque app, category and web domain tokens. Only the app and monitor share their protected, backup-excluded schedule file. The monitor sees dated windows, clock anchors, allowances and threshold flags. It never opens the node. The app keeps keys in device-only Keychain items and the node database in private Application Support. Expired selections are pruned on the next successful registration.
- No app names, tokens, thresholds or usage observations go into the node. A separate sandboxed report extension draws the weekly totals without access to the app group or node. The app advertises no general foreground blocking or observation capability. A paired iPhone can still affect how other devices treat missing reports.
- Diagnostics start off and are generated on screen from four booleans. Sharing takes a separate explicit action. There is no diagnostic endpoint or stored log.

## Enforcement

For each fixed block the node creates a device-scoped `Matcher::Local` block with `Condition::Between` and retirement barred until its end. Ongoing blocks combine a first start with the engine’s weekday schedule. The monitor runs the engine’s same interval function from a monotonic anchor. Local selection commits are independent of relay acknowledgement. A registration failure prevents committing the rule. If registration succeeded but the node write failed, the local commitment remains and the status page flags it. The app also reapplies state on foreground and periodically while visible. Reopening refreshes the clock anchor after a reboot or a relay correction. A stale callback cannot clear another registration’s store. Repeating limits associate threshold events with the anchored day at delivery, so a late event around midnight can restrict the following day. Corrupt state leaves existing settings alone. A missing token file cannot recreate a lost shield.

For usage limits, the Rust node prepares the clock anchor but rejects publishing the window as a block. Screen Time sends a threshold event. The monitor persists the reached flag under the same file lock used by the app and shields that selection until the window ends. A missing registration may lose usage. Restoring it cannot reconstruct that usage. The report extension is independent of enforcement.

Apple’s [minimum schedule](https://developer.apple.com/documentation/deviceactivity/deviceactivitycenter/monitoringerror/intervaltooshort) is 15 minutes. [End callbacks](https://developer.apple.com/documentation/deviceactivity/deviceactivitymonitor/intervaldidend%28for%3A%29) depend on device use. This is not a precise alarm. A delayed callback, time-zone change or clock jump can leave enforcement late or extended until the app reopens. Individual authorization permits revocation and app deletion. The status describes the rule and registration, not proof that iOS displayed a shield.

## Owner preparation

Register explicit App IDs with these proposed identifiers. Request Family Controls distribution for **each** in [Apple’s entitlement process](https://developer.apple.com/documentation/familycontrols/requesting-the-family-controls-entitlement). Enable App Groups only for the two indicated targets and associate `group.day.killjoy.ios`. Enable NFC Tag Reading for the main app only. Regenerate separate distribution profiles after approval.

| Target | Identifier | App Group | Purpose |
| --- | --- | --- | --- |
| Killjoy | day.killjoy.ios | Yes | Individual consent and local app selection |
| Monitor | day.killjoy.ios.Monitor | Yes | Apply and remove shields at scheduled boundaries |
| Shield | day.killjoy.ios.Shield | No | Explain the block without reading application identity |
| Close | day.killjoy.ios.Close | No | Close the shielded app or site without granting access |
| Report | day.killjoy.ios.Report | No | Render local usage totals |

### Family Controls distribution request drafts

For each identifier, check **Capability Requests** in [Certificates, Identifiers & Profiles](https://developer.apple.com/account/resources/identifiers/list). Check for an existing approval or pending request before submitting. Use the shared purpose and the relevant target description below. These drafts do not establish registration or approval.

**Shared purpose**

Killjoy helps people manage their own screen time. Each person authorizes individual Screen Time access on their iPhone and uses Apple’s picker to choose apps, categories or websites. They set a schedule or usage allowance and can configure limited exceptions. They can revoke authorization in Settings. Killjoy does not supervise children or manage other people’s devices.

**Target descriptions**

- **Killjoy** requests individual authorization, presents the system picker, schedules Device Activity monitoring and displays the local report. A person can choose to link an account schedule to items they select on this iPhone.
- **Monitor** receives interval and usage threshold callbacks. It reads the selection and schedule from the shared App Group and applies or clears Managed Settings shields. This lets a rule take effect while the main app is closed.
- **Shield** provides a consistent explanation for a blocked app, category or website. It directs the person to open Killjoy for rule details. It does not display or store the identity of the shielded item.
- **Close** handles the Close button for shielded apps, categories and websites. It returns the system close action. It cannot grant extra time or change a rule.
- **Report** displays daily activity durations for the past seven days. It aggregates Screen Time data inside the report extension and renders the results there. It has no shared App Group.

**Data handling**

Apple selection tokens and iPhone usage thresholds remain on the device. The main app and Monitor share local rule state through an App Group. The report extension does not export activity totals. Optional encrypted account sync can include schedules, random selection references, exception settings such as a chosen NFC tag identifier, and unlock requests and decisions. It excludes Apple selection tokens and iPhone Screen Time usage.

Before distribution, review the archive privacy report and App Store privacy answers, encryption/export compliance, policy URL, app record, identifiers and device evidence. No registration or submission is automated. For development use an authorized team and development profiles on a physical phone.

The distribution workflow is manual, restricted to main and disabled unless the repository variable `IOS_SIGNING_ENABLED` is `true`. Configure protected environments `ios-signing` and `ios-testflight` with required owner review and main-only deployment rules **before enabling**. Set `IOS_TEAM_ID` and provide the following environment secrets separately for each enabled environment.

- `IOS_DISTRIBUTION_P12_BASE64`, `IOS_DISTRIBUTION_PASSWORD` and base64-encoded App Store profiles `IOS_APP_PROFILE`, `IOS_MONITOR_PROFILE`, `IOS_SHIELD_PROFILE`, `IOS_CLOSE_PROFILE`, `IOS_REPORT_PROFILE`.
- Only for TestFlight, add `ASC_KEY_ID`, `ASC_ISSUER_ID` and `ASC_PRIVATE_KEY_BASE64` for an App Store Connect team API key scoped to upload. The additional repository switch `IOS_TESTFLIGHT_ENABLED` must be `true`.

Use a fresh positive build number. The default archive option signs, checks the embedded entitlements and exports on a disposable runner. It does not upload the IPA anywhere. The explicit TestFlight option repeats that process and uploads for processing. It does not distribute to testers, submit for review or release. Neither path has been run.

## Physical iPhone acceptance checklist — outstanding

1. Deny individual access and confirm the app reports it without claiming enforcement. Grant access. Select two apps, cancel a picker edit and test category-only and website-only choices.
2. Schedule a 15-minute block a few minutes ahead. Check both apps and an unselected control before, during and after. Confirm the shield and Close action. Repeat offline with Killjoy backgrounded, then terminated. Record actual callback and first-use timing.
3. Check a reboot, screen lock, a time-zone change, revoked authorization and missing monitoring. Verify foreground recovery and a second interval after expiry. Check an old callback cannot release the next block.
4. Pair to a test account, check the other device can see only a device-local reference and stays unrestricted. Schedule offline, reconnect and check convergence. Test cancellation, expiry and revocation. Check the opt-in report and cancel the share sheet.
5. Overlap two selections sharing one app. Confirm the first end only releases its exclusive apps. Check weekday skips and the final date. Trigger an allowance after terminating the app, reopen it, verify persistence and check midnight reset. Compare the weekly report with Settings.
6. With disposable accounts check browser code matching, cancellation, account creation, sign-in, device approval, limited app grants and expiry, revocation and both unlock decisions. Check that no usage window becomes a synced all-day block.
7. Exercise a pass, a wait, an approved and a refused request, a matching and a wrong NFC tag and the daily cap. Terminate Killjoy during a lift and measure when blocking resumes. Check the earned bonus before and after exhausting the base allowance and at the maximum.
8. Check an ongoing overnight Friday schedule into Saturday, a midnight allowance reset, delayed retirement and cancellation, linking from another device and retirement after reconnecting. Verify complex rules have no link action.
9. Record iOS version, device, commit, results and cleanup. Do not attach codes, identities, selected apps, tokens, private database files or keys.
