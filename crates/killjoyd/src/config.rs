//! Where `killjoyd`'s settings come from: flags, then environment variables,
//! then the config file, then defaults.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::Parser;
use serde::Deserialize;

/// The Killjoy screen time service.
#[derive(Debug, Clone, Default, Parser)]
#[command(name = "killjoyd", version, about)]
pub struct Args {
    /// The config file. Defaults to $XDG_CONFIG_HOME/killjoy/config.toml; a
    /// missing default file is fine, a missing named one is an error.
    #[arg(long, env = "KILLJOY_CONFIG", value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Where the node keeps its database. Default $XDG_DATA_HOME/killjoy,
    /// or ~/Library/Application Support/Killjoy/data on Mac without XDG.
    #[arg(long, env = "KILLJOY_DATA_DIR", value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
    /// The local API socket. Default $XDG_RUNTIME_DIR/killjoy/killjoy.sock,
    /// or ~/Library/Application Support/Killjoy/run/killjoy.sock on Mac without XDG.
    #[arg(long, env = "KILLJOY_SOCKET", value_name = "PATH")]
    pub socket: Option<PathBuf>,
    /// This device's name on the account. Default the host name.
    #[arg(long, env = "KILLJOY_DEVICE_NAME")]
    pub device_name: Option<String>,
    /// The device's IANA time zone. Default the system's.
    #[arg(long, env = "KILLJOY_ZONE")]
    pub zone: Option<String>,
    /// Observe the desktop but only log what would be enforced.
    #[arg(long, env = "KILLJOY_DRY_RUN")]
    pub dry_run: bool,
    /// Port on 127.0.0.1 for the web dashboard and loopback API. Default 47310;
    /// 0 picks a free port.
    #[arg(long, env = "KILLJOY_DASHBOARD_PORT", value_name = "PORT")]
    pub dashboard_port: Option<u16>,
    /// Disable the loopback web dashboard server.
    #[arg(long, env = "KILLJOY_NO_DASHBOARD")]
    pub no_dashboard: bool,
    /// The killjoy-guard Unix socket. Defaults to /run/killjoy-guard/guard.sock when
    /// it exists; unset when killjoy-guard is not installed.
    #[arg(long, env = "KILLJOY_GUARD_SOCKET", value_name = "PATH")]
    pub guard_socket: Option<PathBuf>,
    /// Disable talking to killjoy-guard even if its socket exists.
    #[arg(long, env = "KILLJOY_NO_GUARD")]
    pub no_guard: bool,
    /// The accounts service base URL for sign-in links. Default https://accounts.killjoy.day.
    #[arg(long, env = "KILLJOY_ACCOUNTS_URL", value_name = "URL")]
    pub accounts_url: Option<String>,
    /// Log more: -v for each directive and relay state change, -vv for
    /// everything. $KILLJOY_LOG takes a tracing filter instead.
    #[arg(short, long, action = clap::ArgAction::Count)]
    pub verbose: u8,
    /// For tests: use a scripted platform in this directory instead of the
    /// desktop. It reads observations from `observations.jsonl` and appends
    /// directives to `directives.jsonl`.
    #[arg(long, hide = true, value_name = "DIR")]
    pub test_platform: Option<PathBuf>,
}

/// The config file. Every field is optional.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub data_dir: Option<PathBuf>,
    pub socket: Option<PathBuf>,
    pub device_name: Option<String>,
    pub zone: Option<String>,
    pub dry_run: Option<bool>,
    pub dashboard: Option<bool>,
    pub dashboard_port: Option<u16>,
    pub guard: Option<bool>,
    pub guard_socket: Option<PathBuf>,
    pub accounts_url: Option<String>,
}

/// How the service talks to the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformChoice {
    /// The real desktop.
    Desktop,
    /// The real desktop observed, enforcement only logged.
    DryRun,
    /// The scripted test platform in this directory.
    Scripted(PathBuf),
}

/// The settings `killjoyd` runs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub data_dir: PathBuf,
    pub socket: PathBuf,
    pub device_name: String,
    /// The zone, or `None` if it couldn't be found. The node then treats
    /// rules that follow the device's zone as unreadable, which is stricter.
    pub zone: Option<String>,
    pub platform: PlatformChoice,
    /// Port on 127.0.0.1 for the dashboard, or `None` when disabled.
    pub dashboard_port: Option<u16>,
    /// Path to `killjoy-guard`'s Unix socket, or `None` when no guard is used.
    pub guard_socket: Option<PathBuf>,
    /// Accounts service base URL (defaults to `https://accounts.killjoy.day`).
    pub accounts_url: String,
    /// Where the settings came from, for the log.
    pub file: Option<PathBuf>,
}

/// What the defaults are worked out from, so tests can supply their own.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    pub home: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub xdg_runtime_dir: Option<PathBuf>,
    pub host_name: Option<String>,
    pub zone: Option<String>,
    pub default_guard_socket: Option<PathBuf>,
}

impl Environment {
    /// The real environment.
    pub fn current() -> Self {
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Self {
            home: var("HOME"),
            xdg_config_home: var("XDG_CONFIG_HOME"),
            xdg_data_home: var("XDG_DATA_HOME"),
            xdg_runtime_dir: var("XDG_RUNTIME_DIR"),
            host_name: host_name(),
            zone: system_zone(),
            #[cfg(not(target_os = "macos"))]
            default_guard_socket: Some(PathBuf::from(killjoy_linux::DEFAULT_GUARD_SOCKET))
                .filter(|path| path.exists()),
            #[cfg(target_os = "macos")]
            default_guard_socket: None,
        }
    }

    fn config_home(&self) -> Option<PathBuf> {
        self.xdg_config_home
            .clone()
            .or_else(|| self.home.as_ref().map(|h| h.join(".config")))
    }

    fn data_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = &self.xdg_data_home {
            return Some(dir.join("killjoy"));
        }
        let home = self.home.as_ref()?;
        #[cfg(target_os = "macos")]
        return Some(home.join("Library/Application Support/Killjoy/data"));
        #[cfg(not(target_os = "macos"))]
        Some(home.join(".local/share/killjoy"))
    }
}

impl Config {
    /// Resolves the settings: flags and environment variables (which clap has
    /// already merged into `args`), then the config file, then defaults.
    pub fn resolve(args: &Args, env: &Environment) -> Result<Self> {
        let (file, file_path) = match &args.config {
            Some(path) => (Some(read_file(path)?), Some(path.clone())),
            None => match env.config_home().map(|d| d.join("killjoy/config.toml")) {
                Some(path) if path.exists() => (Some(read_file(&path)?), Some(path)),
                _ => (None, None),
            },
        };
        let file = file.unwrap_or_default();

        let data_dir = match args.data_dir.clone().or(file.data_dir) {
            Some(dir) => dir,
            None => env
                .data_dir()
                .context("no data directory: set XDG_DATA_HOME or HOME, or pass --data-dir")?,
        };
        let socket = match args.socket.clone().or(file.socket) {
            Some(path) => path,
            None => env
                .xdg_runtime_dir
                .as_ref()
                .map(|d| d.join("killjoy/killjoy.sock"))
                .or_else(|| killjoy_api::loopback::platform_socket(env.home.as_deref()))
                .context("no socket path: set XDG_RUNTIME_DIR, or pass --socket")?,
        };
        let device_name = args
            .device_name
            .clone()
            .or(file.device_name)
            .or_else(|| env.host_name.clone())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| std::env::consts::OS.to_owned());
        let zone = args.zone.clone().or(file.zone).or_else(|| env.zone.clone());
        if let Some(zone) = &zone {
            if zone.parse::<chrono_tz::Tz>().is_err() {
                bail!("{zone:?} is not an IANA time zone this build knows");
            }
        }
        let platform = match &args.test_platform {
            Some(dir) => PlatformChoice::Scripted(dir.clone()),
            None if args.dry_run || file.dry_run == Some(true) => PlatformChoice::DryRun,
            None => PlatformChoice::Desktop,
        };
        let dashboard_port = if args.no_dashboard {
            None
        } else if let Some(port) = args.dashboard_port {
            Some(port)
        } else if file.dashboard == Some(false) {
            None
        } else {
            Some(
                file.dashboard_port
                    .unwrap_or(killjoy_api::loopback::DEFAULT_PORT),
            )
        };
        let guard_socket = if args.no_guard {
            None
        } else if let Some(path) = args.guard_socket.clone() {
            Some(absolute(path)?)
        } else if file.guard == Some(false) {
            None
        } else if let Some(path) = file.guard_socket {
            Some(absolute(path)?)
        } else {
            env.default_guard_socket.clone()
        };
        let accounts_url = args
            .accounts_url
            .clone()
            .or(file.accounts_url)
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| killjoy_node::DEFAULT_ACCOUNTS_URL.to_owned());
        Ok(Self {
            data_dir: absolute(data_dir)?,
            socket: absolute(socket)?,
            device_name: device_name.trim().to_owned(),
            zone,
            platform,
            dashboard_port,
            guard_socket,
            accounts_url: accounts_url.trim().to_owned(),
            file: file_path,
        })
    }
}

fn read_file(path: &Path) -> Result<File> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("in {}", path.display()))
}

/// Relative paths are taken from the working directory, so the service
/// doesn't depend on where it is later.
fn absolute(path: PathBuf) -> Result<PathBuf> {
    if path.is_absolute() {
        return Ok(path);
    }
    Ok(std::env::current_dir()?.join(path))
}

/// The kernel's host name.
fn host_name() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// The system's IANA zone: `$TZ` if it names one, else the target of
/// `/etc/localtime`, else `/etc/timezone`.
fn system_zone() -> Option<String> {
    let known = |zone: &str| {
        zone.parse::<chrono_tz::Tz>()
            .is_ok()
            .then(|| zone.to_owned())
    };
    if let Ok(tz) = std::env::var("TZ") {
        if let Some(zone) = known(tz.trim_start_matches(':')) {
            return Some(zone);
        }
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let target = target.to_string_lossy().into_owned();
        if let Some((_, zone)) = target.split_once("zoneinfo/") {
            if let Some(zone) = known(zone) {
                return Some(zone);
            }
        }
    }
    std::fs::read_to_string("/etc/timezone")
        .ok()
        .and_then(|text| known(text.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(dir: &Path) -> Environment {
        Environment {
            home: Some(dir.join("home")),
            xdg_config_home: Some(dir.join("config")),
            xdg_data_home: None,
            xdg_runtime_dir: Some(dir.join("run")),
            host_name: Some("desk".into()),
            zone: Some("Australia/Melbourne".into()),
            default_guard_socket: None,
        }
    }

    #[test]
    fn defaults_follow_the_xdg_directories() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::resolve(&Args::default(), &env(dir.path())).unwrap();
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            config.data_dir,
            dir.path().join("home/.local/share/killjoy")
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            config.data_dir,
            dir.path()
                .join("home/Library/Application Support/Killjoy/data")
        );
        assert_eq!(config.socket, dir.path().join("run/killjoy/killjoy.sock"));
        assert_eq!(config.device_name, "desk");
        assert_eq!(config.zone.as_deref(), Some("Australia/Melbourne"));
        assert_eq!(config.platform, PlatformChoice::Desktop);
        assert_eq!(
            config.dashboard_port,
            Some(killjoy_api::loopback::DEFAULT_PORT)
        );
        assert_eq!(config.guard_socket, None);
        assert_eq!(config.file, None);
    }

    #[test]
    fn guard_socket_follows_precedence_and_auto_detect() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = env(dir.path());
        e.default_guard_socket = Some(dir.path().join("guard.sock"));

        // Auto-detects default socket when present.
        let detected = Config::resolve(&Args::default(), &e).unwrap();
        assert_eq!(detected.guard_socket, e.default_guard_socket);

        // `guard = false` in file disables it.
        std::fs::create_dir_all(dir.path().join("config/killjoy")).unwrap();
        std::fs::write(
            dir.path().join("config/killjoy/config.toml"),
            "guard = false\n",
        )
        .unwrap();
        assert_eq!(
            Config::resolve(&Args::default(), &e).unwrap().guard_socket,
            None
        );

        // Explicit flag beats file `guard = false`.
        let flag = Config::resolve(
            &Args {
                guard_socket: Some(PathBuf::from("/run/custom/guard.sock")),
                ..Args::default()
            },
            &e,
        )
        .unwrap();
        assert_eq!(
            flag.guard_socket,
            Some(PathBuf::from("/run/custom/guard.sock"))
        );

        // `--no-guard` beats everything.
        let disabled = Config::resolve(
            &Args {
                guard_socket: Some(PathBuf::from("/run/custom/guard.sock")),
                no_guard: true,
                ..Args::default()
            },
            &e,
        )
        .unwrap();
        assert_eq!(disabled.guard_socket, None);
    }

    #[test]
    fn dashboard_port_and_disable_follow_precedence() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("config/killjoy")).unwrap();
        std::fs::write(
            dir.path().join("config/killjoy/config.toml"),
            "dashboard = false\ndashboard_port = 48000\n",
        )
        .unwrap();

        let from_file = Config::resolve(&Args::default(), &env(dir.path())).unwrap();
        assert_eq!(from_file.dashboard_port, None);

        let flag_port = Config::resolve(
            &Args {
                dashboard_port: Some(49000),
                ..Args::default()
            },
            &env(dir.path()),
        )
        .unwrap();
        assert_eq!(flag_port.dashboard_port, Some(49000));

        std::fs::write(
            dir.path().join("config/killjoy/config.toml"),
            "dashboard_port = 48000\n",
        )
        .unwrap();
        let file_port = Config::resolve(&Args::default(), &env(dir.path())).unwrap();
        assert_eq!(file_port.dashboard_port, Some(48000));

        let disabled = Config::resolve(
            &Args {
                no_dashboard: true,
                dashboard_port: Some(49000),
                ..Args::default()
            },
            &env(dir.path()),
        )
        .unwrap();
        assert_eq!(disabled.dashboard_port, None);
    }

    #[test]
    fn flags_beat_the_file_which_beats_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("config/killjoy")).unwrap();
        std::fs::write(
            dir.path().join("config/killjoy/config.toml"),
            "data_dir = \"/srv/killjoy\"\ndevice_name = \"from file\"\nzone = \"Europe/Lisbon\"\ndry_run = true\n",
        )
        .unwrap();
        let args = Args {
            device_name: Some("from flag".into()),
            ..Args::default()
        };
        let config = Config::resolve(&args, &env(dir.path())).unwrap();
        assert_eq!(config.data_dir, PathBuf::from("/srv/killjoy"));
        assert_eq!(config.device_name, "from flag");
        assert_eq!(config.zone.as_deref(), Some("Europe/Lisbon"));
        assert_eq!(config.platform, PlatformChoice::DryRun);
        assert_eq!(
            config.file,
            Some(dir.path().join("config/killjoy/config.toml"))
        );
    }

    #[test]
    fn a_bad_file_or_zone_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("killjoy.toml");
        std::fs::write(&path, "colour = \"blue\"\n").unwrap();
        let args = Args {
            config: Some(path),
            ..Args::default()
        };
        assert!(Config::resolve(&args, &env(dir.path())).is_err());

        let args = Args {
            config: Some(dir.path().join("missing.toml")),
            ..Args::default()
        };
        assert!(Config::resolve(&args, &env(dir.path())).is_err());

        let args = Args {
            zone: Some("Mars/Olympus_Mons".into()),
            ..Args::default()
        };
        assert!(Config::resolve(&args, &env(dir.path())).is_err());
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn without_a_runtime_directory_the_socket_must_be_named() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = env(dir.path());
        env.xdg_runtime_dir = None;
        assert!(Config::resolve(&Args::default(), &env).is_err());
        let args = Args {
            socket: Some("/run/user/1/m.sock".into()),
            ..Args::default()
        };
        assert!(Config::resolve(&args, &env).is_ok());
    }
}
