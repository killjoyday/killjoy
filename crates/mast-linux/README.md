# `mast-linux`

Linux implementation of the `mast-platform` observer and enforcer traits.

## Backend selection

`LinuxPlatform::detect()` inspects the session environment at run time and probes Wayland globals, systemd-logind, and `org.freedesktop.Notifications` to report honest `core/capabilities`:

| Session | Foreground tracking | Window closing (`block`) | DPMS (`screen_off`) | `grayscale` |
|---|---|---|---|---|
| **Hyprland** (`HYPRLAND_INSTANCE_SIGNATURE`) | `.socket2.sock` + `j/activewindow` | `hl.dsp.window.close` / `closewindow` + PID kill escalation | `hl.dsp.dpms` / `dispatch dpms` | `hl.config` / `keyword` `decoration:screen_shader` |
| **wlroots Wayland** (Sway, River, labwc, etc.) | `zwlr_foreign_toplevel_manager_v1` | `zwlr_foreign_toplevel_handle_v1.close` (no PID exposed) | `zwlr_output_power_manager_v1` | Unsupported |
| **X11** (`DISPLAY`, without Wayland) | EWMH `_NET_ACTIVE_WINDOW`, `WM_CLASS`, `_NET_WM_NAME` | `_NET_CLOSE_WINDOW` + `_NET_WM_PID` kill escalation | X11 DPMS extension | Unsupported |
| **GNOME on Wayland** | Unavailable (detected honestly) | Unavailable | Unavailable | Unsupported |
| **KDE Plasma on Wayland** | Unavailable (detected honestly) | Unavailable | Unavailable | Unsupported |

- **App ids** come from Wayland `app_id` (Hyprland `class`) or the X11 `WM_CLASS` class string. Browser domains are left empty here and will be supplied later by the browser extension.
- **Compositors advertising only `ext-foreign-toplevel-list-v1`** (without `zwlr-foreign-toplevel-manager-v1`) expose open window metadata, not focus state or close requests; `mast-linux` detects this and reports foreground tracking and blocking unavailable rather than faking them.

## Idle and lock state

- **Idle / Active**: uses Wayland `ext-idle-notify-v1` when advertised by the compositor, falling back to systemd-logind's `IdleHint` property on `org.freedesktop.login1.Session`.
- **Locked / Unlocked**: observes `LockedHint` and the `Lock`/`Unlock` signals on the user's active systemd-logind session over the system D-Bus.
- **Lock out**: sweeps and closes windows whose app id is not in the rule's `Matcher::App` allowlist (continuing on a short interval until lifted), calls `org.freedesktop.login1.Session.Lock`, and optionally turns displays off via DPMS.

## What GNOME and KDE on Wayland would need

Neither GNOME Shell nor KWin exposes active window identity or arbitrary window closing to unprivileged Wayland clients:

- **GNOME on Wayland**: a GNOME Shell extension running inside the compositor process, observing `global.display.focus_window` (`wm_class`, `title`), exposing a session D-Bus service for focus change signals and close requests (e.g. `win.delete(global.get_current_time())`), and optionally driving a grayscale Clutter shader effect.
- **KDE Plasma on Wayland**: either a KWin script subscribed to `workspace.windowActivated` and exporting events/close calls over D-Bus, or a privileged client authorized by KWin to bind `org_kde_plasma_window_management` (via `X-KDE-Wayland-Interfaces` in an installed `.desktop` file).

## Unsupported actions

`mast-linux` reports these actions as `Outcome::Unsupported` (and omits them from `Capabilities::enforce`) so rules fall back to their next configured action:

- **`wait`, `intent`, `task`**: require an interactive on-screen prompt GUI, which is not built yet.
- **`hide_section`**: desktop compositors cannot hide sub-sections inside native apps.
- **`hold_notifications`**: freedesktop `org.freedesktop.Notifications` defines no standard D-Bus API to pause/queue notifications across daemons (`dunst`, `mako`, `swaync`, GNOME, KDE each differ).
- **`slow_network` (and network blocking)**: requires `CAP_NET_ADMIN` / root privileges.

### What a privileged network helper would need to do

To enforce `slow_network` or network blocking safely without running the whole Mast daemon as root:

1. Run a small root-owned helper (e.g. a systemd service with `CAP_NET_ADMIN` listening on a root-protected Unix socket or polkit-gated D-Bus interface, validating requests from the user's `mastd` service).
2. **Per-app identification**: rely on systemd user scopes / cgroup v2 (`app-<name>.scope`) or PID-to-cgroup mapping so traffic can be matched by `meta cgroupv2` in `nftables` (and `cls_cgroup` / `net_cls` or BPF cgroup egress filters).
3. **Throttling (`slow_network { kbps }`)**: attach an egress `tc` qdisc (e.g. HTB or TBF) on active uplinks (and an IFB device for ingress) keyed by cgroup/fwmark set in `nftables`, capping throughput to `kbps`, and tear down the rules cleanly when lifted or when the helper stops.
4. **Blocking domains/services**: maintain a dedicated `nftables` table (e.g. `inet mast`) with drop rules by cgroup or resolved IP sets, flushed on clean exit and fail-closed on active rules.

## Manual testing with `mast-linux-probe`

```bash
# Show detected backend, probed services, and mast_model::Capabilities
mast-linux-probe capabilities

# Stream live observations until Ctrl-C (or --max / --timeout)
mast-linux-probe observe --idle-ms 15000

# Dry-run any enforcement directive without modifying the desktop
mast-linux-probe enforce lock-out on --allow dialer --screen-off --dry-run
mast-linux-probe enforce grayscale on --dry-run

# Close a specific window you created yourself
mast-linux-probe enforce block --app foot --title mast-throwaway --rule-name "Probe test"
```
