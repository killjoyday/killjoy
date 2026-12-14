# Windows

For the per-user installer and setup, see [Killjoy on your computer](desktop.md). The Electron app registers at login under the current user and runs the native service in that desktop session.

Killjoy on Windows is the `killjoy-windows` crate: the `killjoy-platform` observer and
enforcer, the named-pipe transport for the local API, and a foreground
service binary (`killjoy-windows-service`) that runs the whole stack so it can be
tried today. The core (node, store, engine, crypto, sync) is the same code as
everywhere else.

## What works

In the signed-in desktop session, `killjoy-windows` reports these capabilities
and carries them out:

- **Observe** `foreground`, `idle`, `session`.
  - Foreground: a WinEvent hook (`EVENT_SYSTEM_FOREGROUND`) reports changes at
    once, and a twice-a-second poll catches title changes and anything the
    hook missed. Each window is resolved to a stable app id (see
    [App identity](#app-identity)).
  - Idle / active: the time since the last keyboard or mouse input
    (`GetLastInputInfo`); the person counts as idle after 60 s by default.
  - Lock / unlock: WTS session-change notifications.
  - Sound: whether the app in front is playing, from WASAPI audio sessions
    (see [Sound](#sound)).
- **Enforce** `inform`, `block`, `lock_out`, `grayscale`.
  - `inform`: a small always-on-top notice at the bottom right for a few
    seconds, saying which rule applies and until when.
  - `block`: closes every window of the app (sending `WM_CLOSE`), or, without
    `close`, minimises it; a window that won't close (one asking "save
    changes?") is minimised instead. A notice says why. At most one notice a
    minute per rule and app.
  - `lock_out`: keeps every window not on the allowlist minimised (sweeping
    twice a second), shows the notice, locks the workstation, and optionally
    turns the displays off. The Start menu, search, the taskbar and the lock
    screen are left reachable. Only explicit `app:` matchers in the allowlist
    are honoured; the node resolves categories, services and domains to apps
    before sending the directive.
  - `grayscale`: the whole screen is shown in grey through the Magnification
    full-screen colour effect. The effect belongs to this process — Windows
    drops it when the process ends — so nothing is written to the person's
    settings.
  - `screen_off` (device-wide): turns the displays off through the monitor
    power system command. Any input wakes them, as usual on Windows.

### App identity

Windows has no single notion of "which app owns this window", so
`killjoy-windows::identity` works it out (and is unit-tested on recorded data in
`testdata/windows-11-23h2.json`):

- A **classic program** is its executable's name without `.exe`, lower-cased
  (`firefox`, `notepad`).
- A **packaged (Store / MSIX) app** is its Application User Model ID
  (`Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`).
- Many packaged apps don't own their top-level window: it belongs to
  `ApplicationFrameHost.exe`, which hosts the real app in a child window. The
  real app is found through the first child window owned by another process,
  or, when it has none yet (minimised, suspended, starting), through the
  `AppUserModelID` property the frame window itself carries.
- The desktop, the taskbar and the other shell surfaces resolve to "no app in
  front".
- A process Windows won't let us open resolves to `unknown`.

### Sound

Idle time counts while the app in front plays sound (`docs/node.md`,
"Sound"). A thread of its own (`src/sys/audio.rs`) lists the audio sessions
of every active output device once a second through `IMMDeviceEnumerator`
and `IAudioSessionManager2`, with COM initialised for that thread only; the
foreground poll, twice a second, marks the foreground `audible` and reports
it again when that changes. The rules are in `src/sound.rs`, which is
portable and tested on Linux, and the matching is the same function Linux
uses (`killjoy_platform::sound`):

- A session is playing while its state is `AudioSessionStateActive`. An
  inactive or expired session isn't. The peak meter is not read, so a
  running session that is silent or muted counts, as on Linux.
- The system sounds session is left out.
- A session belongs to the window in front if its process is the window's
  process, or a descendant of it by the parent ids in a Toolhelp process
  snapshot (taken only when some session is playing). For a packaged app
  hosted by `ApplicationFrameHost.exe` the window's process is the hosted
  app's, not the host's.
- If the sessions can't be listed (the audio service is stopped), nothing is
  known to be playing, and the next second tries again.

Polling instead of session notifications keeps it to plain calls: being told
of changes needs COM callback objects registered on every session. A second's
delay is well inside the tracker's 30-second hold.

Known limits: Windows keeps a process's parent id after the parent exits and
reuses ids, so a stream can occasionally be taken as a window's descendant
when it isn't (which counts more, never less). While a packaged app's frame
has no hosted child window yet (the app is starting), the frame host's process
stands for it and the app's sessions don't match; once its window is up, they
do.

**Not yet run on Windows.** This was cross-built and its portable part
unit-tested on Linux only. To check it on the ThinkPad, in the desktop
session:

1. `scripts/windows-build.sh --tests`, copy `target-windows/dist/` over, and
   run the `killjoy-windows` test program: the portable sound tests run there
   too.
2. `killjoy-windows-probe observe` with nothing playing: every foreground line
   says `audible=false` and has a `pid`.
3. Play a video in a classic player (VLC or mpv, muted or with the volume at
   zero): the player's line says `audible=true` within a second or two.
   Pause it: `audible=false` within a second or two.
4. With the video playing, bring Notepad to the front: `audible=false`.
5. Play in a packaged app (Media Player, or Movies & TV): `audible=true`, and
   `pid` is the app's process, not `ApplicationFrameHost.exe`'s.
6. Play in Edge or Chrome with the extension not installed: `audible=true`
   (the sound comes from a child process of the browser).
7. In `killjoy-windows-service`, play a video, go idle past the idle timeout for
   a few minutes, and check that `killjoy usage` counts the idle minutes for the
   player; then pause it and check the count stops about 30 seconds later.
8. Stop the Windows Audio service (`net stop audiosrv`, as an administrator)
   while observing: `audible=false`, no errors; start it again and play: it
   comes back.

## What is not supported, and why

`killjoy-windows` reports these as `Outcome::Unsupported` and omits them from its
capabilities, so rules fall back to their next action:

- **`hold_notifications`** — Windows gives programs no supported way to turn on
  Do Not Disturb / focus assist or to hold other apps' notifications. The old
  `SHQueryUserNotificationState` is read-only, and the focus-assist APIs are
  not public.
- **`slow_network`** — needs a network filter (WFP / a filter driver) an
  administrator installs; Killjoy ships none.
- **`wait`, `intent`, `task`** — need an interactive prompt GUI, which isn't
  built yet (the same gap as on Linux).
- **`hide_section`** — Windows can't hide a region inside another program's
  window.
- **Observing other apps' notifications** — the only API is for packaged apps
  the person has granted listener access; an ordinary program can't.

Blocking a window of a program running **as administrator** fails when Killjoy
isn't elevated: Windows ignores `WM_CLOSE` and minimise requests across that
boundary (User Interface Privilege Isolation). The outcome says so.

### Outside the desktop session

A process that isn't in the signed-in desktop session — a Windows service
under session 0, or an SSH shell — has its own window station and sees no
windows and no input. `killjoy-windows` detects this (its window station isn't
`WinSta0`) and reports **everything** as unobservable and unenforceable,
rather than pretending. This is why the real service has to run in the user's
session (see [the service](#the-service)).

## The local API transport

The local API is served over a Unix socket on Linux. On Windows it is a named
pipe, `\\.\pipe\killjoy-<user>` (the account name, lower-cased and sanitised), so
`killjoy` and the MCP server work unchanged. The transport is chosen by target in
`killjoy-api` (`serve_pipe` beside `serve_unix`, and the client connects to a
pipe instead of a socket); `KILLJOY_SOCKET` / `--socket` override the name.

The pipe is created with a security descriptor that grants full access to the
account that runs the service and **nobody else** (`D:P(A;;GA;;;<user SID>)`),
and rejects clients from the network. `killjoy-api` builds the name and the SDDL
as plain strings (tested on any platform); `killjoy-windows` turns the SDDL into
the descriptor and makes the pipe instances. The first instance must be the
first on the machine, so a second service — or anything squatting on the name
— can't start.

The pipe lives in the global `\\.\pipe\` namespace, so `killjoy` can reach the
service from any session of the same user, including an SSH shell. Only
`killjoy-windows-service stop` must run in the desktop session, because it finds
the running service by its window.

## The service

`killjoy-windows-service` opens the node with `WindowsPlatform` and serves the
local API on the user's pipe and the loopback dashboard on `127.0.0.1:47310`,
in the foreground, until Ctrl+C, `killjoy-windows-service stop`, or the session
ends. It is what `killjoyd` will be on Windows, kept here until `killjoyd` grows a
Windows side.

```
killjoy-windows-service [--data-dir <dir>] [--pipe <name>] [--device-name <name>]
                     [--zone <IANA>] [--idle-ms <ms>]
                     [--dashboard-port <port> | --no-dashboard] [--dry-run]
killjoy-windows-service stop      # run in the desktop session
```

Defaults: data in `%LOCALAPPDATA%\Killjoy`, the pipe for `%USERNAME%`, the device
named after `%COMPUTERNAME%`, the system's time zone (via `iana-time-zone`),
and the loopback dashboard on `127.0.0.1:47310` (overridden by
`--dashboard-port` / `%KILLJOY_DASHBOARD_PORT%`, or disabled with `--no-dashboard`
/ `%KILLJOY_NO_DASHBOARD%=1`). It must run in the signed-in desktop session; from
anywhere else it starts but can enforce nothing and says so.

### The loopback dashboard

Like `killjoyd`, `killjoy-windows-service` binds its primary transport (the named
pipe) first, so a second instance fails before touching the running service's
loopback files, and then binds the loopback HTTP server on `127.0.0.1`
(non-fatal if the port is already taken).

Because `\\.\pipe\` is not a filesystem directory, `killjoy-api::loopback` keeps
`loopback-token` and `loopback-address` under `%LOCALAPPDATA%\Killjoy` for the
user's default pipe (or `%LOCALAPPDATA%\Killjoy\pipes\<name>` for a custom pipe).
Both files inherit the user profile directory's access list rather than Unix
mode bits. `killjoy open` reads both files and launches the default browser via
`rundll32 url.dll,FileProtocolHandler` (or prints the URL with `--print`).
Build `web/build` (`pnpm build` in `web/`) before running
`scripts/windows-build.sh` if you want the dashboard UI embedded in
`killjoy-windows-service.exe`; without it, the loopback API still serves and `/`
returns 503 with build instructions.

### What `killjoyd` needs to become the Windows service proper

`killjoy-windows-service` is a working foreground stand-in. A real Windows
deployment, built in `killjoyd` (not in this lane), needs:

1. **Run in the user's session at sign-in, not as a session-0 service.**
   Enforcement needs the interactive desktop, which a classic Windows service
   (session 0) can't touch. The natural home is a **per-user scheduled task**
   with trigger "At log on" (of that user), "Run only when the user is logged
   on", restart-on-failure — or an entry under `HKCU\…\Run`. `killjoyd` would gain
   a Windows path that registers/removes this task (e.g. `killjoyd install` /
   `uninstall`), mirroring what it does with systemd on Linux. No installer is
   needed for a single machine; `schtasks` / the Task Scheduler API is enough.
2. **Tamper resistance via a split design.** For a child who shouldn't be able
   to kill Killjoy, the per-user task isn't enough (the user can end it). The
   durable pattern is a **two-part** service: a session-0 Windows service
   running as `LocalSystem` that owns the data, the keys and the relay
   connection and can't be stopped without admin rights, plus a small per-user
   **agent** (the scheduled task above) that does only the observing and
   enforcing in the desktop and talks to the system service over the pipe
   (whose ACL would then allow both the user and `LocalSystem`). This is the
   shape `killjoyd` should grow; `killjoy-windows` already separates the platform
   (desktop-only) from the node (session-agnostic), so the split is mostly
   wiring in `killjoyd`.
3. **Data in `%LOCALAPPDATA%\Killjoy`** (already the service's default), or, for
   the system service, `%ProgramData%\Killjoy` with an ACL limiting it to the
   owning user and administrators.
4. **Autostart the desktop agent** and have it reconnect if the compositor…
   (on Windows, the shell / session) restarts — `killjoyd`'s `Supervised` wrapper
   already does the equivalent on Linux and would be reused.

An installer (MSI/MSIX, code signing, per-machine deployment) is explicitly
out of scope here.

## Building

Killjoy is cross-compiled for Windows from Linux; the remote build VM can't
cross-compile, so this is the one place the lane uses local `cargo`. The route
and a wrapper are in [`scripts/windows-build.sh`](../scripts/windows-build.sh):

- Target **`x86_64-pc-windows-msvc`** with
  [`cargo-xwin`](https://github.com/rust-cross/cargo-xwin), which downloads the
  MSVC CRT and Windows SDK into `~/.cache/cargo-xwin` on first use (this means
  accepting the Microsoft SDK licence). The linker is `lld-link` and the
  compiler driver `clang-cl`, both from the system `clang`/`lld` packages — no
  sudo, no Visual Studio, no Wine.
- A separate `CARGO_TARGET_DIR` (`target-windows/`, git-ignored) keeps Windows
  artifacts away from the Linux build. It is large (several GB); delete it when
  done.

```sh
rustup target add x86_64-pc-windows-msvc   # once
cargo install cargo-xwin                     # once
scripts/windows-build.sh                     # killjoy.exe, killjoy-windows-probe.exe, killjoy-windows-service.exe
scripts/windows-build.sh --release
scripts/windows-build.sh --tests             # also the test .exes, to run on Windows
scripts/windows-build.sh --check             # clippy for the Windows target
```

Everything that also compiles on Linux still goes through `rcargo`; only the
Windows target builds locally.

## The probe

`killjoy-windows-probe` mirrors `killjoy-linux-probe`, for trying the platform
without the whole service. Run it **in the desktop session** (from a service or
SSH it reports nothing is supported).

```
killjoy-windows-probe capabilities          # what this session can do, as JSON
killjoy-windows-probe windows               # every window with the app it resolves to
killjoy-windows-probe observe [--idle-ms N] [--timeout S] [--json]
killjoy-windows-probe enforce <action> [options]   # one directive; --dry-run to only record
```

`enforce` keeps running for a few seconds afterwards (`--hold`) so the notice,
a lock-out or a grey screen — all of which last only while the process runs —
can be seen.

## What was verified on a real machine

On Callum's Windows 11 ThinkPad (23H2), with cross-built binaries:

- The probe's capabilities, and app identity for a classic app (Notepad) and
  packaged apps resolved through `ApplicationFrameHost` (Calculator, Settings).
- Live foreground tracking across those apps including title changes, and idle
  then active from real inactivity and input.
- `block` on a throwaway Notepad window, with the notice shown
  (`crates/killjoy-windows/docs/notice-block.png`).
- `grayscale` on and off (`crates/killjoy-windows/docs/grayscale.png`), reverting
  with no lasting change; `screen_off`.
- `lock_out` with Calculator allow-listed: Notepad was minimised, Calculator
  stayed, the workstation locked, and the lock-out notice showed
  (`crates/killjoy-windows/docs/notice-lock-out.png`).
- The whole stack: `killjoy-windows-service` on a temporary data directory,
  `killjoy status`, `killjoy usage` showing real foreground time, a 0-second daily
  limit on Notepad enforced by the service (the directive and outcome are in
  its log), the rule retired, and the service stopped cleanly.

The Windows-only unit tests (app identity on recorded data, pipe name and ACL,
the restricted pipe actually serving the API, the idle and notice state
machines) run on Windows by copying the test binary built with
`scripts/windows-build.sh --tests`.
