//! `mast service`: install, remove and inspect the systemd user unit that
//! runs `mastd`.
//!
//! The unit is the one packagers get, `packaging/systemd/mastd.service`,
//! with `ExecStart` pointed at the `mastd` found here.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use mast_api::client::Client;
use serde::Serialize;

use crate::ServiceCommand;

/// The unit as shipped.
const UNIT: &str = include_str!("../../../packaging/systemd/mastd.service");
const UNIT_NAME: &str = "mastd.service";

pub async fn run(command: ServiceCommand, client: Result<Client>, json: bool) -> Result<()> {
    match command {
        ServiceCommand::Install {
            mastd,
            unit_dir,
            no_systemctl,
        } => {
            let mastd = match mastd {
                Some(path) => path,
                None => find_mastd()?,
            };
            let mastd = mastd
                .canonicalize()
                .with_context(|| format!("{} doesn't exist", mastd.display()))?;
            let path = unit_dir_or_default(unit_dir)?.join(UNIT_NAME);
            install(&path, &mastd)?;
            println!("Wrote {}, running {}.", path.display(), mastd.display());
            if no_systemctl {
                return Ok(());
            }
            systemctl(&["daemon-reload"])?;
            systemctl(&["enable", UNIT_NAME])?;
            // Restart rather than start, so a reinstall runs the new binary.
            systemctl(&["restart", UNIT_NAME])?;
            println!("Enabled and started {UNIT_NAME}. Check it with: mast service status");
            Ok(())
        }
        ServiceCommand::Uninstall {
            unit_dir,
            no_systemctl,
        } => {
            let path = unit_dir_or_default(unit_dir)?.join(UNIT_NAME);
            if !no_systemctl && path.exists() {
                systemctl(&["disable", "--now", UNIT_NAME])?;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => println!("Removed {}.", path.display()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    println!("{} wasn't installed.", path.display())
                }
                Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
            }
            if !no_systemctl {
                systemctl(&["daemon-reload"])?;
            }
            println!("Mast's data is kept; see docs/linux.md to remove it as well.");
            Ok(())
        }
        ServiceCommand::Status { unit_dir } => {
            let path = unit_dir_or_default(unit_dir)?.join(UNIT_NAME);
            let report = status(&path, client).await;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                report.print();
            }
            Ok(())
        }
    }
}

/// The unit text with `ExecStart` running `mastd`.
pub fn unit_for(mastd: &Path) -> Result<String> {
    let path = mastd
        .to_str()
        .context("the path to mastd isn't valid UTF-8")?;
    // systemd command lines: quote, escape backslashes and quotes, and
    // double % so it isn't read as a specifier.
    let quoted = format!(
        "\"{}\"",
        path.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    );
    let mut replaced = false;
    let lines: Vec<String> = UNIT
        .lines()
        .map(|line| {
            if line.starts_with("ExecStart=") {
                replaced = true;
                format!("ExecStart={quoted}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    // The unit is compiled in, and it has an ExecStart line.
    debug_assert!(replaced);
    Ok(lines.join("\n") + "\n")
}

fn install(path: &Path, mastd: &Path) -> Result<()> {
    let text = unit_for(mastd)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// `mastd` next to this `mast`, or else on `PATH`.
fn find_mastd() -> Result<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("mastd")))
        .filter(|path| path.is_file());
    let on_path = || {
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("mastd"))
                .find(|path| path.is_file())
        })
    };
    beside
        .or_else(on_path)
        .context("can't find mastd next to mast or on PATH; say where it is with --mastd")
}

/// `--unit-dir`, or `$XDG_CONFIG_HOME/systemd/user` (by default
/// `~/.config/systemd/user`).
fn unit_dir_or_default(unit_dir: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = unit_dir {
        return Ok(dir);
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })
        .context("neither XDG_CONFIG_HOME nor HOME is set; pass --unit-dir")?;
    Ok(config.join("systemd/user"))
}

fn systemctl(args: &[&str]) -> Result<()> {
    let status = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()
        .context("running systemctl")?;
    if !status.success() {
        bail!("systemctl --user {} failed ({status})", args.join(" "));
    }
    Ok(())
}

/// What `systemctl --user <query> mastd.service` prints, such as `active`
/// or `enabled`, or why it couldn't say.
fn systemctl_query(query: &str) -> String {
    match Command::new("systemctl")
        .args(["--user", query, UNIT_NAME])
        .output()
    {
        Ok(output) => {
            let out = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if out.is_empty() {
                String::from_utf8_lossy(&output.stderr).trim().to_owned()
            } else {
                out
            }
        }
        Err(e) => format!("unknown (systemctl: {e})"),
    }
}

#[derive(Debug, Serialize)]
struct Report {
    unit: PathBuf,
    installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    exec_start: Option<String>,
    enabled: String,
    active: String,
    /// What the service says through the socket, or why it can't be reached.
    #[serde(skip_serializing_if = "Option::is_none")]
    api: Option<mast_api::Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_error: Option<String>,
}

async fn status(path: &Path, client: Result<Client>) -> Report {
    let text = std::fs::read_to_string(path).ok();
    let exec_start = text.as_deref().and_then(|t| {
        t.lines()
            .find_map(|l| l.strip_prefix("ExecStart="))
            .map(str::to_owned)
    });
    let (api, api_error) = match client {
        Ok(client) => match client.status().await {
            Ok(status) => (Some(status), None),
            Err(e) => (None, Some(e.to_string())),
        },
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    Report {
        unit: path.to_owned(),
        installed: text.is_some(),
        exec_start,
        enabled: systemctl_query("is-enabled"),
        active: systemctl_query("is-active"),
        api,
        api_error,
    }
}

impl Report {
    fn print(&self) {
        if self.installed {
            println!("Unit     {}", self.unit.display());
            if let Some(exec) = &self.exec_start {
                println!("Runs     {exec}");
            }
        } else {
            println!("Unit     not installed ({})", self.unit.display());
        }
        println!("Enabled  {}", self.enabled);
        println!("Active   {}", self.active);
        match (&self.api, &self.api_error) {
            (Some(s), _) => println!(
                "Answers  yes: {} ({}), on {}",
                s.device_name, s.device, s.capabilities.platform
            ),
            (None, Some(e)) => println!("Answers  no: {e}"),
            (None, None) => {}
        }
        if self.active != "active" {
            println!("Logs     journalctl --user -u {UNIT_NAME}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_runs_the_mastd_it_is_given() {
        let unit = unit_for(Path::new("/opt/my mast/100%/mastd")).unwrap();
        assert!(
            unit.contains("\nExecStart=\"/opt/my mast/100%%/mastd\"\n"),
            "{unit}"
        );
        assert_eq!(unit.matches("ExecStart=").count(), 1);
        assert!(unit.contains("Restart=on-failure"));
        assert!(unit.contains("WantedBy=default.target"));
    }
}
