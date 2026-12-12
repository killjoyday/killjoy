# Killjoy on Linux

On a Linux desktop Killjoy is two user programs, plus an optional root-owned guard:

- **`killjoyd`**, the service: the device node (`docs/node.md`) on the Linux platform (`crates/killjoy-linux`), serving the local API (`docs/local-api.md`) on a Unix socket and the web dashboard on `127.0.0.1:47310`.
- **`killjoy`**, the command: a client of that socket, the MCP server for agents (`killjoy mcp`), `killjoy service` for running `killjoyd` under systemd, and `killjoy guard` for managing `killjoy-guard`.
- **`killjoy-guard`** (optional, `docs/linux-guard.md`): a small root service that holds network blocks, lock-outs and slow-network restrictions per user even when `killjoyd` is stopped or killed, and records tampering.

## Install

For the graphical installer, see [Killjoy on your computer](desktop.md). The following steps are for a separate development service. Build the web dashboard first (so `killjoyd` embeds it), then build both binaries and put them on your `PATH`:

```sh
(cd web && pnpm install --frozen-lockfile && pnpm build)
cargo build --release -p killjoyd -p killjoy-cli
install -m 755 target/release/killjoyd target/release/killjoy ~/.local/bin/
```

Then run the service under systemd (below) or by hand (`killjoyd`, from a terminal in your desktop session).

### GNOME on Wayland extension

GNOME Shell does not expose focused windows or window closing to ordinary Wayland clients. Install and enable the bundled extension (`packaging/gnome-shell/killjoy@killjoy.day`):

```sh
mkdir -p ~/.local/share/gnome-shell/extensions/killjoy@killjoy.day
cp packaging/gnome-shell/killjoy@killjoy.day/* ~/.local/share/gnome-shell/extensions/killjoy@killjoy.day/
# Log out and back in (or restart GNOME Shell) if GNOME has not seen the new directory yet, then:
gnome-extensions enable killjoy@killjoy.day
```

Packagers can install `packaging/gnome-shell/killjoy@killjoy.day/` to `/usr/share/gnome-shell/extensions/killjoy@killjoy.day/`.

If the extension is missing or disabled, Killjoy does not fake capabilities: it omits `foreground`, `block`, `lock_out`, and `grayscale` from `capabilities`, emits a machine-readable `CapabilityGap` (`gnome_extension_not_installed` or `gnome_extension_disabled`), records blocked rules as `unenforced`, and automatically reconnects as soon as the extension is enabled.

### KDE Plasma (Wayland and X11)

No manual install is required on KDE Plasma. `killjoyd` embeds its small KWin scripts (`crates/killjoy-linux/assets/kwin/`) and loads them dynamically over KWin's session D-Bus scripting interface (`org.kde.KWin /Scripting`), automatically reloading them if KWin restarts.

## Running

`killjoyd` runs until it gets SIGTERM or SIGINT. It then flushes the usage it was tracking and the events waiting to go to the relay, removes its socket, and exits 0.

On start it:

1. Works out its settings (next section) and takes a lock on its data directory. A second `killjoyd` on the same data directory, or on a socket another one answers on, refuses to start.
2. Finds the desktop from the process environment, `systemctl --user show-environment`, and live runtime sockets under `$XDG_RUNTIME_DIR` (Hyprland, wlroots, KDE Plasma Wayland/X11, GNOME Wayland, or X11). When run by hand with no graphical session, it exits with an error. When started under systemd (`INVOCATION_ID` set) before the compositor has exported its environment, it waits cleanly (still answering SIGTERM/SIGINT immediately) until the graphical session appears.
3. Opens the node and serves the API. Every backend recovers automatically if the compositor or display server starts late or restarts (including Hyprland restarting with a new `HYPRLAND_INSTANCE_SIGNATURE`, X11/wlroots socket disconnects, KWin restarting on D-Bus, and the GNOME extension being toggled or GNOME Shell restarting).

A new service is standalone: it records usage and enforces its own rules without an account. To sync devices, create an account on one (`killjoy account create --relay … --signup-token … --device-name …`) and pair the others (`killjoy pair start` on the new one, `killjoy pair accept <code>` on one already on the account).

Logs go to stderr, which the journal collects under systemd. By default only warnings and errors are logged. `-v` adds what is enforced and relay connection changes, `-vv` adds everything, and `KILLJOY_LOG` takes a `tracing` filter such as `killjoy_node=debug`.

## Configuration

Each setting comes from the first of: a command-line flag, an environment variable, the config file, the default.

| Flag | Environment | File key | Default |
|---|---|---|---|
| `--config PATH` | `KILLJOY_CONFIG` | | `$XDG_CONFIG_HOME/killjoy/config.toml` (`~/.config/killjoy/config.toml`) |
| `--data-dir DIR` | `KILLJOY_DATA_DIR` | `data_dir` | `$XDG_DATA_HOME/killjoy` (`~/.local/share/killjoy`) |
| `--socket PATH` | `KILLJOY_SOCKET` | `socket` | `$XDG_RUNTIME_DIR/killjoy/killjoy.sock` |
| `--device-name NAME` | `KILLJOY_DEVICE_NAME` | `device_name` | the host name |
| `--zone ZONE` | `KILLJOY_ZONE` | `zone` | the system zone (`TZ`, then `/etc/localtime`) |
| `--dry-run` | `KILLJOY_DRY_RUN` | `dry_run` | off |
| `--dashboard-port PORT` | `KILLJOY_DASHBOARD_PORT` | `dashboard_port` | `47310` (`0` picks a free port) |
| `--no-dashboard` | `KILLJOY_NO_DASHBOARD` | `dashboard = false` | dashboard enabled |
| `--guard-socket PATH` | `KILLJOY_GUARD_SOCKET` | `guard_socket` | `/run/killjoy-guard/guard.sock` if it exists at startup, otherwise disabled |
| `--no-guard` | `KILLJOY_NO_GUARD` | `guard = false` | auto-detect `/run/killjoy-guard/guard.sock` |

The config file is optional; a file named with `--config` must exist. Unknown keys are an error. For example:

```toml
device_name = "desk"
zone = "Europe/London"
# Observe and log what would be enforced, without enforcing it.
dry_run = true
```

`killjoy` finds the socket the same way: `--socket`, then `KILLJOY_SOCKET`, then `$XDG_RUNTIME_DIR/killjoy/killjoy.sock`. If you move the service's socket, set `KILLJOY_SOCKET` for `killjoy` too.

The loopback web dashboard is secondary: if its port is already in use on `127.0.0.1`, `killjoyd` logs a warning, clears any stale `loopback-address` file, and keeps running and enforcing over the Unix socket. Use `killjoy open` to open the dashboard signed in with its bearer token.

The zone matters for rules that follow the device's zone, such as a daily limit resetting at 04:00. If it can't be found, or isn't a zone `killjoyd` knows, those rules are applied as plain blocks, which is stricter.

The data directory holds the device's keys and its whole event store. Back it up if you back up anything, and don't share it between machines.

## The systemd service

```sh
killjoy service install     # write, enable and start the user unit (Restart=always)
killjoy service status      # installed? target? enabled? running? answering on its socket?
killjoy service uninstall   # stop, disable and remove the unit; the data directory is kept
```

To also enforce domain blocks, lock-outs and slow-network rules at the network level so stopping `killjoyd` cannot bypass them, install the root guard (`docs/linux-guard.md`):

```sh
sudo killjoy guard install      # install and start killjoy-guard for your user and relay host
killjoy guard status            # show standing leases, holds, lock state and queued tamper records
sudo killjoy guard recover      # emergency fault recovery (only lifts guard lock-outs; recorded as tamper)
sudo killjoy guard uninstall    # start or complete the delayed uninstall (recorded as tamper)
```

`install` writes `~/.config/systemd/user/killjoyd.service` (or `--unit-dir`) from `packaging/systemd/killjoyd.service`, with `ExecStart` pointing at the `killjoyd` next to `killjoy`, on your `PATH`, or given with `--killjoyd`. It then runs `systemctl --user daemon-reload`, clears any old target symlink, `enable`s, and `restart`s the unit. Running it again after upgrading picks up the new binary (and migrates the target if your desktop changed). `--no-systemctl` only writes the file. Packagers can install `packaging/systemd/killjoyd.service` to `/usr/lib/systemd/user/` with `killjoyd` in `/usr/bin`.

How the unit handles `graphical-session.target`:

- **Desktops that activate `graphical-session.target`** (GNOME, KDE Plasma, UWSM-managed Hyprland/Sway, Sway/Hyprland session targets): `packaging/systemd/killjoyd.service` sets `After=graphical-session.target`, `PartOf=graphical-session.target`, and `WantedBy=graphical-session.target`. `killjoyd` starts once the session has imported its environment into `systemd --user` and stops cleanly on logout; it does not start on headless SSH logins.
- **Compositors that never activate `graphical-session.target`** (bare Hyprland, bare Sway, bare XFCE without systemd session integration): `killjoy service install` checks `systemctl --user is-active graphical-session.target`. When inactive, it installs `~/.config/systemd/user/killjoyd.service` with `WantedBy=default.target` (while keeping `After=` and `PartOf=graphical-session.target`) and imports the current shell's graphical environment if `systemd --user` does not have it yet. On future logins, `killjoyd` waits cleanly until the compositor imports its environment or opens its runtime socket instead of crash-looping.
- **Hardening**: no new privileges, a system call filter, no realtime scheduling, no namespaces, no writable executable memory, and `UMask=0077`, while leaving Wayland, X11, D-Bus, and API sockets accessible.

On compositors that don't import their environment into `systemd --user` automatically, add this to your compositor's startup so `killjoyd` sees the right desktop variables immediately on login:

```sh
systemctl --user import-environment WAYLAND_DISPLAY DISPLAY HYPRLAND_INSTANCE_SIGNATURE XDG_CURRENT_DESKTOP
```

On Hyprland that is an `exec-once` line, or `dbus-update-activation-environment --systemd --all`, which does the same.

## Capabilities by desktop

`killjoy status` lists what this device observes and enforces, and `killjoy devices` shows the same for every device. A rule whose actions this device can't carry out is recorded as `unenforced` rather than silently ignored.

| Desktop | Observed | Enforced | Verified live (where) |
|---|---|---|---|
| **Hyprland** | `foreground` (`.socket2.sock` + `j/activewindow`), `idle` (`ext-idle-notify-v1` / logind), `session` (logind / ScreenSaver) | `inform`, `block` / `block-close` (IPC + PID kill), `lock_out` (with logind/ScreenSaver), `screen_off` (IPC DPMS), `grayscale` (GLSL screen shader) | Focus, titles, block, inform verified live on Hyprland host; `lock_out`/`screen_off`/`grayscale` verified by dry-run + unit tests; pre-ready start and new-signature restart recovery verified with stand-in Unix sockets (`hyprland::tests`) |
| **wlroots Wayland** (Sway, river, labwc, … with `zwlr_foreign_toplevel_manager_v1`) | `foreground`, `idle` (`ext-idle-notify-v1` / logind), `session` (logind / ScreenSaver) | `inform`, `block` (toplevel close; no PID exposed for kill escalation), `lock_out` (with logind/ScreenSaver), `screen_off` (`zwlr_output_power_manager_v1`) — **no `grayscale`** | Focus and close verified previously on wlroots compositor; DPMS and recovery covered by unit/dry-run tests |
| **Wayland (`ext-foreign-toplevel-list` only)** | `idle`, `session` (no `foreground` — protocol is read-only) | `inform` only (`CapabilityGap`: `wayland_no_foreign_toplevel_management`) | Verified by unit tests |
| **KDE Plasma on Wayland** (`kwin_wayland`) | `foreground` (embedded KWin script over D-Bus), `idle` (`ext-idle-notify-v1` / logind), `session` (logind / `org.freedesktop.ScreenSaver`) | `inform`, `block` / `block-close` (KWin `closeWindow()` + PID kill; minimize helper also available), `lock_out` (with logind / `org.freedesktop.ScreenSaver`) — **no `screen_off` or `grayscale`** | **Verified live** on Ubuntu 26.04 sandbox (`kwin_wayland` 6.6.7 `--virtual`): capabilities, focus + titles, `ext-idle-notify-v1`, probe `block`, full `killjoyd` + `killjoy` focus-block enforcement + `core/receipt`, and `kwin_wayland` kill/restart recovery. `lock_out` on KDE Wayland verified by dry-run (sandbox has no logind/kscreenlocker). |
| **KDE Plasma on X11** (`kwin_x11`) | `foreground` (KWin script over D-Bus; X11 EWMH fallback), `idle` (X11 `MIT-SCREEN-SAVER` / logind), `session` (logind / `org.freedesktop.ScreenSaver`) | `inform`, `block` / `block-close` (KWin `closeWindow()` + PID kill), `lock_out` (with logind / ScreenSaver), `screen_off` (X11 DPMS when server supports it) — **no `grayscale`** | **Verified live** on Ubuntu 26.04 sandbox (`kwin_x11` 6.6.4 on `Xvfb :98`): capabilities (`kde-x11`, `x11_screensaver`), focus + titles, and KWin `block`. |
| **GNOME on Wayland** (with `killjoy@killjoy.day` extension enabled) | `foreground` (`day.killjoy.GnomeShell`), `idle` (`org.gnome.Mutter.IdleMonitor` / logind), `session` (logind / `org.gnome.ScreenSaver`) | `inform`, `block` / `block-close` (`win.delete()` + PID kill), `lock_out` (with logind / `org.gnome.ScreenSaver`), `grayscale` (`Clutter.DesaturateEffect`) — **no `screen_off`** | **Verified live** on Ubuntu 26.04 sandbox (`gnome-shell` 50.1 `--headless --no-x11 --virtual-monitor`): capabilities, `Mutter.IdleMonitor` idle, focus + titles, probe `block` and `grayscale` on/off, full `killjoyd` + `killjoy` focus-block enforcement + `core/receipt`, and automatic recovery across `gnome-extensions disable`/`enable`. `lock_out` verified by dry-run (sandbox has no logind). |
| **GNOME on Wayland** (extension not installed or disabled) | `idle` (`org.gnome.Mutter.IdleMonitor` / logind), `session` (logind / `org.gnome.ScreenSaver`) — **no `foreground`** | `inform` only (`CapabilityGap`: `gnome_extension_not_installed` or `gnome_extension_disabled`) | **Verified live** on Ubuntu 26.04 sandbox (`gnome-shell` 50.1) for both `not_installed` and `disabled` states: honest capability omission, gap codes, and `unenforced` block receipt. |
| **X11** (XFCE, i3, Openbox, GNOME X11, any EWMH WM) | `foreground` (EWMH `_NET_ACTIVE_WINDOW`, `WM_CLASS`, `_GTK_APPLICATION_ID`, `_NET_WM_NAME`), `idle` (X11 `MIT-SCREEN-SAVER` / logind), `session` (logind / `org.xfce.ScreenSaver` / `org.freedesktop.ScreenSaver` / `org.gnome.ScreenSaver`) | `inform`, `block` / `block-close` (`_NET_CLOSE_WINDOW` + `_NET_WM_PID` kill), `lock_out` (allowlist sweep skipping dock/desktop windows + logind/ScreenSaver lock), `screen_off` (X11 DPMS when server supports it) — **no `grayscale`** | **Verified live** on Ubuntu 26.04 XFCE sandbox (`Xvfb` + `xfwm4` + `xfce4-notifyd` + `xfce4-screensaver`): capabilities, focus + desktop-file identity (`google-chrome`, `org.xfce.mousepad`, `xterm`), titles, `MIT-SCREEN-SAVER` idle/active, `xfce4-screensaver` lock/unlock, `inform` and visual block "why" notifications, `block` and `block-close` via `killjoyd` + `killjoy` + `core/receipt`, real `lock_out` allowlist sweep + screensaver lock, honest `unsupported` DPMS on Xvfb and `grayscale` on X11, and nested `Xvfb :99` restart recovery. Hardware X11 DPMS untested (Xvfb lacks DPMS). |

- **App identity**: window classes/app ids are normalized consistently across all backends using Freedesktop `.desktop` entries, Flatpak/Snap metadata, Electron disambiguation (`CHROME_DESKTOP` / `.asar` path), terminal foreground TUI detection, and canonical browser ids matching `docs/browser.md` (`firefox`, `google-chrome`, `chromium`, `brave-browser`, `zen`, `librewolf`, `microsoft-edge`).
- **Block** closes the app's windows each time it comes to the front, so it can be reopened but not used. Block-and-close (`block-close`, the default for `killjoy focus`, `killjoy limit`, and `killjoy loop`) also signals the app's processes to quit.
- **Lock out** sweeps and closes normal application windows outside the rule's allowlist while locking the session via `systemd-logind` or the running session D-Bus `ScreenSaver` (`org.freedesktop.ScreenSaver`, `org.gnome.ScreenSaver`, `org.xfce.ScreenSaver`).
- **Inform** and blocked notices use the desktop notification service over D-Bus (`org.freedesktop.Notifications`, such as `dunst`, `mako`, `xfce4-notifyd`, GNOME Shell, or Plasma notifications).
- **With `killjoy-guard` running** (`docs/linux-guard.md`): `killjoyd` adds `slow_network` to `Capabilities::enforce` on every desktop and forwards domain blocks, lock-outs and slow-network rules as standing leases. On desktops without window closing (such as GNOME without `killjoy@killjoy.day` or read-only wlroots), `block` and `lock_out` are also advertised because the network half works, while `CapabilityGap` still notes explicitly that desktop windows cannot be closed and enforcement is network-only.
- **Not on Linux yet:** `wait`, `hold_notifications`, `intent`, tasks and hiding sections (browser sites and sections are handled by the browser extension in `docs/browser.md`). `slow_network` requires `killjoy-guard`.

When something is blocked, you get a notification naming the rule and when it ends, for example *"Killjoy closed Firefox: rule "Video" is in force until 04:00"*, or *"until it is retired"* for a block that lasts until then. Reopening the same app within a minute closes it again without another notification.

## Sound

Idle time counts while the app in front plays sound (`docs/node.md`, "Sound"). `killjoy-linux` finds out which apps are playing from the sound server, PipeWire (through `pipewire-pulse`) or PulseAudio, which both speak the PulseAudio native protocol on `$XDG_RUNTIME_DIR/pulse/native` (or `$PULSE_SERVER` if it names a Unix socket). The client is the `pulseaudio` crate (MIT), pure Rust, so nothing links against `libpulse` or `libpipewire` and no sound server needs to be installed for `killjoyd` to start.

- **How it listens** (`crates/killjoy-linux/src/sound.rs`). Two connections: one subscribed to changes of playback streams (sink inputs) and clients, one that lists the streams and clients after each burst of changes. Nothing polls. Every foreground report from the desktop passes through `sound::merge`, which sets `audible`, and the foreground is reported again when its sound starts or stops.
- **What a stream is.** Its process is `application.process.id`, on the stream or else on its client. If the stream or its client has `pipewire.access.portal.app_id` (PipeWire sets it for Flatpak apps), the stream is known by that app id only, since a sandboxed app reports its process id inside the sandbox. Otherwise the stream also gets the app id the identity resolver makes of its process, for compositors that don't name a window's process (wlroots). Corked streams are paused. Streams with `media.role` `event` (bells and notification sounds) are left out.
- **Matching.** A stream belongs to the window in front if its process is the window's or a descendant (from `/proc/<pid>/stat`). Hyprland, X11, KDE and GNOME name the window's process; on wlroots the app ids are compared instead. Sound from an app that isn't in front never counts.
- **No server.** Without a socket, or when the server goes away, nothing is known to be playing (a silent foreground, which counts idle time as not use), and the watcher tries again after 2 seconds, doubling to a minute; a connection that lasted 30 seconds starts the backoff again.
- **Not handled.** On plain PulseAudio (not PipeWire), a Flatpak app's stream carries only its sandbox process id and no app id, so it matches nothing. A stream whose app lies about its process id matches whatever that id is. ALSA programs that bypass the sound server, and JACK clients, aren't seen.

To see what the sound server reports: `killjoy-linux-probe sound --timeout 30`, and with `--front-pid <pid>` whether a window owned by that process would count as playing. `killjoy-linux-probe observe` prints `pid` and `audible` with each foreground. To try it without hearing anything, play into a null sink:

```sh
pactl load-module module-null-sink sink_name=killjoy_test   # prints the module id
mpv --no-video --audio-device=pulse/killjoy_test some.wav &   # or: paplay --device=killjoy_test some.wav
killjoy-linux-probe sound --front-pid <pid of mpv or its parent>
pactl unload-module <module id>
```

## Troubleshooting

**`killjoy` says the service isn't running.** Check `killjoy service status` and `journalctl --user -u killjoyd`. If you run `killjoyd` by hand with a different `--socket`, pass the same path to `killjoy` with `--socket` or `KILLJOY_SOCKET`.

**"another killjoyd is already running on …".** Only one service may use a data directory. Stop the other one (`systemctl --user stop killjoyd`), or give this one its own `--data-dir`.

**"no graphical session".** `killjoyd` was run by hand without `WAYLAND_DISPLAY` or `DISPLAY`. Under systemd, import the compositor's environment as shown above (or let `killjoy service install` handle it).

**Nothing is observed (`Observes` doesn't list `foreground`).** Check `killjoy-linux-probe capabilities` for `capability_gaps`:
- On **GNOME Wayland**, install and enable `killjoy@killjoy.day` (`gnome-extensions enable killjoy@killjoy.day`).
- On **KDE Plasma**, verify `org.kde.KWin` is running on the session D-Bus (`qdbus6 org.kde.KWin /Scripting`).
- On **wlroots**, verify the compositor advertises `zwlr_foreign_toplevel_manager_v1` (not only read-only `ext_foreign_toplevel_list_v1`).
- On **Hyprland**, check that `HYPRLAND_INSTANCE_SIGNATURE` is in `systemctl --user show-environment` or `$XDG_RUNTIME_DIR/hypr/` exists.

**After restarting the compositor.** `killjoyd` recovers automatically: Hyprland rediscovers the new `HYPRLAND_INSTANCE_SIGNATURE` under `$XDG_RUNTIME_DIR/hypr/`, KWin reloads its observer script when `org.kde.KWin` returns on D-Bus, GNOME reconnects when `day.killjoy.GnomeShell` returns, and X11/wlroots reconnect to the display socket.

**No notifications.** Check that a notification daemon is running (`busctl --user status org.freedesktop.Notifications`). Blocks are still enforced without one.

**Usage looks wrong.** `killjoy usage detail` lists each recorded interval. Usage is written when the app in front changes and at least once a minute, so the last minute may not show yet.

**Trying it without enforcing.** `killjoyd --dry-run -v` observes and records as usual and logs each action instead of carrying it out.

## Tests

- `rcargo test -p killjoy-linux` runs unit tests covering backend detection, the sound watcher against a stand-in sound server (stream changes, a server that goes away, no server), capability reporting and gaps, app identity normalization (browsers, desktop entries, Flatpak, Snap, Electron, terminals), KWin/GNOME payload parsing, dry-run enforcement, and Hyprland pre-ready startup + new-signature restart recovery against stand-in Unix sockets.
- `rcargo test -p killjoyd` runs the unit tests and `crates/killjoyd/tests/service.rs`, which starts the real `killjoyd` on a scripted platform. It checks that the service serves the API, refuses a second instance, stops cleanly on SIGTERM and keeps its identity across a restart.
- `killjoyd-e2e` is a binary that runs real services through the `killjoy` binary, with the hidden `--test-platform` flag standing in for the desktop. It covers status, usage and a daily limit, lock now, retiring and cancelling, events and watch, and the MCP server. Its `relay` mode runs two services against a relay: account creation, pairing, a rule from one enforced on the other, device listing and revocation.

  ```sh
  rcargo --pull killjoyd --pull killjoyd-e2e build -p killjoyd
  rcargo --pull killjoy build -p killjoy-cli
  target/debug/killjoyd-e2e local
  # Against a local relay: in relay/, with SIGNUP_TOKEN=test in .dev.vars,
  # pnpm install && pnpm exec wrangler dev --port 8793
  target/debug/killjoyd-e2e relay http://127.0.0.1:8793 test
  ```

  It works in `target/killjoyd-e2e` and `$XDG_RUNTIME_DIR/killjoyd-e2e-<pid>`, removes both when it ends (set `KILLJOYD_E2E_KEEP=1` to keep the logs), and stops at the first failure.
