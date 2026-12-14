# Killjoy for Mac

## Electron interface

Electron owns the Killjoy.app window, tray and sign-in callbacks. Keep the shared
loopback sign-in flow. The platform helper handles no URLs. Stage these siblings
outside asar in `Killjoy.app/Contents/Resources/bin/` with executable permissions:

- `killjoy` and `killjoyd` (the shared CLI and daemon)
- `killjoy-macos` (native observer, enforcer and login agent controller)

Run `packaging/macos/stage.sh DESTINATION` on macOS before Electron packaging.
Use the resulting directory as the source of extraResources targeting `bin`.
Use `killjoy-macos permissions` to review setup. On first start the helper asks
for consent before installing anything. Cancellation returns nonzero.
Run `killjoy-macos status` for JSON with booleans `installed`, `loaded`,
`running` and `current`. Offer **Start at login** after explaining that Killjoy
records the app in front and idle time and can hide blocked apps even when
the window is closed. On consent run `killjoy-macos start` from the final
installed app, also on update if already installed and outdated. Use
`killjoy-macos remove` to stop and unregister it, preserving data. Surface
errors and offer System Settings → General → Login Items if startup is disabled.
Don't start a second daemon or stop the agent on window close.

Use the default socket `~/Library/Application Support/Killjoy/run/killjoy.sock`
or the bundled CLI (including `killjoy open --print` for loopback discovery).
Check daemon status for platform `macos`, observation `foreground` and `idle`,
and enforcement `block`. No Accessibility, Screen Recording, Automation or
Input Monitoring prompt is needed. Don't request those grants. A missing signal
means unavailable. Check again after login or an app switch.

## Local build

Use a Mac with the Xcode command line tools, Rust 1.94, Node 24 and pnpm 11.
Build on the destination architecture. These commands assume the shared
Electron sources are in the checkout. The native tools can also be staged
on their own with `PROFILE=debug packaging/macos/stage.sh "$PWD/native"`.

```sh
pnpm --dir web install --frozen-lockfile
pnpm --dir web build
npm ci --prefix desktop
packaging/macos/stage.sh desktop/native
packaging/macos/package.sh
```

This creates a local ad-hoc signed app in `desktop/dist/mac-arm64` on Apple
silicon or `desktop/dist/mac` on Intel. Copy it to Applications before enabling
login. The helper rejects mounted images and translocated app paths. It writes
`~/Library/LaunchAgents/day.killjoy.killjoyd.plist` with absolute argument
paths and loads the job in the current user's Aqua session. The daemon chooses
a free loopback port. Removing startup unloads that job and removes its plist.
Re-run start after moving the app. Stop and restart the agent when replacing a
running build in place. The node data defaults to
`~/Library/Application Support/Killjoy/data`. Existing environment and
command line overrides still apply. Use the same socket override in the CLI
and daemon.

## What a rule does

AppKit sends activation changes and a one-second heartbeat. The node uses the
bundle identifier exactly as reported, for example `com.apple.TextEdit`. No
window titles or input events are collected. Rust marks 60 seconds without
input as idle. If the system stops reporting idle time, time in front counts
again. If the helper exits or stalls for five seconds, the service drops stale
observations and retries while keeping the local API available.

For an app block the helper checks the bundle and process in front again,
requests [Hide](https://developer.apple.com/documentation/appkit/nsrunningapplication/hide%28%29)
and verifies the result. The app can be brought back from the Dock. Each
return gives the node a fresh decision. Ending the rule leaves the app available
without stealing focus. Even `close: true` preserves unsaved work and records
that the app was hidden. A request that fails or cannot be confirmed produces
an unenforced receipt. This is a user-session block. Someone who stops the
agent can stop enforcement.

There is no device lockout, screen control, prompt, notification control,
network filter, native media detection, lock signal, title matching or
per-tab enforcement here. A browser app block hides the entire browser.
No Linux guard runs on the Mac. Dry runs observe without advertising enforcement.

## Distribution checklist

The local builder disables notarisation and uses no Apple account. Its output
is for testing. For a separately authorised distribution build:

1. Set a Developer ID Application identity in a separate builder configuration,
   enable hardened runtime and require signing. Use Electron's JIT entitlement
   for the Electron processes that need it. Leave the CLI, daemon and platform
   helper without JIT entitlements. Sign nested code first and the outer app
   last, with secure timestamps. Never change files inside the signed app.
2. Run `packaging/macos/verify-distribution.sh path/to/Killjoy.app`. It checks
   the bundle, native signatures, common team, runtime and timestamps. It must
   reject the local ad-hoc build.
3. Follow [Apple’s notarisation instructions](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)
   and [Electron’s signing guide](https://www.electronjs.org/docs/latest/tutorial/code-signing)
   on a release machine. After acceptance and stapling, run the same verification
   with `--stapled` and check a quarantined copy on a clean Mac. No CI step
   submits, publishes or uses a Developer ID.

## Verification

The Mac workflow runs Rust tests, launches the generated agent with a temporary
label and home, then drives a standalone daemon through its CLI. A disposable
AppKit window exercises observation, a block, its receipt and retirement.
The Electron check uses an already-running node. It does not approve a login
prompt. While the branches are separate, the feature branch tests the pinned
Electron revision in the workflow. A combined checkout uses its own sources.

Still check the consent and cancellation dialogs, disabling and re-enabling
Login Items, a real logout and reboot, fast user switching, sleep, full-screen
Spaces, unsaved documents, app replacement and Gatekeeper on hardware.
