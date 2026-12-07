<img src="design/icons/mast.svg" width="56" height="56" alt="">

# Mast

A cross-device screen time system built around commitments you make ahead of time.

A service on each device logs usage, evaluates your rules and enforces them. A relay on Cloudflare syncs your devices but can't read what it carries. Apps and AI agents connect through an open API.

- [What it does and why](docs/spec.md)
- [Running it on Linux](docs/linux.md)
- [Wire protocol](docs/protocol.md)
- [Architecture](docs/architecture.md)
- [Status](docs/status.md)

Nothing here is released. Linux and Android come first.

## Quick start on Linux

Build `mastd` (the service) and `mast` (the command), put them on your `PATH`, and run the service under systemd:

```sh
cargo build --release -p mastd -p mast-cli
install -m 755 target/release/mastd target/release/mast ~/.local/bin/
mast service install          # writes ~/.config/systemd/user/mastd.service, enables and starts it
mast status                   # what the service sees and can enforce
mast usage --by app           # today's use
mast limit --target category:video --per-day 45m --name Video
```

Rules take a day to retire unless you say otherwise (`--retire-delay`). [docs/linux.md](docs/linux.md) covers configuration, what each desktop supports, and troubleshooting.
