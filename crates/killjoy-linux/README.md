# `killjoy-linux`

Linux implementation of the `killjoy-platform` observer and enforcer traits.

## Backend selection

`LinuxPlatform::detect()` inspects the session environment (process env, `systemctl --user show-environment`, and live runtime sockets under `$XDG_RUNTIME_DIR`) and probes Wayland globals, X11 extensions, KWin D-Bus scripting, the Killjoy GNOME Shell extension, `systemd-logind`, session D-Bus `ScreenSaver` services, and `org.freedesktop.Notifications` to report honest `core/capabilities` and `CapabilityGap`s:

| Session | Foreground tracking | Window closing (`block`) | DPMS (`screen_off`) | `grayscale` |
|---|---|---|---|---|
| **Hyprland** (`HYPRLAND_INSTANCE_SIGNATURE`) | `.socket2.sock` + `j/activewindow` (auto-rediscovers new signature on restart) | `hl.dsp.window.close` / `closewindow` + PID kill escalation | `hl.dsp.dpms` / `dispatch dpms` | `hl.config` / `keyword` `decoration:screen_shader` |
| **wlroots Wayland** (Sway, River, labwc, etc.) | `zwlr_foreign_toplevel_manager_v1` | `zwlr_foreign_toplevel_handle_v1.close` (no PID exposed) | `zwlr_output_power_manager_v1` | Unsupported |
| **KDE Plasma Wayland** (`XDG_CURRENT_DESKTOP=KDE` + `WAYLAND_DISPLAY`) | Embedded KWin script (`assets/kwin/observer.js`) via `org.kde.KWin /Scripting` | Embedded KWin script (`assets/kwin/action.js` -> `closeWindow()`, plus `minimize`) + PID kill escalation | Unsupported | Unsupported |
| **KDE Plasma X11** (`XDG_CURRENT_DESKTOP=KDE` + `DISPLAY`) | Embedded KWin script via `org.kde.KWin /Scripting` (falls back to X11 EWMH if scripting unavailable) | KWin script `closeWindow()` (or `_NET_CLOSE_WINDOW` fallback) + PID kill escalation | X11 DPMS extension (when hardware/server supports it) | Unsupported |
| **GNOME on Wayland** (`XDG_CURRENT_DESKTOP=*GNOME*` + `WAYLAND_DISPLAY`) | Killjoy GNOME Shell extension (`killjoy@killjoy.day` -> `day.killjoy.GnomeShell`); honestly absent when not installed or disabled | `day.killjoy.GnomeShell.CloseWindow` + PID kill escalation (when extension active) | Unsupported | `Clutter.DesaturateEffect` via `day.killjoy.GnomeShell.SetGrayscale` (when extension active) |
| **X11** (`DISPLAY`, without Wayland) | EWMH `_NET_ACTIVE_WINDOW`, `WM_CLASS`, `_GTK_APPLICATION_ID`, `_NET_WM_NAME` | `_NET_CLOSE_WINDOW` + `_NET_WM_PID` kill escalation (skips `DOCK`/`DESKTOP`/`SPLASH`/`NOTIFICATION` shell windows) | X11 DPMS extension (when hardware/server supports it) | Unsupported |

- **Compositors advertising only `ext-foreign-toplevel-list-v1`** (without `zwlr-foreign-toplevel-manager-v1`) expose open window metadata, not focus state or close requests; `killjoy-linux` detects this and reports foreground tracking and blocking unavailable (with a `wayland_no_foreign_toplevel_management` `CapabilityGap`).
- **Asset placement**:
  - KWin scripts live under `crates/killjoy-linux/assets/kwin/` (`observer.js`, `action.js`) and are embedded with `include_str!` because KWin loads scripts dynamically over D-Bus at runtime — zero manual install is required on KDE Plasma.
  - The GNOME Shell extension lives under `packaging/gnome-shell/killjoy@killjoy.day/` (`metadata.json`, `extension.js`) because GNOME Shell discovers extensions only from `/usr/share/gnome-shell/extensions/<uuid>` or `~/.local/share/gnome-shell/extensions/<uuid>` and requires the user or distro package to install and enable it.

## App identity normalization (`src/identity.rs`)

All backends resolve raw window hints (`class` / `app_id`, `instance`, `desktop_id`, `title`, and `/proc/<pid>` metadata when available) through `AppIdentityResolver`:

- **Browsers**: canonicalized consistently across X11, Wayland, Flatpak, and Snap to match `docs/browser.md` (`firefox`, `google-chrome`, `chromium`, `brave-browser`, `zen`, `librewolf`, `microsoft-edge`, `vivaldi`, `opera`).
- **Desktop entries**: mapped via `.desktop` files (`StartupWMClass`, `Exec`, filename stem) in XDG, Flatpak, and Snap application directories (e.g., X11 `Org.xfce.mousepad` -> `org.xfce.mousepad`; Debian `debian-xterm.desktop` -> `xterm`). Custom `--class` / `-a` overrides are preserved.
- **Flatpak & Snap**: identified via `.flatpak-info` / `X-Flatpak` / cgroup `app-flatpak-*` and `SNAP_INSTANCE_NAME` / cgroup `snap.*` / `/snap/<name>/` / `<name>_<name>.desktop`.
- **Electron apps**: generic `"Electron"` classes are disambiguated using `CHROME_DESKTOP`, `.asar` / `resources/app` command-line paths, `--app-id` / `--class`, and executable basenames.
- **Terminals running a program**: default terminal windows (`foot`, `xterm`, `kitty`, `alacritty`, `konsole`, `gnome-terminal`, etc.) inspect `/proc/<pid>` foreground children (`tpgid`) and resolve interactive TUI programs (e.g., `nvim`, `htop`) while ignoring interactive shells and trivial utilities like `sleep`.

## Idle, lock state, and recovery

- **Idle / Active**: prefers Wayland `ext-idle-notify-v1` (Hyprland, wlroots, KWin Wayland), then `org.gnome.Mutter.IdleMonitor` (GNOME), then X11 `MIT-SCREEN-SAVER` (X11 / KDE X11), falling back to `systemd-logind` `IdleHint`.
- **Locked / Unlocked & `lock_out`**: observes `systemd-logind` (`LockedHint`, `Lock`/`Unlock`) or session D-Bus screensavers (`org.freedesktop.ScreenSaver`, `org.gnome.ScreenSaver`, `org.xfce.ScreenSaver`). `lock_out` sweeps non-allowlisted normal windows on a 500 ms interval, locks the session (trying `logind` then the active D-Bus `ScreenSaver`), and optionally requests DPMS `screen_off`.
- **Compositor restart & late-start recovery**: every observer task runs its own reconnect loop. On Hyprland, `HyprlandClient` rediscovers a new `HYPRLAND_INSTANCE_SIGNATURE` under `$XDG_RUNTIME_DIR/hypr/` (and `systemctl --user show-environment`) so both observation and enforcement recover automatically after a Hyprland restart. Wayland, X11, KWin (`NameOwnerChanged` on `org.kde.KWin`), and GNOME (`NameOwnerChanged` on `day.killjoy.GnomeShell`) all clear foreground to `None` on disconnect and reattach automatically when the compositor or extension returns.

## Live verification log

- **X11 (XFCE on Ubuntu 26.04 sandbox, `Xvfb` + `xfwm4` + `xfce4-notifyd` + `xfce4-screensaver`)**:
  - Verified `killjoy-linux-probe` and full `killjoyd` + `killjoy` service with temporary `--data-dir` and `--socket`.
  - Focus + desktop-file app identity (`google-chrome`, `org.xfce.mousepad`, `xterm`) and window titles.
  - Idle/active transitions via X11 `MIT-SCREEN-SAVER`.
  - Lock/unlock transitions via `org.xfce.ScreenSaver` (`/org/xfce/ScreenSaver` `ActiveChanged`).
  - Desktop notifications (`inform` and the "why" notification on `block`, visually confirmed via screenshot).
  - `block` (`close: false`) on `org.xfce.mousepad` and `block-close` (`close: true`) on `xterm` with `core/receipt` (`enforced`).
  - `lock-out` sweeping disallowed `xterm` while keeping allowlisted `org.xfce.mousepad` and desktop shell windows (`xfce4-panel`, `xfdesktop`) intact and locking `xfce4-screensaver`.
  - Honest `unsupported` results for `screen-off` (Xvfb lacks the DPMS extension) and `grayscale` (unsupported on X11).
  - Display server restart recovery on nested `Xvfb :99` + `xfwm4` (killed and restarted while observing).
- **KDE Plasma Wayland (`kwin_wayland` 6.6.7 `--virtual` on Ubuntu 26.04 sandbox)**:
  - Verified `killjoy-linux-probe` capabilities (`foreground`, `idle` via `ext-idle-notify-v1`; `inform`, `block`), live focus + title tracking on `foot`, KWin script window closing (`closeWindow()`), full `killjoyd` + `killjoy` focus-block enforcement with `core/receipt`, and `kwin_wayland` kill/restart recovery automatically reloading the observer script.
- **KDE Plasma X11 (`kwin_x11` 6.6.4 on nested `Xvfb :98` in Ubuntu 26.04 sandbox)**:
  - Verified `killjoy-linux-probe` capabilities (`kde-x11`, `kwin_scripting_available: true`, `x11_screensaver: true`), live focus + title tracking on `xterm`, and KWin script window closing.
- **GNOME on Wayland (`gnome-shell` 50.1 `--headless --no-x11 --virtual-monitor` on Ubuntu 26.04 sandbox)**:
  - Verified all three `killjoy@killjoy.day` extension states: `not_installed` (`gnome_extension_not_installed` gap, `block` unsupported), `disabled` (`gnome_extension_disabled` gap, `block` unsupported), and `active` (`foreground`, `idle` via `org.gnome.Mutter.IdleMonitor`; `inform`, `block`, `grayscale`).
  - Verified live focus + title tracking on `foot`, `block` closing `foot`, `grayscale` (`Clutter.DesaturateEffect`) on/off, full `killjoyd` + `killjoy` focus-block enforcement with `core/receipt`, and automatic observer recovery across `gnome-extensions disable` / `enable`.
- **Hyprland**:
  - Live-verified previously on Hyprland host for observation, closing, and notifications; pre-ready startup and compositor restart with a new `HYPRLAND_INSTANCE_SIGNATURE` verified via stand-in Unix sockets in `hyprland::tests::recovers_from_pre_ready_start_and_compositor_restart_with_new_signature`.

## Unsupported actions

`killjoy-linux` reports these actions as `Outcome::Unsupported` (and omits them from `Capabilities::enforce`) so rules fall back to their next configured action:

- **`wait`, `intent`, `task`**: require an interactive on-screen prompt GUI, which is not built yet.
- **`hide_section`**: desktop compositors cannot hide sub-sections inside native apps.
- **`hold_notifications`**: freedesktop `org.freedesktop.Notifications` defines no standard D-Bus API to pause/queue notifications across daemons (`dunst`, `mako`, `swaync`, GNOME, KDE each differ).
- **`slow_network` (and network blocking)**: requires `CAP_NET_ADMIN` / root privileges.

### What a privileged network helper would need to do

To enforce `slow_network` or network blocking safely without running the whole Killjoy daemon as root:

1. Run a small root-owned helper (e.g. a systemd service with `CAP_NET_ADMIN` listening on a root-protected Unix socket or polkit-gated D-Bus interface, validating requests from the user's `killjoyd` service).
2. **Per-app identification**: rely on systemd user scopes / cgroup v2 (`app-<name>.scope`) or PID-to-cgroup mapping so traffic can be matched by `meta cgroupv2` in `nftables` (and `cls_cgroup` / `net_cls` or BPF cgroup egress filters).
3. **Throttling (`slow_network { kbps }`)**: attach an egress `tc` qdisc (e.g. HTB or TBF) on active uplinks (and an IFB device for ingress) keyed by cgroup/fwmark set in `nftables`, capping throughput to `kbps`, and tear down the rules cleanly when lifted or when the helper stops.
4. **Blocking domains/services**: maintain a dedicated `nftables` table (e.g. `inet killjoy`) with drop rules by cgroup or resolved IP sets, flushed on clean exit and fail-closed on active rules.

## Manual testing with `killjoy-linux-probe`

```bash
# Show detected backend, probed services, capabilities, and any capability gaps
killjoy-linux-probe capabilities

# Stream live observations until Ctrl-C (or --max / --timeout)
killjoy-linux-probe observe --idle-ms 15000

# Dry-run any enforcement directive without modifying the desktop
killjoy-linux-probe enforce lock-out on --allow dialer --screen-off --dry-run
killjoy-linux-probe enforce grayscale on --dry-run

# Close a specific window you created yourself
killjoy-linux-probe enforce block --app foot --title killjoy-throwaway --rule-name "Probe test"
```
