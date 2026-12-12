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
