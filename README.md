<img src="design/icons/killjoy.svg" width="56" height="56" alt="">

# Killjoy

Killjoy is free, open-source screen time software that lets you set and enforce limits across your devices.

> **Android app (closed test)** · [**Join the Google Group**](https://accounts.google.com/AccountChooser?continue=https%3A%2F%2Fgroups.google.com%2Fg%2Fkilljoy-android-testers%2Fabout), then [**opt in on Google Play**](https://play.google.com/apps/testing/day.killjoy) with the same account to get the download link.
>
> **Browser extension** · [**Install Killjoy from the Chrome Web Store**](https://chromewebstore.google.com/detail/killjoy-screen-time/fcogpoomfjeebnebnmddbbhcmgcnokhi)
>
> **Windows beta** · [**Download Killjoy Setup**](https://killjoy.day/download/windows) (x64, unsigned)
>
> **Linux beta** · [**Download AppImage**](https://killjoy.day/download/linux) · [Ubuntu / Debian](https://killjoy.day/download/deb) · [Fedora](https://killjoy.day/download/rpm) (x86-64)
>
> [Desktop installation and first block](docs/desktop.md) · No terminal or account required.

You can configure it in considerable detail, either yourself or through an AI agent using the Model Context Protocol (MCP). The most important setting is how long you’re prepared to wait for a change of heart to take effect.

Suppose you give yourself half an hour of YouTube a day and set a 24-hour delay on removing the limit. At 11:14 on Tuesday morning you discover that you need YouTube for work. You can ask to remove the limit immediately and it will come off at 11:14 on Wednesday morning. If you still have the same job by then, it may be worth making a more specific rule.

## What you can configure

- Block YouTube Shorts in the [browser](docs/browser.md) and leave the rest of YouTube alone. Given time, you’ll manage to waste just as much of it watching longer videos.
- Give yourself 45 minutes a day for the entire video category, shared across paired devices. Twenty minutes on your phone leaves 25 on your laptop.
- Restrict an app during working hours, only on weekdays, or only when you’re at a [place you’ve defined](docs/local-api.md#places-and-context).
- Build an exception into a block. You might allow yourself one ten-minute pass a week, require a wait each time, or nominate someone to approve a temporary unlock.

You choose the terms when you make the rule. A new block can take effect straight away. If you replace it with a more generous one, the old one keeps applying until its own removal terms are met.

## Give an agent control over MCP

Connect an MCP client such as Claude or ChatGPT to `https://mcp.killjoy.day/mcp`, or run `killjoy mcp` locally over stdio. Here are a few requests to try.

> What did I spend the most time on yesterday across all my devices? Please group it by service. I know it was Chrome.

> Set a daily limit of 30 minutes for Reddit across my devices. Make me wait a day to remove it.

> Explain how I’ve used up today’s allowance when I’ve only just opened my laptop.

With the [hosted connector](docs/connector.md) you choose what each agent can read and whether it can add blocks. You can let it propose changes for you to approve, or explicitly give it permission to loosen rules itself. The delay on removing a block still applies. You can even name an agent as the approver for a temporary unlock, which gives you someone to argue with at two in the morning.

The [local MCP server](docs/local-api.md#mcp) can add blocks and propose their removal. By default it won’t add a block that takes more than 24 hours to remove.

## What’s open source

The [rule engine](crates/killjoy-engine), [browser extension](extension), [sync relay](relay) and [MCP connector](connector) are all here under the [MIT licence](LICENSE). You can build your own client with the [local API](docs/local-api.md) or [TypeScript SDK](docs/sdk.md). You can also edit the source to let yourself back onto Reddit, although there’s a reasonable chance you’ll spend the evening getting the build to work instead.

You can use Killjoy on one computer without an account. If you sync devices, each evaluates your rules locally and the relay can’t read the encrypted event bodies. The hosted MCP connector holds its own keys, so its operator can read whatever you let that connection read.

## Try it

Start with the [desktop preview](docs/desktop.md) and an app you can afford to close. Choose **End immediately** for your first block. What Killjoy can see and enforce [varies by platform](docs/status.md), and it would be unfortunate to discover which bits work by locking yourself out of something important for a week.

For more detail, see the [rule model](docs/spec.md), [architecture](docs/architecture.md) and [wire protocol](docs/protocol.md).

## Linux development from source

Build `killjoyd` (the service) and `killjoy` (the command), put them on your `PATH`, and run the service under systemd:

```sh
cargo build --release -p killjoyd -p killjoy-cli
mkdir -p ~/.local/bin
install -m 755 target/release/killjoyd target/release/killjoy ~/.local/bin/
killjoy service install          # writes ~/.config/systemd/user/killjoyd.service, enables and starts it
killjoy status                   # what the service sees and can enforce
killjoy usage --by app           # today's use
killjoy limit --target category:video --per-day 45m --name Video
```

Rules take a day to retire unless you say otherwise (`--retire-delay`). [docs/linux.md](docs/linux.md) covers configuration, what each desktop supports, and troubleshooting.
