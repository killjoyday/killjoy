# Mast on Linux

On a Linux desktop Mast is two programs:

- **`mastd`**, the service: the device node (`docs/node.md`) on the Linux platform (`crates/mast-linux`), serving the local API (`docs/local-api.md`) on a Unix socket and the web dashboard on `127.0.0.1:47310`.
- **`mast`**, the command: a client of that socket, the MCP server for agents (`mast mcp`), and `mast service` for running `mastd` under systemd.

## Install

Nothing is packaged yet. Build the web dashboard first (so `mastd` embeds it), then build both binaries and put them on your `PATH`:

```sh
(cd web && pnpm install --frozen-lockfile && pnpm build)
cargo build --release -p mastd -p mast-cli
install -m 755 target/release/mastd target/release/mast ~/.local/bin/
```

Then run the service under systemd (below) or by hand (`mastd`, from a terminal in your desktop session).

## Running

`mastd` runs until it gets SIGTERM or SIGINT. It then flushes the usage it was tracking and the events waiting to go to the relay, removes its socket, and exits 0.

On start it:

1. Works out its settings (next section) and takes a lock on its data directory. A second `mastd` on the same data directory, or on a socket another one answers on, refuses to start.
2. Finds the desktop from the environment (Hyprland, another wlroots compositor, X11, …). It exits with an error if there is no `WAYLAND_DISPLAY` or `DISPLAY`, because it reads the environment only once and couldn't observe anything later.
3. Opens the node and serves the API. If observing the desktop fails, for example because the compositor isn't up yet, it keeps retrying with a backoff of 2 to 60 seconds.

A new service is standalone: it records usage and enforces its own rules without an account. To sync devices, create an account on one (`mast account create --relay … --signup-token … --device-name …`) and pair the others (`mast pair start` on the new one, `mast pair accept <code>` on one already on the account).

Logs go to stderr, which the journal collects under systemd. By default only warnings and errors are logged. `-v` adds what is enforced and relay connection changes, `-vv` adds everything, and `MAST_LOG` takes a `tracing` filter such as `mast_node=debug`.

## Configuration

Each setting comes from the first of: a command-line flag, an environment variable, the config file, the default.

| Flag | Environment | File key | Default |
|---|---|---|---|
| `--config PATH` | `MAST_CONFIG` | | `$XDG_CONFIG_HOME/mast/config.toml` (`~/.config/mast/config.toml`) |
| `--data-dir DIR` | `MAST_DATA_DIR` | `data_dir` | `$XDG_DATA_HOME/mast` (`~/.local/share/mast`) |
| `--socket PATH` | `MAST_SOCKET` | `socket` | `$XDG_RUNTIME_DIR/mast/mast.sock` |
| `--device-name NAME` | `MAST_DEVICE_NAME` | `device_name` | the host name |
| `--zone ZONE` | `MAST_ZONE` | `zone` | the system zone (`TZ`, then `/etc/localtime`) |
| `--dry-run` | `MAST_DRY_RUN` | `dry_run` | off |
| `--dashboard-port PORT` | `MAST_DASHBOARD_PORT` | `dashboard_port` | `47310` (`0` picks a free port) |
| `--no-dashboard` | `MAST_NO_DASHBOARD` | `dashboard = false` | dashboard enabled |

The config file is optional; a file named with `--config` must exist. Unknown keys are an error. For example:

```toml
device_name = "desk"
zone = "Europe/London"
# Observe and log what would be enforced, without enforcing it.
dry_run = true
```

`mast` finds the socket the same way: `--socket`, then `MAST_SOCKET`, then `$XDG_RUNTIME_DIR/mast/mast.sock`. If you move the service's socket, set `MAST_SOCKET` for `mast` too.

The loopback web dashboard is secondary: if its port is already in use on `127.0.0.1`, `mastd` logs a warning, clears any stale `loopback-address` file, and keeps running and enforcing over the Unix socket. Use `mast open` to open the dashboard signed in with its bearer token.

The zone matters for rules that follow the device's zone, such as a daily limit resetting at 04:00. If it can't be found, or isn't a zone `mastd` knows, those rules are applied as plain blocks, which is stricter.

The data directory holds the device's keys and its whole event store. Back it up if you back up anything, and don't share it between machines.

## The systemd service

```sh
mast service install     # write, enable and start the user unit
mast service status      # installed? enabled? running? answering on its socket?
mast service uninstall   # stop, disable and remove the unit; the data directory is kept
```

`install` writes `~/.config/systemd/user/mastd.service` (or `--unit-dir`) from `packaging/systemd/mastd.service`, with `ExecStart` pointing at the `mastd` next to `mast`, on your `PATH`, or given with `--mastd`. It then runs `systemctl --user daemon-reload`, `enable` and `restart`. Running it again after upgrading picks up the new binary. `--no-systemctl` only writes the file. Packagers can install `packaging/systemd/mastd.service` to `/usr/lib/systemd/user/` with `mastd` in `/usr/bin`.

The unit:

- Is wanted by `default.target`, so it starts with your user manager. It doesn't depend on `graphical-session.target`, which many compositors started without a session manager never activate.
- Restarts on failure every 10 seconds, without a limit. If it starts before your compositor has put its environment into the user manager, `mastd` exits and is restarted until the environment is there.
- Is hardened in ways that leave the Wayland, X11 and D-Bus sockets and the API socket alone: no new privileges, a system call filter, no realtime scheduling, no namespaces, no writable executable memory, and `UMask=0077`. It doesn't make the file system read-only, so a data directory or socket configured elsewhere still works.

The compositor must export its environment to the user manager. Many do this already. If `mast service status` shows the service restarting with "no graphical session", add this to your compositor's startup:

```sh
systemctl --user import-environment WAYLAND_DISPLAY DISPLAY HYPRLAND_INSTANCE_SIGNATURE XDG_CURRENT_DESKTOP
```

On Hyprland that is an `exec-once` line, or `dbus-update-activation-environment --systemd --all`, which does the same.

## What is enforced where

`mast status` lists what this device observes and enforces, and `mast devices` shows the same for every device. A rule whose actions this device can't carry out is recorded as `unenforced` rather than silently ignored.

| Desktop | Sees which app is in front | Block (close the app) | Lock out | Grayscale | Inform |
|---|---|---|---|---|---|
| Hyprland | yes, through its IPC socket | yes | yes, with logind | yes (a screen shader) | yes |
| Other wlroots compositors (Sway, river, …) advertising `wlr-foreign-toplevel-management` | yes | yes | yes, with logind | no | yes |
| Wayland compositors with only `ext-foreign-toplevel-list` | no | no | no | no | yes |
| GNOME and KDE on Wayland | no: they don't let ordinary clients see other windows | no | no | no | yes |
| X11 (any window manager with EWMH) | yes | yes | yes, with logind | no | yes |

- **Idle and lock** come from the Wayland `ext-idle-notify` protocol where the compositor offers it, and from systemd-logind otherwise. Time away from the device isn't counted as use.
- **Block** closes the app's windows each time it comes to the front, so it can be reopened but not used. Block-and-close (`block-close`, the default for `mast limit` and `mast loop`) also signals the app's processes to quit.
- **Lock out** locks the session through logind and keeps closing anything outside the rule's allowlist while it holds.
- **Inform** and blocked notices use the desktop notification service over D-Bus (`org.freedesktop.Notifications`, such as dunst or mako).
- **Not on Linux yet:** `wait`, `slow_network`, `hold_notifications`, `intent`, tasks and hiding sections. Sites in a browser need the browser extension, which isn't built.

When something is blocked, you get a notification naming the rule and when it ends, for example *"Mast closed Firefox: rule "Video" is in force until 04:00"*, or *"until it is retired"* for a block that lasts until then. Reopening the same app within a minute closes it again without another notification.

## Troubleshooting

**`mast` says the service isn't running.** Check `mast service status` and `journalctl --user -u mastd`. If you run `mastd` by hand with a different `--socket`, pass the same path to `mast` with `--socket` or `MAST_SOCKET`.

**"another mastd is already running on …".** Only one service may use a data directory. Stop the other one (`systemctl --user stop mastd`), or give this one its own `--data-dir`.

**"no graphical session".** `mastd` was started without `WAYLAND_DISPLAY` or `DISPLAY`. Under systemd, import the compositor's environment as shown above.

**Nothing is observed (`Observes` doesn't list `foreground`).** Your desktop doesn't let Mast see which window is in front; see the table above. On Hyprland, check that `HYPRLAND_INSTANCE_SIGNATURE` is in `systemctl --user show-environment`.

**After restarting the compositor nothing is enforced.** `mastd` keeps the compositor's socket from when it started; a restarted Hyprland has a new one. Restart the service: `systemctl --user restart mastd`. Logging out and in again restarts it with the user manager.

**No notifications.** Check that a notification daemon is running (`busctl --user status org.freedesktop.Notifications`). Blocks are still enforced without one.

**Usage looks wrong.** `mast usage detail` lists each recorded interval. Usage is written when the app in front changes and at least once a minute, so the last minute may not show yet.

**Trying it without enforcing.** `mastd --dry-run -v` observes and records as usual and logs each action instead of carrying it out.

## Tests

- `rcargo test -p mastd` runs the unit tests and `crates/mastd/tests/service.rs`, which starts the real `mastd` on a scripted platform. It checks that the service serves the API, refuses a second instance, stops cleanly on SIGTERM and keeps its identity across a restart.
- `mastd-e2e` is a binary that runs real services through the `mast` binary, with the hidden `--test-platform` flag standing in for the desktop. It covers status, usage and a daily limit, lock now, retiring and cancelling, events and watch, and the MCP server. Its `relay` mode runs two services against a relay: account creation, pairing, a rule from one enforced on the other, device listing and revocation.

  ```sh
  rcargo --pull mastd --pull mastd-e2e build -p mastd
  rcargo --pull mast build -p mast-cli
  target/debug/mastd-e2e local
  # Against a local relay: in relay/, with SIGNUP_TOKEN=test in .dev.vars,
  # pnpm install && pnpm exec wrangler dev --port 8793
  target/debug/mastd-e2e relay http://127.0.0.1:8793 test
  ```

  It works in `target/mastd-e2e` and `$XDG_RUNTIME_DIR/mastd-e2e-<pid>`, removes both when it ends (set `MASTD_E2E_KEEP=1` to keep the logs), and stops at the first failure.
