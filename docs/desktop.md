# Killjoy on your computer

The Windows and Linux betas are unsigned. Each includes the app, background service and command line tools. No terminal or account is required.

| Computer | Download |
| --- | --- |
| Windows x64 | [Killjoy Setup](https://killjoy.day/download/windows) |
| Ubuntu or Debian x86-64 | [Debian package](https://killjoy.day/download/deb) |
| Fedora x86-64 | [RPM package](https://killjoy.day/download/rpm) |
| Other Linux x86-64 | [AppImage](https://killjoy.day/download/linux) |

## Install and try one block

- On Windows open **Killjoy Setup** in your usual desktop session. The installer adds Killjoy to Start for your user. The unsigned preview may trigger a Windows warning. If your organisation requires signed software, wait for a signed build.
- On Linux open the **.deb** or **.rpm** in your software installer and launch Killjoy from Applications. Alternatively, keep the **AppImage** in a permanent folder, allow it to run in file properties and double-click it. If your desktop can’t mount AppImages, use the package for your system.
- On Mac move **Killjoy.app** to Applications before opening it. The native helper handles login and permissions.

Choose **Start at login and choose an app**. Killjoy records the foreground app and idle time. You can use it on this computer without an account. If you already run a Killjoy service, the window connects to it directly. Open **Setup** to follow the same steps.

1. Open an app you can safely put away. Spend a few seconds in it and come back to Killjoy.
2. Select it under **App on this computer**. For a first try leave **End immediately** selected. The other choices keep the block in force for a further ten minutes or a day **after** you ask to remove it.
3. Save your work and choose **Block app now**. Check the rule receipt, then open the app again. Linux asks its windows to close, Windows minimises them and Mac hides the app. To block a site without blocking its whole browser, use the browser extension.
4. To end the test, open the rule under **Rules**, choose **Remove** and confirm. **Today** shows usage and current restrictions. For a daily limit or schedule choose **New rule**.

**Account** opens sign-in in your browser. **Devices** is where you pair with an existing device. Check the account and the device name before approving a join. The quick block names this computer explicitly. It doesn't become a block on every device you pair.

Close the window to leave Killjoy in the tray. Open it again from the tray or the application launcher. Quitting the window leaves the service running. Ctrl+1 through Ctrl+5 open Today, Rules, History, Devices and Setup respectively. Use Command on Mac. The View menu controls zoom. Press Alt to show the menu on Windows or Linux.

## If something isn’t working

- **App blocking unavailable.** Switch between two apps in the signed-in desktop. On GNOME Wayland choose **Enable GNOME extension** in Setup. This copies the bundled extension into your user profile if absent. Sign out and back in if necessary, then enable **Killjoy Screen Time Bridge** in Extensions. On Mac review Login Items in System Settings. A remote shell or Windows session 0 cannot see your foreground app.
- **The service isn’t answering.** Keep the window open while it reconnects. Check that the app is still installed where you left it and that your user can write to its data directory. If you installed a separate service, check its dashboard is enabled. Killjoy won't start a second node to replace a responding service. Reinstalling the application repairs missing files. Keep the data directory intact.
- **A save was interrupted.** Check Rules before trying again. A lost reply doesn’t tell you whether the change was saved.
- **No tray icon.** Some desktops hide tray icons. Launch Killjoy again to show the existing window.

## Upgrade and remove

The Windows and Linux apps check for updates after launch and daily while running. The tray menu also has **Check for updates**. Killjoy downloads the matching installer automatically and asks before installing. Choose **Later** to keep working. Ubuntu, Debian and Fedora packages open in your software installer for confirmation.

To update manually, install a newer build over the old one. For an AppImage, replace the file in place and open it once. Sign out and back in for the new service binary. The existing service continues enforcing during the update. An independently installed service needs its own update.

Removing the app can interrupt enforcement on this device. It doesn’t retire rules, remove a device from an account or cancel guard restrictions. First remove your blocks in Rules, wait for retirement and any required approvals, then use **Setup → Remove from login**. If you are leaving an account, check the effect on shared limits with the other devices. Quit the window and uninstall from Windows Installed apps or your Linux software manager, or delete the AppImage. Sign out to finish stopping the Windows or Linux service. A separately managed service or Linux guard stays installed. If you enabled the GNOME extension, you can remove it in Extensions.

The device store is kept under the user's data directory (`~/.local/share/killjoy` by default on Linux, `%LOCALAPPDATA%\Killjoy` on Windows). Reinstalling reuses it. Never delete it to troubleshoot an install.

## Desktop integration, version 1

The shared shell lives in `desktop/` (npm, Electron, electron-builder, main entry
`main.cjs`, product Killjoy, app id `day.killjoy.app`). Build `web/` with
`pnpm install --frozen-lockfile && pnpm build` before compiling the native service.
The service embeds the dashboard. All three systems use the same screens and
the Rust node owns the store, pairing, time and rule decisions.

### Mac packaging contract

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

The native helper also supplies `status` (JSON with `installed`, `loaded`, `running` and `current`) and `remove` (unregister without deleting data). The shell calls `start` after consent or to refresh an outdated agent. See the Mac packaging directory for native build instructions when working in a combined checkout.

### Build and check

Build the web dashboard first. Compile the two native binaries for the target system and stage them in an empty `desktop/native/`. On Linux, from the repository root:

```sh
(cd web && pnpm install --frozen-lockfile && pnpm build)
rcargo --pull killjoyd --pull killjoy build -p killjoyd -p killjoy-cli
mkdir -p desktop/native
cp target/debug/killjoyd target/debug/killjoy desktop/native/
(cd desktop && npm ci && npm test && npm run package -- --linux)
```

The Linux packaging host needs the Debian and RPM tools and libcrypt.so.1 for fpm. To build just the portable image, use `npm run package -- --linux AppImage`. The Windows job in `.github/workflows/desktop.yml` stages the Windows executables and builds NSIS. These checks use debug Rust binaries. They never publish. The installed test in `desktop/test/installed.cjs` needs a disposable desktop and profile. Windows runs only on the hosted runner.

The shell serves the bundled dashboard from `killjoy://desktop/`. Only the main process reads the CLI's loopback URL. It checks the device identity, forwards /v1 requests without following redirects or replaying writes, and supplies the loopback return address for browser sign-in. The renderer has no Node access. The native service still embeds a browser dashboard for `killjoy open`.

Windows uses the current user's Run entry and Linux uses XDG autostart. Both launch the window hidden with `--background`. A separate executable copy on Windows and AppImage keeps an open daemon independent of installer replacement or an unmounted image. The shell reconnects via the CLI after a dropped watch stream. If the owner quits the shell completely, restart supervision resumes on reopening or at next login. This is a per-user app, with no protection against an administrator or a user who kills both processes.
