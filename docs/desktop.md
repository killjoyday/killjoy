# Killjoy desktop integration, version 1

The shared shell lives in `desktop/` (npm, Electron, electron-builder, main entry
`main.cjs`, product Killjoy, app id `day.killjoy.app`). Build `web/` with
`pnpm install --frozen-lockfile && pnpm build` before compiling the native service.
The service embeds the dashboard. All three systems use the same screens and
the Rust node owns the store, pairing, time and rule decisions.

## Boundary with apple/macos

Run `npm ci` in `desktop/`. A Mac packager can invoke `npx electron-builder --mac --dir --publish never`
with its own Mac configuration. Stage executable files in `desktop/native/` before
packaging. The shared extraResources mapping copies that directory to
`process.resourcesPath/bin/` (Contents/Resources/bin on Mac), outside the asar.
Include `killjoy` and `killjoyd` (Windows uses `killjoy.exe` and
`killjoy-windows-service.exe`). The macOS branch owns signing, login registration,
service lifetime, permissions and any helpers. For launch-on-demand include
an executable `bin/killjoy-macos` supporting `start` (idempotently register/start
the user's service) and `permissions` (user gesture to open native setup).
Without it the shell expects a separately managed login service. No arguments
contain secrets. Exit zero on success. Errors are shown generically.

The shell probes `bin/killjoy --json status` over the default local transport
before starting anything. `bin/killjoy open --print` must return the existing
loopback URL on stdout, http://127.0.0.1:PORT/?token=TOKEN. Never log it.
The dashboard uses /v1 and hash routes. Report foreground observation and
block enforcement through Status.capabilities. The shell must leave a running
service alone on window close and quit, and never erase device or guard state.
