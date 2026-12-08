//! `killjoy guard`: thin wrapper around the privileged `killjoy-guard` binary.
//!
//! `killjoy-guard` enforces per-user network restrictions and holds leases across
//! `killjoyd` stops and crashes. `status` works as the managed user without
//! `killjoyd` running; `install`, `recover` and `uninstall` require root.
//!
//! Recovery (`killjoy guard recover`) is for genuine faults when `killjoyd` cannot
//! start: it lifts only the guard's own lock-outs (silence, lost state, full
//! lease table) and releases leases held only by silence. It never touches a
//! lease inside its hold, requires root, and is recorded as a `tamper` event.

#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::process::Command;

#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::{bail, Result};
#[cfg(target_os = "linux")]
use killjoy_api::client::Client;

use crate::GuardCommand;

pub async fn run(
    command: GuardCommand,
    killjoyd_socket: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (command, killjoyd_socket, json);
        bail!("killjoy guard is only supported on Linux");
    }

    #[cfg(target_os = "linux")]
    run_linux(command, killjoyd_socket, json).await
}

#[cfg(target_os = "linux")]
async fn run_linux(
    command: GuardCommand,
    killjoyd_socket: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let (guard_bin, args) = build_args(command, killjoyd_socket, json).await?;
    let program = match guard_bin {
        Some(path) => path,
        None => find_guard_bin()?,
    };
    let status = Command::new(&program)
        .args(&args)
        .status()
        .with_context(|| format!("running {}", program.display()))?;
    if !status.success() {
        bail!(
            "{} {} exited with {status}",
            program.display(),
            args.join(" ")
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
async fn build_args(
    command: GuardCommand,
    killjoyd_socket: Option<PathBuf>,
    json: bool,
) -> Result<(Option<PathBuf>, Vec<String>)> {
    match command {
        GuardCommand::Status {
            guard_socket,
            guard_bin,
        } => {
            let mut args = vec!["status".to_owned()];
            if let Some(socket) = guard_socket {
                args.push("--socket".to_owned());
                args.push(path_arg(&socket)?);
            }
            if json {
                args.push("--json".to_owned());
            }
            Ok((guard_bin, args))
        }
        GuardCommand::Install {
            mut users,
            mut allow,
            root,
            guard_bin,
        } => {
            if users.is_empty() {
                let uid = default_target_uid().context(
                    "couldn't determine which user uid to manage; pass --user UID \
                     (or run via sudo as your desktop user)",
                )?;
                users.push(uid);
            }
            if allow.is_empty() {
                if let Some(host) = detect_relay_host(killjoyd_socket, users.first().copied()).await
                {
                    allow.push(host);
                }
            }
            let mut args = vec!["install".to_owned()];
            for uid in users {
                args.push("--user".to_owned());
                args.push(uid.to_string());
            }
            for host in allow {
                args.push("--allow".to_owned());
                args.push(host);
            }
            if let Some(root) = root {
                args.push("--root".to_owned());
                args.push(path_arg(&root)?);
            }
            Ok((guard_bin, args))
        }
        GuardCommand::Recover {
            user,
            minutes,
            guard_socket,
            guard_bin,
        } => {
            let uid = match user {
                Some(uid) => uid,
                None => default_target_uid()
                    .context("recover needs --user UID (or run via sudo as the managed user)")?,
            };
            let mut args = vec![
                "recover".to_owned(),
                "--user".to_owned(),
                uid.to_string(),
                "--minutes".to_owned(),
                minutes.to_string(),
            ];
            if let Some(socket) = guard_socket {
                args.push("--socket".to_owned());
                args.push(path_arg(&socket)?);
            }
            Ok((guard_bin, args))
        }
        GuardCommand::Uninstall {
            cancel,
            guard_socket,
            root,
            guard_bin,
        } => {
            let mut args = vec!["uninstall".to_owned()];
            if cancel {
                args.push("--cancel".to_owned());
            }
            if let Some(socket) = guard_socket {
                args.push("--socket".to_owned());
                args.push(path_arg(&socket)?);
            }
            if let Some(root) = root {
                args.push("--root".to_owned());
                args.push(path_arg(&root)?);
            }
            Ok((guard_bin, args))
        }
    }
}

#[cfg(target_os = "linux")]
fn path_arg(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .with_context(|| format!("path is not valid UTF-8: {}", path.display()))
}

/// Finds `killjoy-guard`: next to `killjoy`, in `/usr/local/bin/killjoy-guard`, or on `PATH`.
#[cfg(target_os = "linux")]
fn find_guard_bin() -> Result<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("killjoy-guard")))
        .filter(|path| path.is_file());
    let installed = PathBuf::from("/usr/local/bin/killjoy-guard");
    let installed = installed.is_file().then_some(installed);
    let on_path = || {
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("killjoy-guard"))
                .find(|path| path.is_file())
        })
    };
    beside.or(installed).or_else(on_path).context(
        "can't find killjoy-guard next to killjoy, in /usr/local/bin, or on PATH; pass --guard-bin",
    )
}

/// The non-root user uid to manage by default: `$SUDO_UID` when invoked under
/// `sudo`, otherwise the current real uid read from `/proc/self/status`.
#[cfg(target_os = "linux")]
fn default_target_uid() -> Option<u32> {
    if let Ok(raw) = std::env::var("SUDO_UID") {
        if let Ok(uid) = raw.trim().parse::<u32>() {
            if uid != 0 {
                return Some(uid);
            }
        }
    }
    let uid = current_uid_from_proc()?;
    (uid != 0).then_some(uid)
}

#[cfg(target_os = "linux")]
fn current_uid_from_proc() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_real_uid(&status)
}

#[cfg(any(target_os = "linux", test))]
fn parse_real_uid(proc_status: &str) -> Option<u32> {
    proc_status.lines().find_map(|line| {
        let rest = line.strip_prefix("Uid:")?;
        rest.split_whitespace().next()?.parse().ok()
    })
}

/// Asks `killjoyd` for the account's relay URL and extracts its host name so
/// `killjoy-guard install` always allows the relay in lock-outs.
#[cfg(target_os = "linux")]
async fn detect_relay_host(killjoyd_socket: Option<PathBuf>, uid: Option<u32>) -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(socket) = killjoyd_socket {
        candidates.push(socket);
    } else {
        if let Ok(client) = Client::from_env() {
            if let Ok(status) = client.status().await {
                return status
                    .account
                    .as_ref()
                    .and_then(|a| extract_relay_host(&a.relay));
            }
        }
        if let Some(uid) = uid {
            candidates.push(PathBuf::from(format!(
                "/run/user/{uid}/killjoy/killjoy.sock"
            )));
        }
    }
    for path in candidates {
        if !path.exists() {
            continue;
        }
        if let Ok(status) = Client::new(path).status().await {
            return status
                .account
                .as_ref()
                .and_then(|a| extract_relay_host(&a.relay));
        }
    }
    None
}

/// Extracts a DNS host name from a relay URL (such as `https://relay.example.net/v1`),
/// skipping bare IPs and single-label hosts like `localhost`.
#[cfg(any(target_os = "linux", test))]
fn extract_relay_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, after)| after).unwrap_or(url);
    let authority = rest.split('/').next()?;
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    if host_port.starts_with('[') {
        // IPv6 literal, not a domain name.
        return None;
    }
    let host = host_port
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(host_port)
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    if host.split('.').count() < 2 {
        return None;
    }
    Some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_domain_host_from_relay_urls() {
        assert_eq!(
            extract_relay_host("https://relay.killjoy.day"),
            Some("relay.killjoy.day".to_owned())
        );
        assert_eq!(
            extract_relay_host("https://Relay.Example.NET:8443/v1"),
            Some("relay.example.net".to_owned())
        );
        assert_eq!(extract_relay_host("http://127.0.0.1:8793"), None);
        assert_eq!(extract_relay_host("http://[::1]:8793"), None);
        assert_eq!(extract_relay_host("http://localhost:8793"), None);
    }

    #[test]
    fn parses_real_uid_from_proc_status() {
        let sample = "Name:\tkilljoy\nUmask:\t0022\nUid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_real_uid(sample), Some(1000));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn builds_expected_arguments_for_each_subcommand() {
        let (_, args) = build_args(
            GuardCommand::Status {
                guard_socket: Some(PathBuf::from("/tmp/g.sock")),
                guard_bin: None,
            },
            None,
            true,
        )
        .await
        .unwrap();
        assert_eq!(args, vec!["status", "--socket", "/tmp/g.sock", "--json"]);

        let (_, args) = build_args(
            GuardCommand::Install {
                users: vec![1000],
                allow: vec!["relay.example.net".into()],
                root: Some(PathBuf::from("/mnt/root")),
                guard_bin: None,
            },
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            args,
            vec![
                "install",
                "--user",
                "1000",
                "--allow",
                "relay.example.net",
                "--root",
                "/mnt/root"
            ]
        );

        let (_, args) = build_args(
            GuardCommand::Recover {
                user: Some(1000),
                minutes: 90,
                guard_socket: Some(PathBuf::from("/run/g.sock")),
                guard_bin: None,
            },
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            args,
            vec![
                "recover",
                "--user",
                "1000",
                "--minutes",
                "90",
                "--socket",
                "/run/g.sock"
            ]
        );

        let (_, args) = build_args(
            GuardCommand::Uninstall {
                cancel: true,
                guard_socket: None,
                root: None,
                guard_bin: None,
            },
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(args, vec!["uninstall", "--cancel"]);
    }
}
