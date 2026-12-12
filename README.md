<img src="design/icons/killjoy.svg" width="56" height="56" alt="">

# Killjoy

A cross-device screen time system built around commitments you make ahead of time.

A service on each device logs usage, evaluates your rules and enforces them. A relay on Cloudflare syncs your devices but can't read what it carries. Apps and AI agents connect through an open API.

- [What it does and why](docs/spec.md)
- [Installing the desktop preview and trying a first block](docs/desktop.md)
- [Running it on Linux](docs/linux.md)
- [Wire protocol](docs/protocol.md)
- [Architecture](docs/architecture.md)
- [Status](docs/status.md)

Nothing here is released. Linux and Android come first.

## Linux development from source

Build `killjoyd` (the service) and `killjoy` (the command), put them on your `PATH`, and run the service under systemd:

```sh
cargo build --release -p killjoyd -p killjoy-cli
install -m 755 target/release/killjoyd target/release/killjoy ~/.local/bin/
killjoy service install          # writes ~/.config/systemd/user/killjoyd.service, enables and starts it
killjoy status                   # what the service sees and can enforce
killjoy usage --by app           # today's use
killjoy limit --target category:video --per-day 45m --name Video
```

Rules take a day to retire unless you say otherwise (`--retire-delay`). [docs/linux.md](docs/linux.md) covers configuration, what each desktop supports, and troubleshooting.

## Licence

MIT. See [LICENSE](LICENSE).
