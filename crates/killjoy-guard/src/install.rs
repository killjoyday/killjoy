//! Putting the guard on a machine and taking it off again.
//!
//! `killjoy guard install` in the `killjoy` command is meant to be a thin call to
//! [`install`]. Everything is written under `root`, which is `/` on a real
//! machine; with any other root nothing outside it is touched and no system
//! command runs, which is how the tests use it.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context};

use crate::config::{Config, DEFAULT_CONFIG_PATH};

pub const UNIT: &str = include_str!("../../../packaging/systemd/killjoy-guard.service");
pub const UNIT_NAME: &str = "killjoy-guard.service";
pub const BINARY_PATH: &str = "/usr/local/bin/killjoy-guard";
const UNIT_PATH: &str = "/etc/systemd/system/killjoy-guard.service";
const SYSUSERS_PATH: &str = "/etc/sysusers.d/killjoy-guard.conf";
/// The account the DNS worker runs as.
const WORKER_ACCOUNT: &str = "killjoy-guard";
const SYSUSERS: &str = "u killjoy-guard - \"Killjoy guard DNS worker\"\n";

pub struct Install {
    pub root: PathBuf,
    /// The users whose network the guard will manage.
    pub users: Vec<u32>,
    /// Hosts that stay reachable in every lock-out: the relay.
    pub always_allow: Vec<String>,
    /// The `killjoy-guard` program to install.
    pub program: PathBuf,
}

fn under(root: &Path, absolute: &str) -> PathBuf {
    root.join(absolute.trim_start_matches('/'))
}

fn write(path: &Path, contents: &[u8], mode: u32) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Write beside the target and rename, so a running program or a reader
    // never sees half a file.
    let temporary = path.with_extension("new");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(&temporary)
        .with_context(|| format!("writing {}", temporary.display()))?;
    file.write_all(contents)?;
    file.set_permissions(std::fs::Permissions::from_mode(mode))?;
    file.sync_all()?;
    std::fs::rename(&temporary, path)?;
    Ok(())
}

fn system(program: &str, arguments: &[&str]) -> anyhow::Result<()> {
    let status = Command::new(program)
        .args(arguments)
        .status()
        .with_context(|| format!("running {program}"))?;
    if !status.success() {
        bail!("{program} {} failed: {status}", arguments.join(" "));
    }
    Ok(())
}

/// The uid and gid of `name` in a passwd file.
fn account(passwd: &str, name: &str) -> Option<(u32, u32)> {
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        if fields.next()? != name {
            return None;
        }
        let uid = fields.nth(1)?.parse().ok()?;
        let gid = fields.next()?.parse().ok()?;
        Some((uid, gid))
    })
}

/// Installs or upgrades the guard. An existing configuration is kept.
/// Returns what was done, for the caller to show.
pub fn install(options: &Install) -> anyhow::Result<Vec<String>> {
    let root = &options.root;
    let live = root == Path::new("/");
    if live && !rustix::process::geteuid().is_root() {
        bail!("installing the guard needs root");
    }
    let mut done = Vec::new();

    write(&under(root, SYSUSERS_PATH), SYSUSERS.as_bytes(), 0o644)?;
    if live {
        system("systemd-sysusers", &[SYSUSERS_PATH])?;
    }
    let passwd = std::fs::read_to_string(under(root, "/etc/passwd")).unwrap_or_default();
    let worker = account(&passwd, WORKER_ACCOUNT);
    done.push(match worker {
        Some((uid, _)) => format!("DNS worker account {WORKER_ACCOUNT} (uid {uid})"),
        None => format!("no {WORKER_ACCOUNT} account; the DNS worker will run as nobody"),
    });

    let program = std::fs::read(&options.program)
        .with_context(|| format!("reading {}", options.program.display()))?;
    write(&under(root, BINARY_PATH), &program, 0o755)?;
    done.push(format!("installed {BINARY_PATH}"));

    let config_path = under(root, DEFAULT_CONFIG_PATH);
    if config_path.exists() {
        Config::load(&config_path)?;
        done.push(format!("kept {DEFAULT_CONFIG_PATH}"));
    } else {
        let mut config = Config::for_users(options.users.clone());
        config.always_allow = options.always_allow.clone();
        if let Some((uid, gid)) = worker {
            config.worker_uid = uid;
            config.worker_gid = gid;
        }
        let config = config.checked()?;
        let mut text = serde_json::to_vec_pretty(&config)?;
        text.push(b'\n');
        write(&config_path, &text, 0o644)?;
        done.push(format!("wrote {DEFAULT_CONFIG_PATH}"));
    }

    write(&under(root, UNIT_PATH), UNIT.as_bytes(), 0o644)?;
    done.push(format!("wrote {UNIT_PATH}"));
    if live {
        system("systemctl", &["daemon-reload"])?;
        system("systemctl", &["enable", UNIT_NAME])?;
        // `restart` also starts it, and picks up a new program on upgrade.
        // The leases are on disk and the firewall table stays in the
        // kernel meanwhile, so an upgrade opens no gap.
        system("systemctl", &["restart", UNIT_NAME])?;
        done.push(format!("enabled and started {UNIT_NAME}"));
    }
    Ok(done)
}

/// Removes what [`install`] wrote. Call it only once the guard has agreed to
/// go (see `killjoy-guard uninstall`); by then it has removed its own firewall
/// table and state and exited.
pub fn remove(root: &Path) -> anyhow::Result<Vec<String>> {
    let live = root == Path::new("/");
    let mut done = Vec::new();
    if live {
        system("systemctl", &["disable", UNIT_NAME])?;
    }
    for path in [UNIT_PATH, BINARY_PATH, SYSUSERS_PATH, DEFAULT_CONFIG_PATH] {
        match std::fs::remove_file(under(root, path)) {
            Ok(()) => done.push(format!("removed {path}")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("removing {path}")),
        }
    }
    if live {
        system("systemctl", &["daemon-reload"])?;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("killjoy-guard-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("etc")).unwrap();
        dir
    }

    #[test]
    fn install_writes_everything_under_the_root_and_remove_takes_it_away() {
        let root = scratch("install");
        std::fs::write(
            root.join("etc/passwd"),
            "root:x:0:0::/root:/bin/sh\nkilljoy-guard:x:971:968::/:/usr/bin/nologin\n",
        )
        .unwrap();
        let program = root.join("program");
        std::fs::write(&program, b"#!/bin/true\n").unwrap();
        let options = Install {
            root: root.clone(),
            users: vec![1000],
            always_allow: vec!["Relay.Example.net".into()],
            program,
        };
        install(&options).unwrap();

        let config = Config::load(&under(&root, DEFAULT_CONFIG_PATH)).unwrap();
        assert_eq!(config.users, [1000]);
        assert_eq!(config.always_allow, ["relay.example.net"]);
        assert_eq!((config.worker_uid, config.worker_gid), (971, 968));
        let mode = |path: &str| {
            std::fs::metadata(under(&root, path))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(BINARY_PATH), 0o755);
        assert_eq!(mode(UNIT_PATH), 0o644);
        assert_eq!(
            std::fs::read_to_string(under(&root, UNIT_PATH)).unwrap(),
            UNIT
        );

        // A second install keeps a configuration that was edited since.
        let mut edited = config.clone();
        edited.users = vec![1000, 1001];
        std::fs::write(
            under(&root, DEFAULT_CONFIG_PATH),
            serde_json::to_vec(&edited).unwrap(),
        )
        .unwrap();
        let done = install(&options).unwrap();
        assert!(done.iter().any(|line| line.starts_with("kept")));
        let config = Config::load(&under(&root, DEFAULT_CONFIG_PATH)).unwrap();
        assert_eq!(config.users, [1000, 1001]);

        remove(&root).unwrap();
        for path in [UNIT_PATH, BINARY_PATH, SYSUSERS_PATH, DEFAULT_CONFIG_PATH] {
            assert!(!under(&root, path).exists(), "{path}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_unit_limits_the_guard_to_what_it_uses() {
        assert!(UNIT.contains(&format!("ExecStart={BINARY_PATH} run")));
        assert!(UNIT.contains("CapabilityBoundingSet=CAP_NET_ADMIN CAP_SETUID CAP_SETGID\n"));
        for line in [
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "RefuseManualStop=yes",
            "RestartPreventExitStatus=64",
        ] {
            assert!(UNIT.contains(line), "{line}");
        }
        assert_eq!(crate::daemon::EXIT_UNINSTALLED, 64);
    }

    #[test]
    fn accounts_are_read_from_passwd() {
        let passwd = "root:x:0:0::/root:/bin/sh\nkilljoy-guard:x:971:968::/:/usr/bin/nologin\n";
        assert_eq!(account(passwd, "killjoy-guard"), Some((971, 968)));
        assert_eq!(account(passwd, "killjoy"), None);
        assert_eq!(
            account("killjoy-guard:x:notanumber:1::/:/x\n", "killjoy-guard"),
            None
        );
    }
}
