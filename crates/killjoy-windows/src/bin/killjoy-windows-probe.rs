//! Manual probe for `killjoy-windows`: prints what the platform can do, streams
//! live observations, lists windows with the app each resolves to, or
//! applies one directive. The Windows counterpart of `killjoy-linux-probe`.

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("killjoy-windows-probe only does anything on Windows");
    std::process::ExitCode::FAILURE
}

#[cfg(windows)]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    probe::run().await
}

#[cfg(windows)]
mod probe {
    use std::time::Duration;

    use anyhow::{anyhow, bail, Context, Result};
    use killjoy_model::{Action, Matcher, RuleId};
    use killjoy_platform::{
        DeviceState, Directive, Enforcer, Observation, ObservationKind, Observer, Platform,
    };
    use killjoy_windows::WindowsPlatform;

    const DEFAULT_RULE_ID: &str = "r_aaaaaaaaaaaaaaaaaaaaaaaaaa";
    /// How long a live `enforce` stays running by default, so the notice it
    /// shows can be read. The notice, a lock-out and a grey screen all end
    /// with the process.
    const DEFAULT_HOLD_SECS: u64 = 9;

    pub async fn run() -> Result<()> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let Some(command) = args.first().map(String::as_str) else {
            print_usage();
            return Ok(());
        };
        match command {
            "-h" | "--help" | "help" => {
                print_usage();
                Ok(())
            }
            "capabilities" | "caps" => capabilities(),
            "windows" => windows(),
            "observe" => observe(&args[1..]).await,
            "enforce" => enforce(&args[1..]).await,
            other => bail!("unknown subcommand `{other}` (try --help)"),
        }
    }

    fn print_usage() {
        eprintln!(
            "\
killjoy-windows-probe - observe Windows activity and test one enforcement directive

Run it in the signed-in desktop session. From a service or over SSH it can see
no windows, and says so.

USAGE:
  killjoy-windows-probe capabilities
  killjoy-windows-probe windows
  killjoy-windows-probe observe [--idle-ms <ms>] [--max <n>] [--timeout <secs>] [--json]
  killjoy-windows-probe enforce <action> [options]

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
  --dry-run            Record what would happen without touching the desktop
  --hold <secs>        Keep running this long afterwards (default {DEFAULT_HOLD_SECS}, 0 in a dry
                       run). The notice, a lock-out and a grey screen last only
                       while the probe runs."
        );
    }

    fn capabilities() -> Result<()> {
        let platform = WindowsPlatform::detect();
        let out = serde_json::json!({
            "summary": platform.summary(),
            "support": platform.support(),
            "user_sid": killjoy_windows::current_user_sid().ok(),
            "capabilities": platform.capabilities(),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        Ok(())
    }

    /// Every window a person could be using, as Windows describes it, with
    /// the app id it resolves to. `docs` in the crate's test data were
    /// recorded with this.
    fn windows() -> Result<()> {
        let platform = WindowsPlatform::detect();
        let list: Vec<_> = platform
            .list_windows()
            .into_iter()
            .map(|(facts, in_front)| {
                serde_json::json!({
                    "expect": facts.foreground().map(|f| f.app).unwrap_or_else(|| "<none>".into()),
                    "in_front": in_front,
                    "system_surface": facts.is_system_surface(),
                    "facts": facts,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&list)?);
        Ok(())
    }

    fn value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a String> {
        *i += 1;
        args.get(*i)
            .ok_or_else(|| anyhow!("{flag} requires a value"))
    }

    async fn observe(args: &[String]) -> Result<()> {
        let mut idle_ms: Option<u32> = None;
        let mut max_events: Option<usize> = None;
        let mut timeout_secs: Option<u64> = None;
        let mut json = false;

        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--idle-ms" => {
                    idle_ms = Some(
                        value(args, &mut i, "--idle-ms")?
                            .parse()
                            .context("invalid --idle-ms")?,
                    )
                }
                "--max" => {
                    max_events = Some(
                        value(args, &mut i, "--max")?
                            .parse()
                            .context("invalid --max")?,
                    )
                }
                "--timeout" => {
                    timeout_secs = Some(
                        value(args, &mut i, "--timeout")?
                            .parse()
                            .context("invalid --timeout")?,
                    )
                }
                "--json" => json = true,
                other => bail!("unknown observe option `{other}`"),
            }
            i += 1;
        }

        let mut platform = WindowsPlatform::detect();
        if let Some(ms) = idle_ms {
            platform = platform.with_idle_timeout_ms(ms);
        }
        eprintln!(
            "{} | observe: {:?}",
            platform.summary(),
            platform.capabilities().observe
        );

        let mut stream = platform.start().await.context("failed to start observer")?;
        let deadline = timeout_secs.map(|s| tokio::time::Instant::now() + Duration::from_secs(s));
        let mut count = 0usize;
        loop {
            let timed_out = async {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            };
            let next = tokio::select! {
                _ = tokio::signal::ctrl_c() => None,
                _ = timed_out => None,
                observation = stream.next() => observation,
            };
            let Some(observation) = next else {
                break;
            };
            print_observation(&observation, json)?;
            count += 1;
            if max_events.is_some_and(|max| count >= max) {
                break;
            }
        }
        stream.stop();
        Ok(())
    }

    fn print_observation(observation: &Observation, json: bool) -> Result<()> {
        use std::io::Write;

        let at = observation.at.0;
        let mut out = std::io::stdout().lock();
        if json {
            writeln!(out, "{}", serde_json::to_string(observation)?)?;
        } else {
            match &observation.kind {
                ObservationKind::Foreground(Some(fg)) => writeln!(
                    out,
                    "[{at}] foreground app={:?} title={:?} pid={:?} audible={}",
                    fg.app, fg.title, fg.pid, fg.audible
                )?,
                ObservationKind::Foreground(None) => writeln!(out, "[{at}] foreground <none>")?,
                // Windows reports no mini viewer; printed for completeness.
                ObservationKind::Floating(viewer) => {
                    let app = viewer.as_ref().map(|fg| fg.app.as_str());
                    writeln!(out, "[{at}] mini viewer app={app:?}")?
                }
                ObservationKind::Idle => writeln!(out, "[{at}] idle")?,
                ObservationKind::Active => writeln!(out, "[{at}] active")?,
                ObservationKind::Locked => writeln!(out, "[{at}] locked")?,
                ObservationKind::Unlocked => writeln!(out, "[{at}] unlocked")?,
                ObservationKind::Notification { app } => {
                    writeln!(out, "[{at}] notification app={app:?}")?
                }
                ObservationKind::Context { key, value } => {
                    writeln!(out, "[{at}] context {key}={value:?}")?
                }
                ObservationKind::Location(Some(fix)) => writeln!(
                    out,
                    "[{at}] location lat={:.6} lon={:.6} accuracy_m={:?}",
                    fix.lat, fix.lon, fix.accuracy_m
                )?,
                ObservationKind::Location(None) => writeln!(out, "[{at}] location <unavailable>")?,
            }
        }
        // Output is usually redirected to a file that someone is following.
        out.flush()?;
        Ok(())
    }

    async fn enforce(args: &[String]) -> Result<()> {
        let Some(action) = args.first().map(String::as_str) else {
            bail!("enforce requires an action (try --help)");
        };

        let mut rule = RuleId::parse(DEFAULT_RULE_ID)?;
        let mut rule_name: Option<String> = None;
        let mut app: Option<String> = None;
        let mut title: Option<String> = None;
        let mut close = false;
        let mut dry_run = false;
        let mut screen_off = false;
        let mut hold: Option<u64> = None;
        let mut allow: Vec<Matcher> = Vec::new();
        let mut positional: Vec<String> = Vec::new();

        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--rule" => {
                    rule = RuleId::parse(value(args, &mut i, "--rule")?)
                        .context("invalid --rule id")?
                }
                "--rule-name" => rule_name = Some(value(args, &mut i, "--rule-name")?.clone()),
                "--app" => app = Some(value(args, &mut i, "--app")?.clone()),
                "--title" => title = Some(value(args, &mut i, "--title")?.clone()),
                "--hold" => {
                    hold = Some(
                        value(args, &mut i, "--hold")?
                            .parse()
                            .context("invalid --hold")?,
                    )
                }
                "--allow" => allow.push(Matcher::App(value(args, &mut i, "--allow")?.clone())),
                "--close" => close = true,
                "--dry-run" => dry_run = true,
                "--screen-off" => screen_off = true,
                other if other.starts_with("--") => bail!("unknown enforce option `{other}`"),
                other => positional.push(other.to_owned()),
            }
            i += 1;
        }

        let require_app = || -> Result<String> {
            app.clone()
                .ok_or_else(|| anyhow!("action `{action}` requires --app <id>"))
        };
        let on_off = |label: &str| -> Result<bool> {
            match positional.first().map(String::as_str) {
                Some("on" | "true" | "1") => Ok(true),
                Some("off" | "false" | "0") => Ok(false),
                Some(other) => bail!("expected `on` or `off` for `{label}`, got `{other}`"),
                None => bail!("`{label}` requires `on` or `off`"),
            }
        };

        let mut directive = match action {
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
            "grayscale" => Directive::device(rule, DeviceState::Grayscale(on_off("grayscale")?)),
            "screen-off" => Directive::device(rule, DeviceState::ScreenOff(on_off("screen-off")?)),
            "lock-out" => Directive::device(
                rule,
                DeviceState::LockOut {
                    active: on_off("lock-out")?,
                    allow,
                    screen_off,
                },
            ),
            "hold-notifications" => Directive::device(
                rule,
                DeviceState::HoldNotifications(on_off("hold-notifications")?),
            ),
            "slow-network" => {
                let raw = positional
                    .first()
                    .map(String::as_str)
                    .ok_or_else(|| anyhow!("`slow-network` requires <kbps> or `off`"))?;
                let kbps = match raw {
                    "off" => None,
                    raw => Some(raw.parse::<u32>().context("invalid kbps")?),
                };
                Directive::device(rule, DeviceState::SlowNetwork { kbps })
            }
            other => bail!("unknown action `{other}`"),
        };
        if let Some(name) = rule_name {
            directive = directive.with_rule_name(name);
        }
        if let Some(title) = title {
            directive = directive.with_title(title);
        }

        let detected = WindowsPlatform::detect();
        let (platform, log) = if dry_run {
            let (platform, log) = detected.into_dry_run();
            (platform, Some(log))
        } else {
            (detected, None)
        };
        let outcome = platform.apply(&directive).await;
        let mut out = serde_json::json!({
            "dry_run": dry_run,
            "summary": platform.summary(),
            "outcome": outcome,
            "receipt": directive.to_receipt(&outcome),
        });
        if let Some(log) = &log {
            out["recorded_steps"] = serde_json::to_value(log.snapshot())?;
        }
        println!("{}", serde_json::to_string_pretty(&out)?);

        let hold = hold.unwrap_or(if dry_run { 0 } else { DEFAULT_HOLD_SECS });
        if hold > 0 && outcome.is_enforced() {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = tokio::time::sleep(Duration::from_secs(hold)) => {}
            }
        }
        Ok(())
    }
}
