//! `killjoy service`: install, remove and inspect the systemd user unit that
//! runs `killjoyd`.
//!
//! The unit is the one packagers get, `packaging/systemd/killjoyd.service`,
//! with `ExecStart` pointed at the `killjoyd` found here. On desktops that
//! activate `graphical-session.target`, the unit is wanted by
//! `graphical-session.target` so it starts once the session's environment is
//! imported and stops on logout. On compositors where
//! `graphical-session.target` is inactive, `install` switches `WantedBy` to
//! `default.target` so the service still starts on login while `killjoyd` waits
//! for the graphical session environment to appear.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use killjoy_api::client::Client;
use serde::Serialize;

use crate::ServiceCommand;

/// The unit as shipped.
const UNIT: &str = include_str!("../../../packaging/systemd/killjoyd.service");
const UNIT_NAME: &str = "killjoyd.service";
const GRAPHICAL_TARGET: &str = "graphical-session.target";
const DEFAULT_TARGET: &str = "default.target";

/// Session environment variables `killjoyd` needs from the compositor.
const SESSION_ENV_VARS: &[&str] = &[
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "HYPRLAND_INSTANCE_SIGNATURE",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "DESKTOP_SESSION",
];

pub async fn run(command: ServiceCommand, client: Result<Client>, json: bool) -> Result<()> {
    match command {
        ServiceCommand::Install {
            killjoyd,
            unit_dir,
            no_systemctl,
        } => {
            let killjoyd = match killjoyd {
                Some(path) => path,
                None => find_killjoyd()?,
            };
            let killjoyd = killjoyd
                .canonicalize()
                .with_context(|| format!("{} doesn't exist", killjoyd.display()))?;
            let path = unit_dir_or_default(unit_dir)?.join(UNIT_NAME);

            let (wanted_by, target_note) = if no_systemctl || graphical_session_target_active() {
                (GRAPHICAL_TARGET, None)
            } else {
                (
                    DEFAULT_TARGET,
                    Some(
                        "graphical-session.target is inactive in this session, so killjoyd.service \
                         is wanted by default.target (killjoyd waits for the graphical session \
                         environment before starting).",
                    ),
                )
            };

            install_with_target(&path, &killjoyd, wanted_by)?;
            println!(
                "Wrote {}, running {} (WantedBy={wanted_by}).",
                path.display(),
                killjoyd.display()
            );
            if let Some(note) = target_note {
                println!("{note}");
            }
            if no_systemctl {
                return Ok(());
            }

            if import_missing_session_env() {
                println!(
                    "Imported this session's display environment into systemd --user. \
                     To persist across logins, add `systemctl --user import-environment \
                     WAYLAND_DISPLAY DISPLAY HYPRLAND_INSTANCE_SIGNATURE XDG_CURRENT_DESKTOP` \
                     to your compositor's startup."
                );
            }

            systemctl(&["daemon-reload"])?;
            // Clear any previous target symlink (e.g. default.target.wants -> graphical-session.target.wants)
            // before re-enabling under the chosen target.
            let _ = Command::new("systemctl")
                .args(["--user", "disable", UNIT_NAME])
                .output();
            systemctl(&["enable", UNIT_NAME])?;
            // Restart rather than start, so a reinstall runs the new binary.
            systemctl(&["restart", UNIT_NAME])?;
            println!("Enabled and started {UNIT_NAME}. Check it with: killjoy service status");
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
            println!("Killjoy's data is kept; see docs/linux.md to remove it as well.");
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

/// The unit text with `ExecStart` running `killjoyd` and the default target (`graphical-session.target`).
#[cfg(test)]
pub fn unit_for(killjoyd: &Path) -> Result<String> {
    unit_for_target(killjoyd, GRAPHICAL_TARGET)
}

/// The unit text with `ExecStart` running `killjoyd` and `WantedBy=<wanted_by>`.
pub fn unit_for_target(killjoyd: &Path, wanted_by: &str) -> Result<String> {
    let path = killjoyd
        .to_str()
        .context("the path to killjoyd isn't valid UTF-8")?;
    // systemd command lines: quote, escape backslashes and quotes, and
    // double % so it isn't read as a specifier.
    let quoted = format!(
        "\"{}\"",
        path.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    );
    let mut replaced_exec = false;
    let mut replaced_wanted = false;
    let lines: Vec<String> = UNIT
        .lines()
        .map(|line| {
            if line.starts_with("ExecStart=") {
                replaced_exec = true;
                format!("ExecStart={quoted}")
            } else if line.starts_with("WantedBy=") {
                replaced_wanted = true;
                format!("WantedBy={wanted_by}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    // The unit is compiled in, and it has ExecStart and WantedBy lines.
    debug_assert!(replaced_exec);
    debug_assert!(replaced_wanted);
    Ok(lines.join("\n") + "\n")
}

fn install_with_target(path: &Path, killjoyd: &Path, wanted_by: &str) -> Result<()> {
    let text = unit_for_target(killjoyd, wanted_by)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// Returns `true` if `graphical-session.target` is active or activating in the
/// user's systemd manager.
fn graphical_session_target_active() -> bool {
    matches!(
        systemctl_unit_query("is-active", GRAPHICAL_TARGET).as_str(),
        "active" | "activating"
    )
}

/// If the current shell has graphical session variables that `systemd --user`
/// does not yet have, imports them for the current session and returns `true`.
fn import_missing_session_env() -> bool {
    let present_in_shell: Vec<&str> = SESSION_ENV_VARS
        .iter()
        .copied()
        .filter(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
        .collect();
    if !present_in_shell
        .iter()
        .any(|k| *k == "WAYLAND_DISPLAY" || *k == "DISPLAY")
    {
        return false;
    }

    let sd_env = Command::new("systemctl")
        .args(["--user", "show-environment"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    let already_has_display = sd_env
        .lines()
        .any(|l| l.starts_with("WAYLAND_DISPLAY=") || l.starts_with("DISPLAY="));
    if already_has_display {
        return false;
    }

    Command::new("systemctl")
        .args(["--user", "import-environment"])
        .args(&present_in_shell)
        .status()
        .is_ok_and(|s| s.success())
}

/// `killjoyd` next to this `killjoy`, or else on `PATH`.
fn find_killjoyd() -> Result<PathBuf> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("killjoyd")))
        .filter(|path| path.is_file());
    let on_path = || {
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("killjoyd"))
                .find(|path| path.is_file())
        })
    };
    beside
        .or_else(on_path)
        .context("can't find killjoyd next to killjoy or on PATH; say where it is with --killjoyd")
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

/// What `systemctl --user <query> <unit>` prints, such as `active`
/// or `enabled`, or why it couldn't say.
fn systemctl_unit_query(query: &str, unit: &str) -> String {
    match Command::new("systemctl")
        .args(["--user", query, unit])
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

fn systemctl_query(query: &str) -> String {
    systemctl_unit_query(query, UNIT_NAME)
}

#[derive(Debug, Serialize)]
struct Report {
    unit: PathBuf,
    installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    exec_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wanted_by: Option<String>,
    graphical_session_target: String,
    enabled: String,
    active: String,
    /// What the service says through the socket, or why it can't be reached.
    #[serde(skip_serializing_if = "Option::is_none")]
    api: Option<killjoy_api::Status>,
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
    let wanted_by = text.as_deref().and_then(|t| {
        t.lines()
            .find_map(|l| l.strip_prefix("WantedBy="))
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
        wanted_by,
        graphical_session_target: systemctl_unit_query("is-active", GRAPHICAL_TARGET),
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
            if let Some(target) = &self.wanted_by {
                println!(
                    "Target   {target} (graphical-session.target is {})",
                    self.graphical_session_target
                );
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
    fn the_unit_runs_the_killjoyd_it_is_given() {
        let unit = unit_for(Path::new("/opt/my killjoy/100%/killjoyd")).unwrap();
        assert!(
            unit.contains("\nExecStart=\"/opt/my killjoy/100%%/killjoyd\"\n"),
            "{unit}"
        );
        assert_eq!(unit.matches("ExecStart=").count(), 1);
        assert!(unit.contains("Restart=always"));
        assert!(unit.contains("PartOf=graphical-session.target"));
        assert!(unit.contains("After=graphical-session.target"));
        assert!(unit.contains("WantedBy=graphical-session.target"));

        let fallback = unit_for_target(Path::new("/usr/bin/killjoyd"), DEFAULT_TARGET).unwrap();
        assert!(fallback.contains("WantedBy=default.target"));
        assert!(fallback.contains("PartOf=graphical-session.target"));
    }
}
