# Linux packaging

This directory holds Linux packaging definitions and service files for Killjoy.

## What exists today

| Path | Purpose |
|---|---|
| `packaging/systemd/killjoyd.service` | systemd user unit for `killjoyd` (`Restart=always`). |
| `packaging/systemd/killjoy-guard.service` | systemd system unit for `killjoy-guard` (root network enforcement daemon; see `docs/linux-guard.md`). |
| `packaging/arch/PKGBUILD` | Arch Linux release package installing `killjoy`, `killjoyd`, and `killjoyd.service`. |
| `packaging/arch/PKGBUILD-git` | Arch Linux VCS (`-git`) package tracking `main`. |

### Arch Linux notes

- **Runtime dependencies are minimal:** `killjoy` and `killjoyd` link only `glibc` and `gcc-libs`. SQLite is bundled by `rusqlite`, TLS uses `rustls`, and Wayland/X11/D-Bus use pure-Rust protocol clients (`wayland-client`, `x11rb`, `zbus`).
- **Build-time web dashboard embed:** `crates/killjoy-api/build.rs` embeds `web/build` into `killjoyd` at compile time so the daemon serves the web dashboard with no separate static files on disk. Both `PKGBUILD`s therefore require `nodejs` and `pnpm` in `makedepends` and run `pnpm --dir web install --frozen-lockfile` in `prepare()` and `pnpm --dir web build` before `cargo build` in `build()`.
- **`options=('!lto')` is intentional:** Arch's default C/C++ `-flto=auto` breaks `cc`-compiled C crates (`libsqlite3-sys`, `ring`) when linked by `rustc`. Rust LTO is configured in `[profile.release]` in the root `Cargo.toml`.
- **Placeholders before AUR upload:** `url`, `source`, `sha256sums`, and `license` (`LicenseRef-undecided`, because Killjoy has not chosen a licence yet) must be filled in before submitting to the AUR.
- **Validating locally on Arch:**
  ```sh
  bash -n packaging/arch/PKGBUILD packaging/arch/PKGBUILD-git
  makepkg --printsrcinfo -p packaging/arch/PKGBUILD
  makepkg --printsrcinfo -p packaging/arch/PKGBUILD-git
  namcap packaging/arch/PKGBUILD packaging/arch/PKGBUILD-git
  ```

### Shell completions and man pages

`crates/killjoy-cli` already derives its CLI with `clap` (`Cli` in `crates/killjoy-cli/src/main.rs`), so generating shell completions and man pages is straightforward once the `killjoy-cli` lane is ready to add it:

1. Add `clap_complete = "4"` and (optionally) `clap_mangen = "0.2"` to `crates/killjoy-cli/Cargo.toml`.
2. Add a small module (e.g. `crates/killjoy-cli/src/completions.rs`) and two hidden subcommands on `Command`:
   - `#[command(hide = true)] Completions { shell: clap_complete::Shell }` calling `clap_complete::generate(shell, &mut Cli::command(), "killjoy", &mut std::io::stdout())`.
   - `#[command(hide = true)] Man { #[arg(long)] out_dir: PathBuf }` calling `clap_mangen::generate_to(Cli::command(), out_dir)`.
3. Uncomment the completion and man-page install lines in `packaging/arch/PKGBUILD` and `packaging/arch/PKGBUILD-git` (and add the matching install entries to future `.deb` packaging).

Note that `killjoy completions` runs the built binary at package time, which works for native builds; for cross-compiled packages, generate the files via a `build.rs` or a dedicated host `xtask` step instead.

## What a Debian package (`.deb`) would need

- **Packaging layout:** a `debian/` directory (or `cargo-deb` metadata in `Cargo.toml` for self-contained GitHub release `.deb`s):
  - `debian/control` with `Build-Depends: debhelper-compat (= 13), cargo, rustc (>= 1.89), nodejs, pnpm` (or prebuilt `web/build` assets) and `Depends: ${shlibs:Depends}, ${misc:Depends}`.
  - `debian/rules` building `web/` (`pnpm --dir web build`) before invoking `cargo build --release --frozen --bin killjoy --bin killjoyd` (using a vendored crate tarball via `cargo vendor`, since Debian buildds have no network access during builds).
  - `debian/killjoy.install` installing `usr/bin/killjoy`, `usr/bin/killjoyd`, `usr/lib/systemd/user/killjoyd.service`, shell completions (`/usr/share/bash-completion/completions/killjoy`, `/usr/share/zsh/vendor-completions/_killjoy`, `/usr/share/fish/vendor_completions.d/killjoy.fish`), and man pages.
  - `debian/copyright` in DEP-5 format (blocked on Killjoy choosing a licence).
  - `debian/changelog` maintained alongside `CHANGELOG.md`.
- **Systemd user unit:** Debian's `dh_installsystemduser` handles enabling/restarting `usr/lib/systemd/user/killjoyd.service` cleanly on install and upgrade.
- **SQLite choice:** Official Debian policy prefers dynamically linking `libsqlite3-dev` (`rusqlite` without `bundled`) rather than compiling bundled SQLite, whereas standalone release `.deb`s via `cargo-deb` can keep `bundled` for portability across Ubuntu LTS / Debian stable.

## What a Flatpak would need — and its limits

A Flatpak is **not a good fit for `killjoyd` itself**, though it could package a future desktop GUI client if Killjoy ships one:

- **Sandboxing vs. desktop observation/enforcement:** `killjoyd` needs direct access to compositor protocols (Hyprland IPC socket, `wlr-foreign-toplevel-management`, X11 root window/DPMS), `systemd-logind` over the system D-Bus, and spawning/signalling or locking windows across the whole desktop session. Flatpak's sandbox blocks these by design, and punching holes (`--socket=wayland`, `--socket=x11`, `--talk-name=org.freedesktop.login1`, `--filesystem=xdg-run/hypr`, `--talk-name=org.freedesktop.Flatpak`) defeats the sandbox and would be rejected by Flathub review.
- **Background service lifecycle:** Flatpak apps cannot install a standard `systemd --user` unit into `/usr/lib/systemd/user`; they rely on the Background portal (`org.freedesktop.portal.Background`), which is designed for foreground GUI apps requesting background autostart rather than a headless enforcement daemon.
- **Where Flatpak *could* fit:** A standalone desktop UI (or wrapper around the loopback dashboard) talking to a host-installed `killjoyd` over `$XDG_RUNTIME_DIR/killjoy/killjoy.sock` (exposed with `--filesystem=xdg-run/killjoy:ro` or loopback HTTP) could be packaged as a Flatpak with `org.freedesktop.Sdk.Extension.rust-stable` and vendored Cargo sources generated by `flatpak-cargo-generator`. For the core service itself, native distro packages (Arch, Debian/Ubuntu, Fedora RPM) remain the right target.
