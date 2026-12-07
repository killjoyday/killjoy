//! `mast browser install / uninstall / status`: manages per-user native
//! messaging host manifests for Firefox and Chromium-family browsers on Linux.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;

use crate::{BrowserCommand, BrowserSelectArgs};

/// Native messaging host name registered with Firefox and Chromium browsers.
pub const NATIVE_HOST_NAME: &str = "dev.mast.native_host";
/// Firefox WebExtension id (matches `browser_specific_settings.gecko.id`).
pub const FIREFOX_EXTENSION_ID: &str = "mast-extension@mast.dev";
/// Unpacked Chromium development extension id derived from `CHROMIUM_PUBLIC_KEY`
/// in `extension/scripts/build.mjs`.
pub const DEV_CHROMIUM_EXTENSION_ID: &str = "fcpddjdedcmfnjfmnoobmnnpjonodbjp";
/// Published Chrome Web Store extension id. Fill this in after creating the
/// first Chrome Web Store draft (see `docs/browser.md`, "First-release ordering").
/// Once `CHROMIUM_PUBLIC_KEY` in `extension/scripts/build.mjs` is also replaced
/// with the store's public key, dev and store builds share this single id.
pub const STORE_CHROMIUM_EXTENSION_ID: Option<&str> = None;

/// Allowed Chromium extension ids written to the native messaging host manifest
/// when `--extension-id` is not passed on the command line.
pub fn default_chromium_extension_ids() -> Vec<&'static str> {
    let mut ids = Vec::new();
    if let Some(store) = STORE_CHROMIUM_EXTENSION_ID.filter(|s| !s.is_empty()) {
        ids.push(store);
    }
    if !ids.contains(&DEV_CHROMIUM_EXTENSION_ID) {
        ids.push(DEV_CHROMIUM_EXTENSION_ID);
    }
    ids
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserKind {
    Firefox,
    Chromium,
    Chrome,
    Brave,
    Edge,
    LibreWolf,
    Zen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManifestFamily {
    Firefox,
    Chromium,
}

impl BrowserKind {
    pub const ALL: [Self; 7] = [
        Self::Firefox,
        Self::Chromium,
        Self::Chrome,
        Self::Brave,
        Self::Edge,
        Self::LibreWolf,
        Self::Zen,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Firefox => "firefox",
            Self::Chromium => "chromium",
            Self::Chrome => "chrome",
            Self::Brave => "brave",
            Self::Edge => "edge",
            Self::LibreWolf => "librewolf",
            Self::Zen => "zen",
        }
    }

    fn family(self) -> ManifestFamily {
        match self {
            Self::Firefox | Self::LibreWolf | Self::Zen => ManifestFamily::Firefox,
            Self::Chromium | Self::Chrome | Self::Brave | Self::Edge => ManifestFamily::Chromium,
        }
    }

    /// Relative path of the browser's profile/config root to check when
    /// auto-detecting installed browsers on Linux.
    fn browser_root(self, home: &Path, xdg_config: &Path) -> PathBuf {
        match self {
            Self::Firefox => home.join(".mozilla"),
            Self::LibreWolf => home.join(".librewolf"),
            Self::Zen => home.join(".zen"),
            Self::Chromium => xdg_config.join("chromium"),
            Self::Chrome => xdg_config.join("google-chrome"),
            Self::Brave => xdg_config.join("BraveSoftware").join("Brave-Browser"),
            Self::Edge => xdg_config.join("microsoft-edge"),
        }
    }

    /// Per-user native messaging hosts directory on Linux.
    pub fn hosts_dir(self, home: &Path, xdg_config: &Path) -> PathBuf {
        match self {
            Self::Firefox => home.join(".mozilla").join("native-messaging-hosts"),
            Self::LibreWolf => home.join(".librewolf").join("native-messaging-hosts"),
            Self::Zen => home.join(".zen").join("native-messaging-hosts"),
            Self::Chromium => xdg_config.join("chromium").join("NativeMessagingHosts"),
            Self::Chrome => xdg_config
                .join("google-chrome")
                .join("NativeMessagingHosts"),
            Self::Brave => xdg_config
                .join("BraveSoftware")
                .join("Brave-Browser")
                .join("NativeMessagingHosts"),
            Self::Edge => xdg_config
                .join("microsoft-edge")
                .join("NativeMessagingHosts"),
        }
    }

    pub fn manifest_path(self, home: &Path, xdg_config: &Path) -> PathBuf {
        self.hosts_dir(home, xdg_config)
            .join(format!("{NATIVE_HOST_NAME}.json"))
    }
}

#[derive(Debug, Serialize)]
pub struct BrowserEntryReport {
    pub browser: String,
    pub manifest: PathBuf,
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_exists: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct BrowserActionReport {
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrapper: Option<PathBuf>,
    pub browsers: Vec<BrowserEntryReport>,
}

pub fn run(command: BrowserCommand, socket: Option<PathBuf>, json: bool) -> Result<()> {
    match command {
        BrowserCommand::Install {
            browsers,
            extension_id,
            firefox_extension_id,
            host_binary,
            manifest_dir,
        } => {
            let default_ids = default_chromium_extension_ids();
            let override_ids: Vec<&str> = extension_id
                .as_deref()
                .map(|id| vec![id])
                .unwrap_or_else(|| default_ids.clone());
            let report = install(
                &browsers,
                &override_ids,
                firefox_extension_id
                    .as_deref()
                    .unwrap_or(FIREFOX_EXTENSION_ID),
                host_binary,
                socket,
                manifest_dir,
            )?;
            emit(&report, json, |r| {
                if let Some(wrapper) = &r.wrapper {
                    println!("Wrapper script: {}", wrapper.display());
                }
                for entry in &r.browsers {
                    println!(
                        "Installed {:10} -> {}",
                        entry.browser,
                        entry.manifest.display()
                    );
                }
            })
        }
        BrowserCommand::Uninstall {
            browsers,
            manifest_dir,
        } => {
            let report = uninstall(&browsers, manifest_dir)?;
            emit(&report, json, |r| {
                for entry in &r.browsers {
                    let verb = if entry.installed { "Kept" } else { "Removed" };
                    println!(
                        "{verb:9} {:10} ({})",
                        entry.browser,
                        entry.manifest.display()
                    );
                }
            })
        }
        BrowserCommand::Status {
            browsers,
            manifest_dir,
        } => {
            let report = status(&browsers, manifest_dir)?;
            emit(&report, json, |r| {
                for entry in &r.browsers {
                    let state = match (entry.installed, entry.host_exists) {
                        (true, Some(true)) => "installed",
                        (true, Some(false)) => "installed (missing host binary)",
                        (true, None) => "installed",
                        (false, _) => "not installed",
                    };
                    println!(
                        "{:10} {:32} {}",
                        entry.browser,
                        state,
                        entry.manifest.display()
                    );
                }
            })
        }
    }
}

fn emit(
    report: &BrowserActionReport,
    json: bool,
    text: impl FnOnce(&BrowserActionReport),
) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(report)?);
    } else {
        text(report);
    }
    Ok(())
}

fn user_dirs() -> Result<(PathBuf, PathBuf, PathBuf)> {
    let home = std::env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("HOME is not set"))?;
    let xdg_config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let xdg_data = std::env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local").join("share"));
    Ok((home, xdg_config, xdg_data))
}

fn selected_browsers(
    args: &BrowserSelectArgs,
    home: &Path,
    xdg_config: &Path,
    default_all: bool,
) -> Vec<BrowserKind> {
    let mut list = Vec::new();
    if args.all {
        return BrowserKind::ALL.to_vec();
    }
    if args.firefox {
        list.push(BrowserKind::Firefox);
    }
    if args.chromium {
        list.push(BrowserKind::Chromium);
    }
    if args.chrome {
        list.push(BrowserKind::Chrome);
    }
    if args.brave {
        list.push(BrowserKind::Brave);
    }
    if args.edge {
        list.push(BrowserKind::Edge);
    }
    if args.librewolf {
        list.push(BrowserKind::LibreWolf);
    }
    if args.zen {
        list.push(BrowserKind::Zen);
    }
    if !list.is_empty() {
        return list;
    }
    if default_all {
        return BrowserKind::ALL.to_vec();
    }
    // Auto-detect browsers that appear to have a profile/config dir on this machine.
    let detected: Vec<BrowserKind> = BrowserKind::ALL
        .into_iter()
        .filter(|b| b.browser_root(home, xdg_config).exists())
        .collect();
    if detected.is_empty() {
        vec![
            BrowserKind::Firefox,
            BrowserKind::Chromium,
            BrowserKind::Chrome,
        ]
    } else {
        detected
    }
}

/// Builds the JSON manifest for a given browser family.
pub fn build_manifest_json(
    browser: BrowserKind,
    wrapper_path: &Path,
    chromium_extension_ids: &[&str],
    firefox_extension_id: &str,
) -> serde_json::Value {
    let path_str = wrapper_path.to_string_lossy().into_owned();
    match browser.family() {
        ManifestFamily::Firefox => serde_json::json!({
            "name": NATIVE_HOST_NAME,
            "description": "Mast screen time native messaging host",
            "path": path_str,
            "type": "stdio",
            "allowed_extensions": [firefox_extension_id],
        }),
        ManifestFamily::Chromium => {
            let allowed_origins: Vec<String> = chromium_extension_ids
                .iter()
                .map(|id| format!("chrome-extension://{id}/"))
                .collect();
            serde_json::json!({
                "name": NATIVE_HOST_NAME,
                "description": "Mast screen time native messaging host",
                "path": path_str,
                "type": "stdio",
                "allowed_origins": allowed_origins,
            })
        }
    }
}

/// Formats a POSIX shell wrapper script invoking `mast native-host`.
pub fn build_wrapper_script(mast_binary: &Path, socket: Option<&Path>) -> String {
    let mut cmd = shell_quote(&mast_binary.to_string_lossy());
    if let Some(sock) = socket {
        cmd.push_str(" --socket ");
        cmd.push_str(&shell_quote(&sock.to_string_lossy()));
    }
    format!("#!/bin/sh\nexec {cmd} native-host \"$@\"\n")
}

fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub fn install(
    select: &BrowserSelectArgs,
    chromium_extension_ids: &[&str],
    firefox_extension_id: &str,
    host_binary: Option<PathBuf>,
    socket: Option<PathBuf>,
    manifest_dir: Option<PathBuf>,
) -> Result<BrowserActionReport> {
    let (home, xdg_config, xdg_data) = user_dirs()?;
    let mast_binary = match host_binary {
        Some(path) => path,
        None => std::env::current_exe().context("locating mast binary")?,
    };
    if !mast_binary.is_absolute() {
        bail!(
            "--host-binary must be an absolute path: {}",
            mast_binary.display()
        );
    }

    let targets = selected_browsers(select, &home, &xdg_config, false);
    let wrapper_path = match &manifest_dir {
        Some(dir) => dir.join("mast-native-host.sh"),
        None => xdg_data.join("mast").join("native-host.sh"),
    };
    if let Some(parent) = wrapper_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let script = build_wrapper_script(&mast_binary, socket.as_deref());
    std::fs::write(&wrapper_path, script)
        .with_context(|| format!("writing {}", wrapper_path.display()))?;
    #[cfg(unix)]
    std::fs::set_permissions(&wrapper_path, std::fs::Permissions::from_mode(0o755))
        .with_context(|| format!("chmod {}", wrapper_path.display()))?;

    let mut entries = Vec::new();
    for browser in targets {
        let manifest_path = match &manifest_dir {
            Some(dir) => dir.join(format!("{NATIVE_HOST_NAME}.json")),
            None => browser.manifest_path(&home, &xdg_config),
        };
        if let Some(parent) = manifest_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let manifest = build_manifest_json(
            browser,
            &wrapper_path,
            chromium_extension_ids,
            firefox_extension_id,
        );
        let serialized = format!("{}\n", serde_json::to_string_pretty(&manifest)?);
        std::fs::write(&manifest_path, serialized)
            .with_context(|| format!("writing {}", manifest_path.display()))?;
        entries.push(BrowserEntryReport {
            browser: browser.name().into(),
            manifest: manifest_path,
            installed: true,
            host_path: Some(wrapper_path.to_string_lossy().into_owned()),
            host_exists: Some(wrapper_path.exists()),
        });
    }

    Ok(BrowserActionReport {
        action: "install".into(),
        wrapper: Some(wrapper_path),
        browsers: entries,
    })
}

pub fn uninstall(
    select: &BrowserSelectArgs,
    manifest_dir: Option<PathBuf>,
) -> Result<BrowserActionReport> {
    let (home, xdg_config, _xdg_data) = user_dirs()?;
    let targets = selected_browsers(select, &home, &xdg_config, true);
    let mut entries = Vec::new();
    for browser in targets {
        let manifest_path = match &manifest_dir {
            Some(dir) => dir.join(format!("{NATIVE_HOST_NAME}.json")),
            None => browser.manifest_path(&home, &xdg_config),
        };
        if manifest_path.exists() {
            std::fs::remove_file(&manifest_path)
                .with_context(|| format!("removing {}", manifest_path.display()))?;
        }
        entries.push(BrowserEntryReport {
            browser: browser.name().into(),
            manifest: manifest_path,
            installed: false,
            host_path: None,
            host_exists: None,
        });
    }
    Ok(BrowserActionReport {
        action: "uninstall".into(),
        wrapper: None,
        browsers: entries,
    })
}

pub fn status(
    select: &BrowserSelectArgs,
    manifest_dir: Option<PathBuf>,
) -> Result<BrowserActionReport> {
    let (home, xdg_config, _xdg_data) = user_dirs()?;
    let targets = selected_browsers(select, &home, &xdg_config, true);
    let mut entries = Vec::new();
    for browser in targets {
        let manifest_path = match &manifest_dir {
            Some(dir) => dir.join(format!("{NATIVE_HOST_NAME}.json")),
            None => browser.manifest_path(&home, &xdg_config),
        };
        let (installed, host_path, host_exists) = if manifest_path.exists() {
            let parsed = std::fs::read_to_string(&manifest_path)
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            let path = parsed
                .as_ref()
                .and_then(|v| v.get("path"))
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let exists = path.as_deref().map(|p| Path::new(p).exists());
            (true, path, exists)
        } else {
            (false, None, None)
        };
        entries.push(BrowserEntryReport {
            browser: browser.name().into(),
            manifest: manifest_path,
            installed,
            host_path,
            host_exists,
        });
    }
    Ok(BrowserActionReport {
        action: "status".into(),
        wrapper: None,
        browsers: entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_firefox_and_chromium_manifests() {
        let default_ids = default_chromium_extension_ids();
        let ff = build_manifest_json(
            BrowserKind::Firefox,
            Path::new("/opt/mast/native-host.sh"),
            &default_ids,
            FIREFOX_EXTENSION_ID,
        );
        assert_eq!(ff["name"], NATIVE_HOST_NAME);
        assert_eq!(ff["type"], "stdio");
        assert_eq!(
            ff["allowed_extensions"],
            serde_json::json!([FIREFOX_EXTENSION_ID])
        );
        assert!(ff.get("allowed_origins").is_none());

        let cr = build_manifest_json(
            BrowserKind::Chromium,
            Path::new("/opt/mast/native-host.sh"),
            &default_ids,
            FIREFOX_EXTENSION_ID,
        );
        assert_eq!(
            cr["allowed_origins"],
            serde_json::json!([format!("chrome-extension://{DEV_CHROMIUM_EXTENSION_ID}/")])
        );
        assert!(cr.get("allowed_extensions").is_none());

        // Multiple ids (e.g. store id alongside dev id) emit one origin each.
        let both = build_manifest_json(
            BrowserKind::Chromium,
            Path::new("/opt/mast/native-host.sh"),
            &[
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                DEV_CHROMIUM_EXTENSION_ID,
            ],
            FIREFOX_EXTENSION_ID,
        );
        assert_eq!(
            both["allowed_origins"],
            serde_json::json!([
                "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/",
                format!("chrome-extension://{DEV_CHROMIUM_EXTENSION_ID}/"),
            ])
        );
    }

    #[test]
    fn wrapper_script_quotes_paths_safely() {
        let script = build_wrapper_script(
            Path::new("/home/user/my dir/mast"),
            Some(Path::new("/run/user/1000/mast/o'clock.sock")),
        );
        assert_eq!(
            script,
            "#!/bin/sh\nexec '/home/user/my dir/mast' --socket '/run/user/1000/mast/o'\\''clock.sock' native-host \"$@\"\n"
        );
    }

    #[test]
    fn linux_manifest_paths_match_browser_locations() {
        let home = Path::new("/home/alice");
        let cfg = Path::new("/home/alice/.config");
        assert_eq!(
            BrowserKind::Firefox.manifest_path(home, cfg),
            PathBuf::from("/home/alice/.mozilla/native-messaging-hosts/dev.mast.native_host.json")
        );
        assert_eq!(
            BrowserKind::Chromium.manifest_path(home, cfg),
            PathBuf::from(
                "/home/alice/.config/chromium/NativeMessagingHosts/dev.mast.native_host.json"
            )
        );
        assert_eq!(
            BrowserKind::Chrome.manifest_path(home, cfg),
            PathBuf::from(
                "/home/alice/.config/google-chrome/NativeMessagingHosts/dev.mast.native_host.json"
            )
        );
        assert_eq!(
            BrowserKind::Brave.manifest_path(home, cfg),
            PathBuf::from("/home/alice/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts/dev.mast.native_host.json")
        );
    }
}
