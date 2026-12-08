//! Manual probe binary for `killjoy-linux`.
//!
//! Prints live observations as they happen, inspects detected capabilities, or
//! applies a single directive from the command line.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use killjoy_linux::LinuxPlatform;
use killjoy_model::{Action, Matcher, RuleId};
use killjoy_platform::{
    DeviceState, Directive, Enforcer, Observation, ObservationKind, Observer, Platform,
};

const DEFAULT_RULE_ID: &str = "r_aaaaaaaaaaaaaaaaaaaaaaaaaa";

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return Ok(());
    };

    match cmd {
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        "capabilities" | "caps" => run_capabilities().await,
        "observe" => run_observe(&args[1..]).await,
        "enforce" => run_enforce(&args[1..]).await,
        "sound" => run_sound(&args[1..]).await,
        other => bail!("unknown subcommand `{other}` (try --help)"),
    }
}

fn print_usage() {
    eprintln!(
        "\
killjoy-linux-probe - observe Linux activity and test one enforcement directive

USAGE:
  killjoy-linux-probe capabilities
  killjoy-linux-probe observe [--idle-ms <ms>] [--max <n>] [--timeout <secs>] [--json]
  killjoy-linux-probe enforce <action> [options]
  killjoy-linux-probe sound [--timeout <secs>] [--front-pid <pid>]   (what is playing)

ENFORCE ACTIONS:
  inform --app <id>
  block --app <id> [--title <exact>] [--close]
  wait <seconds> --app <id>
  intent --app <id>
  task <kind> --app <id>
  hide-section --app <id>
  grayscale <on|off>
  screen-off <on|off>
  lock-out <on|off> [--allow <app>]... [--screen-off]
  hold-notifications <on|off>
  slow-network <kbps|off>

COMMON ENFORCE OPTIONS:
  --rule <rule_id>     RuleId (default: {DEFAULT_RULE_ID})
  --rule-name <name>   Human-readable rule name
  --dry-run            Record what would happen without touching the desktop"
    );
}

async fn run_capabilities() -> Result<()> {
    let platform = LinuxPlatform::detect().await;
    let caps = platform.capabilities();
    let gaps = platform.capability_gaps();
    let probe = platform.session_probe();
    let out = serde_json::json!({
        "backend": platform.backend().name(),
        "summary": platform.backend_summary(),
        "probe": {
            "wayland_wlr_foreign_toplevel": probe.wayland.wlr_foreign_toplevel,
            "wayland_ext_foreign_toplevel_list": probe.wayland.ext_foreign_toplevel_list,
            "wayland_ext_idle_notify": probe.wayland.ext_idle_notify,
            "wayland_wlr_output_power": probe.wayland.wlr_output_power,
            "x11_screensaver": probe.x11_screensaver,
            "x11_dpms": probe.x11_dpms,
            "kwin_scripting_available": probe.kwin_scripting_available,
            "gnome_extension_state": probe.gnome_extension.as_str(),
            "mutter_idle_available": probe.mutter_idle_available,
            "screensaver_lock_available": probe.screensaver_lock_available,
            "logind_available": probe.logind_available,
            "notifications_available": probe.notifications_available,
        },
        "capabilities": caps,
        "capability_gaps": gaps,
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

async fn run_observe(args: &[String]) -> Result<()> {
    let mut idle_ms: Option<u32> = None;
    let mut max_events: Option<usize> = None;
    let mut timeout_secs: Option<u64> = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--idle-ms" => {
                i += 1;
                idle_ms = Some(
                    args.get(i)
                        .ok_or_else(|| anyhow!("--idle-ms requires a value"))?
                        .parse()
                        .context("invalid --idle-ms")?,
                );
            }
            "--max" => {
                i += 1;
                max_events = Some(
                    args.get(i)
                        .ok_or_else(|| anyhow!("--max requires a value"))?
                        .parse()
                        .context("invalid --max")?,
                );
            }
            "--timeout" => {
                i += 1;
                timeout_secs = Some(
                    args.get(i)
                        .ok_or_else(|| anyhow!("--timeout requires a value"))?
                        .parse()
                        .context("invalid --timeout")?,
                );
            }
            "--json" => json = true,
            other => bail!("unknown observe option `{other}`"),
        }
        i += 1;
    }

    let mut platform = LinuxPlatform::detect().await;
    if let Some(ms) = idle_ms {
        platform = platform.with_idle_timeout_ms(ms);
    }

    eprintln!(
        "backend: {} | observe: {:?}",
        platform.backend_summary(),
        platform.capabilities().observe
    );

    let mut stream = platform.start().await.context("failed to start observer")?;
    let mut count = 0usize;

    let deadline = timeout_secs.map(|s| tokio::time::Instant::now() + Duration::from_secs(s));

    loop {
        let next_obs = if let Some(dl) = deadline {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => None,
                _ = tokio::time::sleep_until(dl) => None,
                obs = stream.next() => obs,
            }
        } else {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => None,
                obs = stream.next() => obs,
            }
        };

        let Some(obs) = next_obs else {
            break;
        };

        print_observation(&obs, json)?;
        count += 1;
        if let Some(max) = max_events {
            if count >= max {
                break;
            }
        }
    }

    stream.stop();
    Ok(())
}

/// Prints what the sound server says is playing, each time it changes, for
/// `--timeout` seconds (default 10). With `--front-pid`, also whether a
/// window owned by that process would count as playing sound.
async fn run_sound(args: &[String]) -> Result<()> {
    let mut seconds: u64 = 10;
    let mut front_pid: Option<u32> = None;
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let value = rest
            .next()
            .ok_or_else(|| anyhow!("{flag} requires a value"))?;
        match flag.as_str() {
            "--timeout" => seconds = value.parse()?,
            "--front-pid" => front_pid = Some(value.parse()?),
            other => bail!("unknown option `{other}`"),
        }
    }
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut streams = killjoy_linux::sound::spawn_watcher(stop_rx);
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(seconds));
    tokio::pin!(deadline);
    loop {
        let snapshot = streams.borrow_and_update().clone();
        let front = front_pid.map(|pid| {
            let window = killjoy_platform::Foreground {
                pid: Some(pid),
                ..Default::default()
            };
            killjoy_platform::sound::front_is_playing(
                &window,
                snapshot.as_deref().unwrap_or_default(),
                killjoy_linux::sound::proc_parent,
            )
        });
        println!(
            "{} front_playing={:?}",
            serde_json::to_string(&snapshot)?,
            front
        );
        tokio::select! {
            changed = streams.changed() => if changed.is_err() { break },
            _ = &mut deadline => break,
        }
    }
    let _ = stop_tx.send(true);
    Ok(())
}

fn print_observation(obs: &Observation, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(obs)?);
        return Ok(());
    }
    match &obs.kind {
        ObservationKind::Foreground(Some(fg)) => {
            println!(
                "[{}] foreground app={:?} title={:?} domain={:?} pid={:?} audible={}",
                obs.at.0, fg.app, fg.title, fg.domain, fg.pid, fg.audible
            );
        }
        ObservationKind::Foreground(None) => {
            println!("[{}] foreground <none>", obs.at.0);
        }
        // No Linux desktop reports a mini viewer; printed for completeness.
        ObservationKind::Floating(viewer) => {
            let app = viewer.as_ref().map(|fg| fg.app.as_str());
            println!("[{}] mini viewer app={:?}", obs.at.0, app);
        }
        ObservationKind::Idle => println!("[{}] idle", obs.at.0),
        ObservationKind::Active => println!("[{}] active", obs.at.0),
        ObservationKind::Locked => println!("[{}] locked", obs.at.0),
        ObservationKind::Unlocked => println!("[{}] unlocked", obs.at.0),
        ObservationKind::Notification { app } => {
            println!("[{}] notification app={:?}", obs.at.0, app);
        }
        ObservationKind::Context { key, value } => {
            println!("[{}] context {}={:?}", obs.at.0, key, value);
        }
        ObservationKind::Location(Some(fix)) => {
            println!(
                "[{}] location lat={:.6} lon={:.6} accuracy_m={:?}",
                obs.at.0, fix.lat, fix.lon, fix.accuracy_m
            );
        }
        ObservationKind::Location(None) => {
            println!("[{}] location <unavailable>", obs.at.0);
        }
    }
    Ok(())
}

async fn run_enforce(args: &[String]) -> Result<()> {
    let Some(action_arg) = args.first().map(String::as_str) else {
        bail!("enforce requires an action (try --help)");
    };

    let mut rule = RuleId::parse(DEFAULT_RULE_ID)?;
    let mut rule_name: Option<String> = None;
    let mut app: Option<String> = None;
    let mut title: Option<String> = None;
    let mut close = false;
    let mut dry_run = false;
    let mut screen_off = false;
    let mut allow: Vec<Matcher> = Vec::new();
    let mut positional: Vec<String> = Vec::new();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--rule" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| anyhow!("--rule requires a value"))?;
                rule = RuleId::parse(raw).context("invalid --rule id")?;
            }
            "--rule-name" => {
                i += 1;
                rule_name = Some(
                    args.get(i)
                        .ok_or_else(|| anyhow!("--rule-name requires a value"))?
                        .clone(),
                );
            }
            "--app" => {
                i += 1;
                app = Some(
                    args.get(i)
                        .ok_or_else(|| anyhow!("--app requires a value"))?
                        .clone(),
                );
            }
            "--title" => {
                i += 1;
                title = Some(
                    args.get(i)
                        .ok_or_else(|| anyhow!("--title requires a value"))?
                        .clone(),
                );
            }
            "--close" => close = true,
            "--dry-run" => dry_run = true,
            "--screen-off" => screen_off = true,
            "--allow" => {
                i += 1;
                let allowed = args
                    .get(i)
                    .ok_or_else(|| anyhow!("--allow requires an app id"))?;
                allow.push(Matcher::App(allowed.clone()));
            }
            other if other.starts_with("--") => bail!("unknown enforce option `{other}`"),
            other => positional.push(other.to_owned()),
        }
        i += 1;
    }

    let require_app = || -> Result<String> {
        app.clone()
            .ok_or_else(|| anyhow!("action `{action_arg}` requires --app <id>"))
    };

    let parse_on_off = |label: &str| -> Result<bool> {
        let raw = positional
            .first()
            .map(String::as_str)
            .ok_or_else(|| anyhow!("`{label}` requires `on` or `off`"))?;
        match raw {
            "on" | "true" | "1" => Ok(true),
            "off" | "false" | "0" => Ok(false),
            _ => bail!("expected `on` or `off` for `{label}`, got `{raw}`"),
        }
    };

    let mut directive = match action_arg {
        "inform" => Directive::app(rule, require_app()?, Action::Inform),
        "block" => Directive::app(rule, require_app()?, Action::Block { close }),
        "wait" => {
            let seconds: u32 = positional
                .first()
                .ok_or_else(|| anyhow!("`wait` requires <seconds>"))?
                .parse()
                .context("invalid wait seconds")?;
            Directive::app(rule, require_app()?, Action::Wait { seconds })
        }
        "intent" => Directive::app(rule, require_app()?, Action::Intent),
        "task" => {
            let kind = positional
                .first()
                .ok_or_else(|| anyhow!("`task` requires <kind>"))?
                .clone();
            Directive::app(rule, require_app()?, Action::Task { kind })
        }
        "hide-section" => Directive::app(rule, require_app()?, Action::HideSection),
        "grayscale" => Directive::device(rule, DeviceState::Grayscale(parse_on_off("grayscale")?)),
        "screen-off" => {
            Directive::device(rule, DeviceState::ScreenOff(parse_on_off("screen-off")?))
        }
        "lock-out" => {
            let active = parse_on_off("lock-out")?;
            Directive::device(
                rule,
                DeviceState::LockOut {
                    active,
                    allow,
                    screen_off,
                },
            )
        }
        "hold-notifications" => Directive::device(
            rule,
            DeviceState::HoldNotifications(parse_on_off("hold-notifications")?),
        ),
        "slow-network" => {
            let raw = positional
                .first()
                .map(String::as_str)
                .ok_or_else(|| anyhow!("`slow-network` requires <kbps> or `off`"))?;
            let kbps = if raw == "off" {
                None
            } else {
                Some(raw.parse::<u32>().context("invalid kbps")?)
            };
            Directive::device(rule, DeviceState::SlowNetwork { kbps })
        }
        other => bail!("unknown action `{other}`"),
    };

    if let Some(name) = rule_name {
        directive = directive.with_rule_name(name);
    }
    if let Some(t) = title {
        directive = directive.with_title(t);
    }

    let detected = LinuxPlatform::detect().await;
    if dry_run {
        let (platform, log) = detected.into_dry_run();
        let outcome = platform.apply(&directive).await;
        let receipt = directive.to_receipt(&outcome);
        let out = serde_json::json!({
            "dry_run": true,
            "backend": platform.backend().name(),
            "outcome": outcome,
            "receipt": receipt,
            "recorded_actions": log.snapshot(),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        let outcome = detected.apply(&directive).await;
        let receipt = directive.to_receipt(&outcome);
        let out = serde_json::json!({
            "dry_run": false,
            "backend": detected.backend().name(),
            "outcome": outcome,
            "receipt": receipt,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    }

    Ok(())
}
