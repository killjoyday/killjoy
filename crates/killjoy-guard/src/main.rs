//! `killjoy-guard`: the daemon, its DNS worker, and the few commands around it.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context};
use killjoy_guard::client::{Client, ClientError, DEFAULT_SOCKET};
use killjoy_guard::config::{Config, DEFAULT_CONFIG_PATH};
use killjoy_guard::proto::{LockReason, Op, Reply, Restriction, Status, UninstallStep};
use killjoy_guard::{daemon, dns_worker, install};

const USAGE: &str = "\
killjoy-guard: network enforcement for Killjoy that outlives the user's service

  killjoy-guard run [--config FILE] [--dry-run]
      Run the guard. Normally started by systemd. With --dry-run it changes
      no firewall and runs no resolver.
  killjoy-guard status [--socket PATH] [--json]
      What stands for you, and why.
  killjoy-guard install --user UID [--user UID ...] [--allow HOST ...] [--root DIR]
      Install or upgrade the service (root). --allow names hosts that stay
      reachable in every lock-out: the relay.
  killjoy-guard recover --user UID [--minutes N] [--socket PATH]
      After a genuine fault (root): lift the guard's own lock-out for N
      minutes (default 60) and release leases that only silence is holding.
      Leases inside their hold stay. Recorded and shown to partners.
  killjoy-guard uninstall [--cancel] [--socket PATH] [--root DIR]
      Ask to remove the guard (root). The first call starts a delay; a call
      after the delay removes it. Recorded and shown to partners.
";

/// Command-line arguments: `--name value` pairs and bare `--flags`.
struct Arguments(Vec<String>);

impl Arguments {
    fn flag(&mut self, name: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|argument| argument != name);
        self.0.len() != before
    }

    fn values(&mut self, name: &str) -> anyhow::Result<Vec<String>> {
        let mut values = Vec::new();
        while let Some(at) = self.0.iter().position(|argument| argument == name) {
            if at + 1 >= self.0.len() {
                bail!("{name} needs a value");
            }
            self.0.remove(at);
            values.push(self.0.remove(at));
        }
        Ok(values)
    }

    fn value(&mut self, name: &str) -> anyhow::Result<Option<String>> {
        Ok(self.values(name)?.pop())
    }

    fn finish(self) -> anyhow::Result<()> {
        match self.0.first() {
            Some(extra) => bail!("unexpected argument {extra:?}\n\n{USAGE}"),
            None => Ok(()),
        }
    }
}

fn socket(arguments: &mut Arguments) -> anyhow::Result<PathBuf> {
    Ok(arguments
        .value("--socket")?
        .map_or_else(|| DEFAULT_SOCKET.into(), PathBuf::from))
}

fn duration(ms: u64) -> String {
    let minutes = ms.div_ceil(60_000);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

fn describe(restriction: &Restriction) -> String {
    let list = |domains: &[String]| match domains {
        [] => "nothing".to_owned(),
        [one] => one.clone(),
        [first, rest @ ..] => format!("{first} and {} more", rest.len()),
    };
    match restriction {
        Restriction::BlockDomains { domains } => format!("block {}", list(domains)),
        Restriction::SlowNetwork { kbps } => format!("slow the network to {kbps} kbit/s"),
        Restriction::LockOut { allow_domains } => {
            format!("lock out, except {}", list(allow_domains))
        }
    }
}

fn print_status(status: &Status) {
    println!("Killjoy guard, user {}", status.uid);
    match status.locked {
        Some(LockReason::Silence) => println!(
            "  Network limited to the always-allowed hosts: killjoyd has been silent for {}.\n  \
             It lifts when killjoyd is running again: systemctl --user start killjoyd",
            duration(status.silent_ms.unwrap_or(0))
        ),
        Some(LockReason::StateLost) => println!(
            "  Network limited to the always-allowed hosts: the guard's saved state was lost.\n  \
             It lifts when killjoyd next reports in."
        ),
        Some(LockReason::Full) => println!(
            "  Network limited to the always-allowed hosts: more restrictions were asked for\n  \
             than the guard can hold."
        ),
        None => {
            if let Some(silent) = status.silent_ms {
                println!("  killjoyd has been silent for {}.", duration(silent));
            }
        }
    }
    if status.leases.is_empty() {
        println!("  Nothing is restricted.");
    }
    for lease in &status.leases {
        let hold = match (lease.held_ms, lease.asserted) {
            (0, _) => "until killjoyd drops it".to_owned(),
            (ms, true) => format!("held for at least {}", duration(ms)),
            (ms, false) => format!("no longer asked for; held for another {}", duration(ms)),
        };
        println!("  {}: {hold}", describe(&lease.restriction));
    }
    if status.events_waiting > 0 {
        println!(
            "  {} records waiting for killjoyd to publish.",
            status.events_waiting
        );
    }
    if let Some(ms) = status.uninstall_allowed_in_ms {
        println!("  An uninstall was asked for; allowed in {}.", duration(ms));
    }
}

fn run(mut arguments: Arguments) -> anyhow::Result<ExitCode> {
    let command = if arguments.0.is_empty() {
        String::new()
    } else {
        arguments.0.remove(0)
    };
    match command.as_str() {
        "run" => {
            let path = arguments
                .value("--config")?
                .unwrap_or_else(|| DEFAULT_CONFIG_PATH.to_owned());
            let dry_run = arguments.flag("--dry-run");
            arguments.finish()?;
            let config = Config::load(Path::new(&path))?;
            let exe = std::env::current_exe().context("finding this program")?;
            let options = if dry_run {
                daemon::Options::dry_run(&config)
            } else {
                daemon::Options::live(&config, exe)
            };
            let status = daemon::run(config, options)?;
            Ok(ExitCode::from(status))
        }
        "dns-worker" => {
            arguments.finish()?;
            dns_worker::run()?;
            Ok(ExitCode::SUCCESS)
        }
        "status" => {
            let socket = socket(&mut arguments)?;
            let json = arguments.flag("--json");
            arguments.finish()?;
            let status = Client::connect(&socket)?.status()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                print_status(&status);
            }
            Ok(ExitCode::SUCCESS)
        }
        "install" => {
            let users = arguments
                .values("--user")?
                .iter()
                .map(|uid| uid.parse().with_context(|| format!("not a uid: {uid}")))
                .collect::<anyhow::Result<Vec<u32>>>()?;
            let options = install::Install {
                root: arguments
                    .value("--root")?
                    .unwrap_or_else(|| "/".into())
                    .into(),
                users,
                always_allow: arguments.values("--allow")?,
                program: std::env::current_exe().context("finding this program")?,
            };
            arguments.finish()?;
            for line in install::install(&options)? {
                println!("{line}");
            }
            Ok(ExitCode::SUCCESS)
        }
        "recover" => {
            let socket = socket(&mut arguments)?;
            let uid = arguments
                .value("--user")?
                .context("recover needs --user UID")?
                .parse()
                .context("not a uid")?;
            let minutes = match arguments.value("--minutes")? {
                Some(minutes) => minutes.parse().context("not a number of minutes")?,
                None => 60,
            };
            arguments.finish()?;
            match Client::connect(&socket)?.call(Op::Recover { uid, minutes })? {
                Reply::Recovered { released } => println!(
                    "The guard's own lock-out is lifted for user {uid} for {minutes} min; \
                     {released} leases released. This was recorded."
                ),
                other => bail!("unexpected answer: {other:?}"),
            }
            Ok(ExitCode::SUCCESS)
        }
        "uninstall" => {
            let socket = socket(&mut arguments)?;
            let root: PathBuf = arguments
                .value("--root")?
                .unwrap_or_else(|| "/".into())
                .into();
            let cancel = arguments.flag("--cancel");
            arguments.finish()?;
            uninstall(&socket, &root, cancel)?;
            Ok(ExitCode::SUCCESS)
        }
        "" | "help" | "--help" | "-h" => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        other => bail!("unknown command {other:?}\n\n{USAGE}"),
    }
}

fn uninstall(socket: &Path, root: &Path, cancel: bool) -> anyhow::Result<()> {
    let ask = |step| -> anyhow::Result<(Option<u64>, bool)> {
        match Client::connect(socket)?.call(Op::Uninstall { step })? {
            Reply::Uninstall {
                allowed_in_ms,
                finished,
            } => Ok((allowed_in_ms, finished)),
            other => bail!("unexpected answer: {other:?}"),
        }
    };
    if cancel {
        ask(UninstallStep::Cancel)?;
        println!("The uninstall is called off. This was recorded.");
        return Ok(());
    }
    match ask(UninstallStep::Request) {
        Ok((Some(0), _)) => {
            let (_, finished) = ask(UninstallStep::Finish)?;
            if !finished {
                bail!("the guard didn't agree to go");
            }
        }
        Ok((left, _)) => {
            println!(
                "The guard can be removed in {}. Run this again then, or --cancel. \
                 This was recorded.",
                duration(left.unwrap_or(0))
            );
            return Ok(());
        }
        // Nothing is running to keep the delay, so there is nothing to wait for.
        Err(error)
            if matches!(
                error.downcast_ref::<ClientError>(),
                Some(ClientError::Io(_))
            ) =>
        {
            println!("The guard isn't running; removing its files.");
        }
        Err(error) => return Err(error),
    }
    for line in install::remove(root)? {
        println!("{line}");
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Arguments(std::env::args().skip(1).collect())) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("killjoy-guard: {error:#}");
            ExitCode::FAILURE
        }
    }
}
