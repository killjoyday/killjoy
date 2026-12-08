//! Stable, cross-backend Linux app identity resolution.
//!
//! Compositors and window managers report different raw identifiers for the same
//! application: X11 `WM_CLASS` (`"Google-chrome"`, `"Org.xfce.mousepad"`, `"XTerm"`),
//! Wayland `app_id` (`"firefox"`, `"org.mozilla.firefox"`), KWin `desktopFileName`,
//! GNOME `Shell.WindowTracker` ids, Flatpak/Snap wrappers, generic `"Electron"`
//! classes, and terminals hosting TUI programs.
//!
//! [`AppIdentityResolver`] normalizes those hints into a single stable app id
//! across backends so usage tracking, rules, and the browser extension
//! (`docs/browser.md`) agree on what app is in front.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Raw metadata reported by a compositor or window manager for one window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowHint {
    /// Primary class/app_id (Wayland `app_id`, Hyprland `class`, X11 `WM_CLASS` class,
    /// KWin `resourceClass`, GNOME `wm_class`).
    pub class: String,
    /// Secondary instance name when available (X11 `WM_CLASS` instance, KWin `resourceName`,
    /// GNOME `wm_class_instance`).
    pub instance: Option<String>,
    /// Desktop entry id when directly reported (KWin `desktopFileName`, GNOME app id,
    /// X11 `_GTK_APPLICATION_ID`).
    pub desktop_id: Option<String>,
    /// Window title, when available.
    pub title: Option<String>,
    /// Process id owning the window, when available.
    pub pid: Option<u32>,
}

impl WindowHint {
    pub fn from_class(class: impl Into<String>) -> Self {
        Self {
            class: class.into(),
            ..Self::default()
        }
    }
}

/// Resolved app identity for a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedApp {
    /// Stable canonical app id emitted in `Foreground::app`.
    pub id: String,
    /// Matched `.desktop` file id (without `.desktop`), if known.
    pub desktop_id: Option<String>,
    /// Lowercased aliases (raw class, instance, desktop id, container id) used
    /// when matching enforcement directives against live windows.
    pub aliases: Vec<String>,
}

impl ResolvedApp {
    /// Returns `true` if `target` refers to this window by canonical id or any known alias.
    pub fn matches_target(&self, target: &str) -> bool {
        if self.id == target || self.id.eq_ignore_ascii_case(target) {
            return true;
        }
        let target_norm = normalize_lookup_key(target);
        if let Some(canon_browser) = canonical_browser_id(&target_norm) {
            if self.id == canon_browser {
                return true;
            }
        }
        self.aliases
            .iter()
            .any(|a| a.eq_ignore_ascii_case(target) || normalize_lookup_key(a) == target_norm)
    }
}

/// Parsed fields from one `.desktop` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    /// Desktop id (relative path stem with `/` replaced by `-`, without `.desktop`).
    pub id: String,
    pub startup_wm_class: Option<String>,
    pub exec_bin: Option<String>,
    pub flatpak_id: Option<String>,
    pub snap_name: Option<String>,
    pub terminal: bool,
}

/// In-memory index of `.desktop` entries for fast, pure lookups.
#[derive(Debug, Clone, Default)]
pub struct DesktopIndex {
    entries: Vec<DesktopEntry>,
    by_id: HashMap<String, usize>,
    by_wm_class: HashMap<String, usize>,
    by_exec: HashMap<String, usize>,
    by_flatpak: HashMap<String, usize>,
    by_snap: HashMap<String, usize>,
}

impl DesktopIndex {
    /// Builds an index from already-parsed entries (used by unit tests and directory scans).
    pub fn from_entries(entries: Vec<DesktopEntry>) -> Self {
        let mut idx = Self::default();
        for entry in entries {
            idx.insert(entry);
        }
        idx
    }

    /// Scans standard Freedesktop, Flatpak, and Snap application directories.
    pub fn scan_system() -> Self {
        let dirs = default_desktop_dirs();
        Self::scan_dirs(&dirs)
    }

    /// Scans the given application directories in priority order (earlier directories win).
    pub fn scan_dirs(dirs: &[PathBuf]) -> Self {
        let mut idx = Self::default();
        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            scan_dir_recursive(dir, dir, &mut idx);
        }
        idx
    }

    fn insert(&mut self, entry: DesktopEntry) {
        let pos = self.entries.len();
        let id_key = normalize_lookup_key(&entry.id);
        let prefer = |existing_pos: usize, candidate: &DesktopEntry| -> bool {
            let existing = &self.entries[existing_pos];
            // Prefer non-debian-prefixed entries and entries with explicit StartupWMClass.
            let existing_debian = existing.id.starts_with("debian-");
            let candidate_debian = candidate.id.starts_with("debian-");
            if existing_debian && !candidate_debian {
                return true;
            }
            false
        };

        if !id_key.is_empty() {
            if let Some(&existing) = self.by_id.get(&id_key) {
                if prefer(existing, &entry) {
                    self.by_id.insert(id_key, pos);
                }
            } else {
                self.by_id.insert(id_key, pos);
            }
        }

        if let Some(ref wm_class) = entry.startup_wm_class {
            let key = normalize_lookup_key(wm_class);
            if !key.is_empty() {
                if let Some(&existing) = self.by_wm_class.get(&key) {
                    if prefer(existing, &entry) {
                        self.by_wm_class.insert(key, pos);
                    }
                } else {
                    self.by_wm_class.insert(key, pos);
                }
            }
        }

        if let Some(ref exec_bin) = entry.exec_bin {
            let key = normalize_lookup_key(exec_bin);
            if !key.is_empty() {
                if let Some(&existing) = self.by_exec.get(&key) {
                    if prefer(existing, &entry) {
                        self.by_exec.insert(key, pos);
                    }
                } else {
                    self.by_exec.insert(key, pos);
                }
            }
        }

        if let Some(ref fp) = entry.flatpak_id {
            let key = normalize_lookup_key(fp);
            if !key.is_empty() {
                self.by_flatpak.entry(key).or_insert(pos);
            }
        }

        if let Some(ref snap) = entry.snap_name {
            let key = normalize_lookup_key(snap);
            if !key.is_empty() {
                self.by_snap.entry(key).or_insert(pos);
            }
        }

        self.entries.push(entry);
    }

    pub fn lookup_by_id(&self, id: &str) -> Option<&DesktopEntry> {
        let key = normalize_lookup_key(id);
        self.by_id.get(&key).map(|&i| &self.entries[i])
    }

    pub fn lookup_by_wm_class(&self, wm_class: &str) -> Option<&DesktopEntry> {
        let key = normalize_lookup_key(wm_class);
        self.by_wm_class.get(&key).map(|&i| &self.entries[i])
    }

    pub fn lookup_by_exec(&self, bin: &str) -> Option<&DesktopEntry> {
        let key = normalize_lookup_key(bin);
        self.by_exec.get(&key).map(|&i| &self.entries[i])
    }

    pub fn lookup_by_flatpak(&self, flatpak_id: &str) -> Option<&DesktopEntry> {
        let key = normalize_lookup_key(flatpak_id);
        self.by_flatpak.get(&key).map(|&i| &self.entries[i])
    }

    pub fn lookup_by_snap(&self, snap_name: &str) -> Option<&DesktopEntry> {
        let key = normalize_lookup_key(snap_name);
        self.by_snap.get(&key).map(|&i| &self.entries[i])
    }

    pub fn lookup_any(&self, token: &str) -> Option<&DesktopEntry> {
        self.lookup_by_id(token)
            .or_else(|| self.lookup_by_wm_class(token))
            .or_else(|| self.lookup_by_exec(token))
    }

    pub fn lookup_terminal_app(&self, prog: &str) -> Option<&DesktopEntry> {
        let key = normalize_lookup_key(prog);
        self.entries.iter().find(|e| {
            e.terminal
                && (normalize_lookup_key(&e.id) == key
                    || e.exec_bin
                        .as_deref()
                        .is_some_and(|b| normalize_lookup_key(b) == key))
        })
    }
}

/// Foreground program running inside a terminal emulator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalChild {
    pub comm: String,
    pub cmdline: Vec<String>,
}

/// Snapshot of `/proc/<pid>` metadata used to disambiguate Flatpak, Snap,
/// Electron apps, and terminal children.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub comm: String,
    pub exe: Option<String>,
    pub cmdline: Vec<String>,
    pub cgroup: Option<String>,
    pub chrome_desktop: Option<String>,
    pub snap_instance_name: Option<String>,
    pub flatpak_id: Option<String>,
    pub terminal_foreground_child: Option<TerminalChild>,
}

/// Resolves raw window hints + optional process info to stable app identities.
#[derive(Debug, Clone)]
pub struct AppIdentityResolver {
    desktops: DesktopIndex,
}

impl AppIdentityResolver {
    pub fn new(desktops: DesktopIndex) -> Self {
        Self { desktops }
    }

    /// Global process-wide resolver initialized from the host's `.desktop` directories.
    pub fn global() -> &'static Self {
        static RESOLVER: OnceLock<AppIdentityResolver> = OnceLock::new();
        RESOLVER.get_or_init(|| Self::new(DesktopIndex::scan_system()))
    }

    /// Resolves a window hint using live `/proc/<pid>` inspection when `hint.pid` is present.
    pub fn resolve_live(&self, hint: &WindowHint) -> ResolvedApp {
        let proc_info = hint.pid.and_then(read_process_info);
        self.resolve(hint, proc_info.as_ref())
    }

    /// Pure resolution from a [`WindowHint`] and optional recorded [`ProcessInfo`].
    pub fn resolve(&self, hint: &WindowHint, proc_info: Option<&ProcessInfo>) -> ResolvedApp {
        let mut aliases = Vec::new();
        push_alias(&mut aliases, &hint.class);
        if let Some(ref inst) = hint.instance {
            push_alias(&mut aliases, inst);
        }
        if let Some(ref did) = hint.desktop_id {
            push_alias(&mut aliases, strip_desktop_suffix(did));
        }

        // 1. Flatpak identity (from process metadata, cgroup, or desktop entry).
        let flatpak_id = proc_info
            .and_then(|p| {
                p.flatpak_id
                    .clone()
                    .or_else(|| parse_flatpak_cgroup(p.cgroup.as_deref()))
            })
            .or_else(|| {
                hint.desktop_id
                    .as_deref()
                    .and_then(|d| self.desktops.lookup_by_id(d))
                    .and_then(|e| e.flatpak_id.clone())
            })
            .or_else(|| {
                self.desktops
                    .lookup_any(&hint.class)
                    .and_then(|e| e.flatpak_id.clone())
            });

        if let Some(ref fp) = flatpak_id {
            push_alias(&mut aliases, fp);
            if let Some(browser) = canonical_browser_id(fp)
                .or_else(|| canonical_browser_id(&hint.class))
                .or_else(|| hint.instance.as_deref().and_then(canonical_browser_id))
            {
                return ResolvedApp {
                    id: browser.to_owned(),
                    desktop_id: Some(fp.clone()),
                    aliases,
                };
            }
            let desktop_id = self
                .desktops
                .lookup_by_flatpak(fp)
                .map(|e| e.id.clone())
                .unwrap_or_else(|| fp.clone());
            push_alias(&mut aliases, &desktop_id);
            return ResolvedApp {
                id: desktop_id.clone(),
                desktop_id: Some(desktop_id),
                aliases,
            };
        }

        // 2. Snap identity (from env, cgroup, /snap/<name>/ path, or desktop entry).
        let snap_name = proc_info
            .and_then(|p| {
                p.snap_instance_name
                    .clone()
                    .or_else(|| parse_snap_cgroup(p.cgroup.as_deref()))
                    .or_else(|| parse_snap_path(p.exe.as_deref()))
                    .or_else(|| {
                        p.cmdline
                            .first()
                            .and_then(|c| parse_snap_path(Some(c.as_str())))
                    })
            })
            .or_else(|| {
                hint.desktop_id
                    .as_deref()
                    .and_then(|d| self.desktops.lookup_by_id(d))
                    .and_then(|e| e.snap_name.clone())
            })
            .or_else(|| hint.desktop_id.as_deref().and_then(parse_snap_desktop_id));

        if let Some(ref snap) = snap_name {
            push_alias(&mut aliases, snap);
            if let Some(browser) = canonical_browser_id(snap)
                .or_else(|| canonical_browser_id(&hint.class))
                .or_else(|| hint.instance.as_deref().and_then(canonical_browser_id))
            {
                return ResolvedApp {
                    id: browser.to_owned(),
                    desktop_id: self.desktops.lookup_by_snap(snap).map(|e| e.id.clone()),
                    aliases,
                };
            }
            let canonical_snap = normalize_snap_instance(snap);
            push_alias(&mut aliases, &canonical_snap);
            return ResolvedApp {
                id: canonical_snap,
                desktop_id: self.desktops.lookup_by_snap(snap).map(|e| e.id.clone()),
                aliases,
            };
        }

        // 3. Electron / Chromium wrapper disambiguation when multiple apps share
        // a generic class like "Electron" or "electron".
        if is_generic_electron_class(&hint.class) {
            if let Some(resolved) = self.disambiguate_electron(hint, proc_info, &mut aliases) {
                return resolved;
            }
        }

        // 4. Canonical browser identity (aligned with docs/browser.md).
        if let Some(browser) = find_browser_id(hint, proc_info) {
            let desktop = self
                .desktops
                .lookup_any(browser)
                .or_else(|| self.desktops.lookup_any(&hint.class))
                .map(|e| e.id.clone());
            if let Some(ref d) = desktop {
                push_alias(&mut aliases, d);
            }
            return ResolvedApp {
                id: browser.to_owned(),
                desktop_id: desktop,
                aliases,
            };
        }

        // 5. Terminal emulator running a foreground TUI program.
        // Only inspect child processes when the window uses the terminal's own
        // default class (custom `--class` / `-a` overrides stay distinct).
        if let Some(terminal_id) = canonical_terminal_id(hint, proc_info) {
            push_alias(&mut aliases, terminal_id);
            if let Some(child_prog) = proc_info
                .and_then(|p| p.terminal_foreground_child.as_ref())
                .and_then(extract_terminal_program)
            {
                let desktop = self.desktops.lookup_terminal_app(&child_prog);
                let id = desktop
                    .map(|e| clean_desktop_id(&e.id))
                    .unwrap_or_else(|| child_prog.clone());
                push_alias(&mut aliases, &child_prog);
                return ResolvedApp {
                    id,
                    desktop_id: desktop.map(|e| e.id.clone()),
                    aliases,
                };
            }
            let desktop = self
                .desktops
                .lookup_any(&hint.class)
                .or_else(|| {
                    hint.desktop_id
                        .as_deref()
                        .and_then(|d| self.desktops.lookup_by_id(d))
                })
                .or_else(|| self.desktops.lookup_any(terminal_id));
            return ResolvedApp {
                id: terminal_id.to_owned(),
                desktop_id: desktop.map(|e| e.id.clone()),
                aliases,
            };
        }

        // 6. Standard Freedesktop `.desktop` entry mapping.
        let matched_entry = hint
            .desktop_id
            .as_deref()
            .and_then(|d| self.desktops.lookup_by_id(d))
            .or_else(|| self.desktops.lookup_by_id(&hint.class))
            .or_else(|| self.desktops.lookup_by_wm_class(&hint.class))
            .or_else(|| {
                hint.instance.as_deref().and_then(|i| {
                    if hint.class.trim().is_empty() {
                        self.desktops
                            .lookup_by_wm_class(i)
                            .or_else(|| self.desktops.lookup_by_id(i))
                            .or_else(|| self.desktops.lookup_by_exec(i))
                    } else {
                        // Only match explicit StartupWMClass on instance when class didn't match,
                        // so `xterm -class custom-app` (instance="xterm") doesn't get clobbered.
                        self.desktops.lookup_by_wm_class(i)
                    }
                })
            })
            .or_else(|| self.desktops.lookup_by_exec(&hint.class))
            .or_else(|| {
                if hint.class.trim().is_empty() {
                    proc_info
                        .and_then(|p| p.exe.as_deref())
                        .and_then(file_basename)
                        .and_then(|b| self.desktops.lookup_by_exec(b))
                } else {
                    None
                }
            });

        if let Some(entry) = matched_entry {
            let id = clean_desktop_id(&entry.id);
            push_alias(&mut aliases, &entry.id);
            push_alias(&mut aliases, &id);
            return ResolvedApp {
                id,
                desktop_id: Some(entry.id.clone()),
                aliases,
            };
        }

        // 7. Fallback: explicit desktop_id (without .desktop), else raw class, else instance.
        if let Some(ref did) = hint.desktop_id {
            let cleaned = clean_desktop_id(did);
            if !cleaned.is_empty() {
                push_alias(&mut aliases, &cleaned);
                return ResolvedApp {
                    id: cleaned.clone(),
                    desktop_id: Some(strip_desktop_suffix(did).to_owned()),
                    aliases,
                };
            }
        }

        let fallback = if !hint.class.trim().is_empty() {
            hint.class.trim().to_owned()
        } else {
            hint.instance
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_owned()
        };

        ResolvedApp {
            id: fallback,
            desktop_id: None,
            aliases,
        }
    }

    fn disambiguate_electron(
        &self,
        hint: &WindowHint,
        proc_info: Option<&ProcessInfo>,
        aliases: &mut Vec<String>,
    ) -> Option<ResolvedApp> {
        // 1. CHROME_DESKTOP env var (set by Electron/Chromium desktop launchers).
        if let Some(chrome_desktop) = proc_info.and_then(|p| p.chrome_desktop.as_deref()) {
            let stem = strip_desktop_suffix(chrome_desktop);
            if !stem.is_empty() && !is_generic_electron_class(stem) {
                push_alias(aliases, stem);
                if let Some(entry) = self.desktops.lookup_by_id(stem) {
                    let id = clean_desktop_id(&entry.id);
                    return Some(ResolvedApp {
                        id,
                        desktop_id: Some(entry.id.clone()),
                        aliases: aliases.clone(),
                    });
                }
                return Some(ResolvedApp {
                    id: stem.to_ascii_lowercase(),
                    desktop_id: Some(stem.to_owned()),
                    aliases: aliases.clone(),
                });
            }
        }

        // 2. Explicit non-generic desktop_id from compositor.
        if let Some(did) = hint.desktop_id.as_deref().map(strip_desktop_suffix) {
            if !did.is_empty() && !is_generic_electron_class(did) {
                push_alias(aliases, did);
                if let Some(entry) = self.desktops.lookup_by_id(did) {
                    let id = clean_desktop_id(&entry.id);
                    return Some(ResolvedApp {
                        id,
                        desktop_id: Some(entry.id.clone()),
                        aliases: aliases.clone(),
                    });
                }
                return Some(ResolvedApp {
                    id: clean_desktop_id(did),
                    desktop_id: Some(did.to_owned()),
                    aliases: aliases.clone(),
                });
            }
        }

        // 3. Inspect cmdline for `.asar` / `resources/app` / `--app-id=` / `--class=`.
        if let Some(proc) = proc_info {
            if let Some(app_name) = extract_electron_app_from_cmdline(&proc.cmdline) {
                push_alias(aliases, &app_name);
                if let Some(entry) = self.desktops.lookup_any(&app_name) {
                    let id = clean_desktop_id(&entry.id);
                    return Some(ResolvedApp {
                        id,
                        desktop_id: Some(entry.id.clone()),
                        aliases: aliases.clone(),
                    });
                }
                return Some(ResolvedApp {
                    id: app_name,
                    desktop_id: None,
                    aliases: aliases.clone(),
                });
            }

            // 4. Executable basename if not generic `electron*`.
            if let Some(bin) = proc.exe.as_deref().and_then(file_basename) {
                if !bin.is_empty() && !is_generic_electron_class(bin) {
                    let lower = bin.to_ascii_lowercase();
                    push_alias(aliases, &lower);
                    if let Some(entry) = self.desktops.lookup_any(&lower) {
                        let id = clean_desktop_id(&entry.id);
                        return Some(ResolvedApp {
                            id,
                            desktop_id: Some(entry.id.clone()),
                            aliases: aliases.clone(),
                        });
                    }
                    return Some(ResolvedApp {
                        id: lower,
                        desktop_id: None,
                        aliases: aliases.clone(),
                    });
                }
            }
        }

        None
    }
}

/// Maps any known browser app id, WM_CLASS, Flatpak id, Snap name, or executable
/// name to the canonical browser id specified in `docs/browser.md`.
pub fn canonical_browser_id(raw: &str) -> Option<&'static str> {
    let key = normalize_lookup_key(raw);
    match key.as_str() {
        "firefox"
        | "firefox-bin"
        | "firefox-esr"
        | "firefox-nightly"
        | "firefox-developer-edition"
        | "firefoxdeveloperedition"
        | "navigator"
        | "org.mozilla.firefox"
        | "org.mozilla.firefox-esr"
        | "firefox_firefox" => Some("firefox"),

        "google-chrome"
        | "google-chrome-stable"
        | "google-chrome-beta"
        | "google-chrome-unstable"
        | "chrome"
        | "com.google.chrome" => Some("google-chrome"),

        "chromium"
        | "chromium-browser"
        | "chromium-devel"
        | "headless_shell"
        | "org.chromium.chromium"
        | "chromium_chromium" => Some("chromium"),

        "brave"
        | "brave-browser"
        | "brave-browser-beta"
        | "brave-browser-nightly"
        | "com.brave.browser"
        | "brave_brave" => Some("brave-browser"),

        "zen"
        | "zen-bin"
        | "zen-alpha"
        | "zen-beta"
        | "zen-twilight"
        | "app.zen_browser.zen"
        | "io.github.zen_browser.zen" => Some("zen"),

        "librewolf" | "librewolf-bin" | "io.gitlab.librewolf-community" | "librewolf_librewolf" => {
            Some("librewolf")
        }

        "msedge"
        | "microsoft-edge"
        | "microsoft-edge-stable"
        | "microsoft-edge-beta"
        | "microsoft-edge-dev"
        | "com.microsoft.edge" => Some("microsoft-edge"),

        "vivaldi" | "vivaldi-stable" | "vivaldi-bin" | "com.vivaldi.vivaldi" => Some("vivaldi"),
        "opera" | "com.opera.opera" | "opera_opera" => Some("opera"),
        _ => None,
    }
}

fn find_browser_id(hint: &WindowHint, proc_info: Option<&ProcessInfo>) -> Option<&'static str> {
    canonical_browser_id(&hint.class)
        .or_else(|| hint.desktop_id.as_deref().and_then(canonical_browser_id))
        .or_else(|| hint.instance.as_deref().and_then(canonical_browser_id))
        .or_else(|| {
            // Only fall back to process executable if class isn't a custom PWA/Electron override.
            if hint.class.is_empty() || hint.class.eq_ignore_ascii_case("navigator") {
                proc_info
                    .and_then(|p| p.exe.as_deref())
                    .and_then(file_basename)
                    .and_then(canonical_browser_id)
            } else {
                None
            }
        })
}

fn canonical_terminal_id(
    hint: &WindowHint,
    proc_info: Option<&ProcessInfo>,
) -> Option<&'static str> {
    // Only treat the window as a terminal if its class (or desktop_id when class is empty)
    // is a default terminal class. Custom `--class` / `-a` overrides (e.g. `foot -a killjoy-throwaway`)
    // intentionally do NOT match here so they keep their custom app id.
    let key = if !hint.class.is_empty() {
        normalize_lookup_key(&hint.class)
    } else if let Some(ref did) = hint.desktop_id {
        normalize_lookup_key(did)
    } else {
        return None;
    };

    let matched = match key.as_str() {
        "foot" | "footclient" | "foot-server" => Some("foot"),
        "xterm" | "uxterm" | "debian-xterm" | "debian-uxterm" => Some("xterm"),
        "kitty" => Some("kitty"),
        "alacritty" => Some("alacritty"),
        "wezterm" | "org.wezfurlong.wezterm" => Some("wezterm"),
        "ghostty" | "com.mitchellh.ghostty" => Some("ghostty"),
        "konsole" | "org.kde.konsole" => Some("konsole"),
        "gnome-terminal" | "gnome-terminal-server" | "org.gnome.terminal" => Some("gnome-terminal"),
        "xfce4-terminal" => Some("xfce4-terminal"),
        "tilix" | "com.gexperts.tilix" => Some("tilix"),
        "terminator" => Some("terminator"),
        "urxvt" | "rxvt" | "rxvt-unicode" => Some("urxvt"),
        "st" | "st-256color" => Some("st"),
        "kgx" | "org.gnome.console" => Some("gnome-console"),
        "ptyxis" | "org.gnome.ptyxis" => Some("ptyxis"),
        _ => None,
    };

    if matched.is_some() {
        return matched;
    }

    // Check if class is empty and exe is a known terminal.
    if hint.class.is_empty() {
        if let Some(bin) = proc_info
            .and_then(|p| p.exe.as_deref())
            .and_then(file_basename)
        {
            return match bin.to_ascii_lowercase().as_str() {
                "foot" | "footclient" => Some("foot"),
                "xterm" => Some("xterm"),
                "kitty" => Some("kitty"),
                "alacritty" => Some("alacritty"),
                _ => None,
            };
        }
    }

    None
}

fn is_shell_or_trivial_command(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ash"
            | "csh"
            | "tcsh"
            | "ksh"
            | "nu"
            | "elvish"
            | "pwsh"
            | "login"
            | "env"
            | "sudo"
            | "doas"
            | "sleep"
            | "cat"
            | "tail"
            | "true"
            | "false"
            | "yes"
            | "tee"
    )
}

fn extract_terminal_program(child: &TerminalChild) -> Option<String> {
    let raw_bin = child
        .cmdline
        .first()
        .and_then(|a| file_basename(a))
        .unwrap_or(child.comm.as_str())
        .trim_start_matches('-');

    let lower = raw_bin.to_ascii_lowercase();
    if lower.is_empty() || is_shell_or_trivial_command(&lower) {
        return None;
    }

    // For script interpreters (`python3 foo.py`), use the script stem if clear.
    if matches!(
        lower.as_str(),
        "python" | "python3" | "node" | "ruby" | "perl"
    ) {
        if let Some(script) = child
            .cmdline
            .iter()
            .skip(1)
            .find(|arg| !arg.starts_with('-'))
            .and_then(|arg| file_basename(arg))
        {
            let stem = script
                .strip_suffix(".py")
                .or_else(|| script.strip_suffix(".js"))
                .or_else(|| script.strip_suffix(".rb"))
                .unwrap_or(script)
                .to_ascii_lowercase();
            if !stem.is_empty() && !is_shell_or_trivial_command(&stem) {
                return Some(stem);
            }
        }
    }

    Some(lower)
}

fn is_generic_electron_class(class: &str) -> bool {
    let lower = strip_desktop_suffix(class).trim().to_ascii_lowercase();
    if lower == "electron" {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("electron") {
        if !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_digit() || c == '-' || c == '.')
        {
            return true;
        }
    }
    false
}

fn extract_electron_app_from_cmdline(cmdline: &[String]) -> Option<String> {
    // Look for `--app-id=...` or `--class=...` (ignoring generic electron).
    for arg in cmdline.iter().skip(1) {
        for prefix in ["--app-id=", "--class=", "--name="] {
            if let Some(val) = arg.strip_prefix(prefix) {
                let cleaned = val.trim();
                if !cleaned.is_empty() && !is_generic_electron_class(cleaned) {
                    return Some(cleaned.to_ascii_lowercase());
                }
            }
        }
    }

    // Look for `.asar` or `resources/app` paths in argv.
    const GENERIC_DIRS: &[&str] = &[
        "resources",
        "resource",
        "app",
        "asar",
        "dist",
        "build",
        "share",
        "lib",
        "lib64",
        "usr",
        "opt",
        "local",
        "bin",
        "electron",
        "node_modules",
    ];
    for arg in cmdline.iter().skip(1) {
        if arg.starts_with('-') {
            continue;
        }
        let path = Path::new(arg);
        let is_asar = arg.ends_with(".asar");
        let is_resources_app = arg.contains("/resources/app") || arg.ends_with("/app");
        if is_asar || is_resources_app {
            for comp in path.components().rev() {
                let s = comp.as_os_str().to_string_lossy();
                let stem = s.strip_suffix(".asar").unwrap_or(&s);
                let lower = stem.to_ascii_lowercase();
                if lower.is_empty()
                    || lower == "/"
                    || GENERIC_DIRS.contains(&lower.as_str())
                    || is_generic_electron_class(&lower)
                {
                    continue;
                }
                return Some(lower);
            }
        }
    }

    None
}

fn parse_flatpak_cgroup(cgroup: Option<&str>) -> Option<String> {
    let cgroup = cgroup?;
    for line in cgroup.lines() {
        // systemd scope format: `app-flatpak-org.gimp.GIMP-1234.scope`
        if let Some(idx) = line.find("app-flatpak-") {
            let rest = &line[idx + "app-flatpak-".len()..];
            let rest = rest.split('/').next().unwrap_or(rest);
            let rest = rest.strip_suffix(".scope").unwrap_or(rest);
            if let Some((app_id, pid_part)) = rest.rsplit_once('-') {
                if !app_id.is_empty() && pid_part.chars().all(|c| c.is_ascii_digit()) {
                    return Some(app_id.to_owned());
                }
            }
            if !rest.is_empty() {
                return Some(rest.to_owned());
            }
        }
    }
    None
}

fn parse_snap_cgroup(cgroup: Option<&str>) -> Option<String> {
    let cgroup = cgroup?;
    for line in cgroup.lines() {
        // systemd scope format: `snap.firefox.firefox-1234.scope` or `snap.slack.slack.1234.scope`
        if let Some(idx) = line.find("snap.") {
            let rest = &line[idx + "snap.".len()..];
            if let Some((snap_name, _)) = rest.split_once('.') {
                if !snap_name.is_empty() {
                    return Some(snap_name.to_owned());
                }
            }
        }
    }
    None
}

fn parse_snap_path(path: Option<&str>) -> Option<String> {
    let path = path?;
    let rest = path.strip_prefix("/snap/")?;
    let name = rest.split('/').next()?;
    (!name.is_empty() && name != "bin").then(|| name.to_owned())
}

fn parse_snap_desktop_id(desktop_id: &str) -> Option<String> {
    let stem = strip_desktop_suffix(desktop_id);
    let (a, b) = stem.split_once('_')?;
    if !a.is_empty() && a.eq_ignore_ascii_case(b) {
        Some(a.to_ascii_lowercase())
    } else {
        None
    }
}

fn normalize_snap_instance(snap: &str) -> String {
    // Strip snap parallel-install instance suffix (`slack_2` -> `slack`) if numeric.
    if let Some((base, suffix)) = snap.split_once('_') {
        if !base.is_empty()
            && (suffix.chars().all(|c| c.is_ascii_digit()) || suffix.eq_ignore_ascii_case(base))
        {
            return base.to_ascii_lowercase();
        }
    }
    snap.to_ascii_lowercase()
}

fn strip_desktop_suffix(s: &str) -> &str {
    let trimmed = s.trim();
    trimmed
        .strip_suffix(".desktop")
        .or_else(|| trimmed.strip_suffix(".DESKTOP"))
        .unwrap_or(trimmed)
}

fn clean_desktop_id(s: &str) -> String {
    let stem = strip_desktop_suffix(s);
    if let Some(rest) = stem.strip_prefix("debian-") {
        if !rest.is_empty() {
            return rest.to_owned();
        }
    }
    stem.to_owned()
}

fn normalize_lookup_key(s: &str) -> String {
    strip_desktop_suffix(s).to_ascii_lowercase()
}

fn file_basename(path: &str) -> Option<&str> {
    Path::new(path).file_name().and_then(|s| s.to_str())
}

fn push_alias(aliases: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    if !aliases.iter().any(|a| a.eq_ignore_ascii_case(trimmed)) {
        aliases.push(trimmed.to_owned());
    }
}

/// Parses the `[Desktop Entry]` section of a `.desktop` file.
pub fn parse_desktop_file(id: &str, contents: &str) -> Option<DesktopEntry> {
    let mut in_entry = false;
    let mut startup_wm_class = None;
    let mut exec_bin = None;
    let mut flatpak_id = None;
    let mut snap_name = None;
    let mut terminal = false;
    let mut is_application = true;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "Type" => {
                if val != "Application" {
                    is_application = false;
                }
            }
            "StartupWMClass" if !val.is_empty() => {
                startup_wm_class = Some(val.to_owned());
            }
            "Exec" if !val.is_empty() => {
                let (bin, fp, snap) = parse_exec_line(val);
                exec_bin = bin;
                if flatpak_id.is_none() {
                    flatpak_id = fp;
                }
                if snap_name.is_none() {
                    snap_name = snap;
                }
            }
            "X-Flatpak" if !val.is_empty() => {
                flatpak_id = Some(val.to_owned());
            }
            "X-SnapInstanceName" | "X-SnapAppName" if !val.is_empty() && snap_name.is_none() => {
                snap_name = Some(val.to_owned());
            }
            "Terminal" => {
                terminal = val.eq_ignore_ascii_case("true");
            }
            _ => {}
        }
    }

    if !is_application {
        return None;
    }

    Some(DesktopEntry {
        id: strip_desktop_suffix(id).to_owned(),
        startup_wm_class,
        exec_bin,
        flatpak_id,
        snap_name,
        terminal,
    })
}

fn parse_exec_line(exec: &str) -> (Option<String>, Option<String>, Option<String>) {
    let tokens: Vec<String> = split_desktop_exec(exec);
    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = &tokens[idx];
        let bin = file_basename(tok).unwrap_or(tok.as_str());
        if bin == "env" || tok.contains('=') {
            idx += 1;
            continue;
        }
        if bin == "flatpak" {
            // `flatpak run [--branch=...] <app-id>`
            let fp = tokens[idx + 1..]
                .iter()
                .skip_while(|t| *t == "run" || t.starts_with('-'))
                .find(|t| !t.starts_with('-'))
                .cloned();
            return (Some("flatpak".to_owned()), fp, None);
        }
        if bin == "snap" {
            // `snap run <snap-name>`
            let snap = tokens[idx + 1..]
                .iter()
                .skip_while(|t| *t == "run" || t.starts_with('-'))
                .find(|t| !t.starts_with('-'))
                .cloned();
            return (Some("snap".to_owned()), None, snap);
        }
        if let Some(snap) = parse_snap_path(Some(tok.as_str())) {
            return (Some(bin.to_owned()), None, Some(snap));
        }
        return (Some(bin.to_owned()), None, None);
    }
    (None, None, None)
}

fn split_desktop_exec(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escape = false;

    for ch in exec.chars() {
        if escape {
            cur.push(ch);
            escape = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escape = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn default_desktop_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: PathBuf| {
        if seen.insert(p.clone()) {
            dirs.push(p);
        }
    };

    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        push(PathBuf::from(data_home).join("applications"));
    } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let home = PathBuf::from(home);
        push(home.join(".local/share/applications"));
        push(home.join(".local/share/flatpak/exports/share/applications"));
    }

    if let Some(data_dirs) = std::env::var_os("XDG_DATA_DIRS").filter(|v| !v.is_empty()) {
        for dir in std::env::split_paths(&data_dirs) {
            push(dir.join("applications"));
        }
    } else {
        push(PathBuf::from("/usr/local/share/applications"));
        push(PathBuf::from("/usr/share/applications"));
    }

    push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    dirs
}

fn scan_dir_recursive(root: &Path, dir: &Path, idx: &mut DesktopIndex) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            scan_dir_recursive(root, &path, idx);
        } else if path.extension().and_then(|e| e.to_str()) == Some("desktop") {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let id = rel
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "-");
            if let Ok(text) = fs::read_to_string(&path) {
                if let Some(entry) = parse_desktop_file(&id, &text) {
                    idx.insert(entry);
                }
            }
        }
    }
}

/// Reads process metadata from `/proc/<pid>` on Linux.
pub fn read_process_info(pid: u32) -> Option<ProcessInfo> {
    if pid <= 1 {
        return None;
    }
    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    if !proc_dir.is_dir() {
        return None;
    }

    let comm = fs::read_to_string(proc_dir.join("comm"))
        .ok()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let exe = fs::read_link(proc_dir.join("exe"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let cmdline = read_proc_cmdline(&proc_dir);
    let cgroup = fs::read_to_string(proc_dir.join("cgroup")).ok();
    let (chrome_desktop, snap_instance_name) = read_proc_env_hints(&proc_dir);
    let flatpak_id =
        read_flatpak_info(&proc_dir).or_else(|| parse_flatpak_cgroup(cgroup.as_deref()));
    let terminal_foreground_child = find_terminal_foreground_child(pid);

    Some(ProcessInfo {
        pid,
        comm,
        exe,
        cmdline,
        cgroup,
        chrome_desktop,
        snap_instance_name,
        flatpak_id,
        terminal_foreground_child,
    })
}

fn read_proc_cmdline(proc_dir: &Path) -> Vec<String> {
    let Ok(bytes) = fs::read(proc_dir.join("cmdline")) else {
        return Vec::new();
    };
    bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

fn read_proc_env_hints(proc_dir: &Path) -> (Option<String>, Option<String>) {
    let Ok(bytes) = fs::read(proc_dir.join("environ")) else {
        return (None, None);
    };
    let mut chrome_desktop = None;
    let mut snap_name = None;
    for entry in bytes.split(|&b| b == 0) {
        let s = String::from_utf8_lossy(entry);
        if let Some(val) = s.strip_prefix("CHROME_DESKTOP=") {
            if !val.is_empty() {
                chrome_desktop = Some(val.to_owned());
            }
        } else if let Some(val) = s.strip_prefix("SNAP_INSTANCE_NAME=") {
            if !val.is_empty() {
                snap_name = Some(val.to_owned());
            }
        } else if let Some(val) = s.strip_prefix("SNAP_NAME=") {
            if !val.is_empty() && snap_name.is_none() {
                snap_name = Some(val.to_owned());
            }
        }
    }
    (chrome_desktop, snap_name)
}

fn read_flatpak_info(proc_dir: &Path) -> Option<String> {
    let text = fs::read_to_string(proc_dir.join("root/.flatpak-info")).ok()?;
    parse_flatpak_info(&text)
}

/// Parses `name=<app_id>` from the `[Application]` section of a `.flatpak-info` file.
pub fn parse_flatpak_info(contents: &str) -> Option<String> {
    let mut in_app = false;
    for raw in contents.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_app = line == "[Application]";
            continue;
        }
        if in_app {
            if let Some(val) = line.strip_prefix("name=") {
                let val = val.trim();
                if !val.is_empty() {
                    return Some(val.to_owned());
                }
            }
        }
    }
    None
}

/// Inspects direct children and the controlling terminal foreground process group
/// (`tpgid`) of a terminal emulator process to find the active TUI program.
fn find_terminal_foreground_child(terminal_pid: u32) -> Option<TerminalChild> {
    let children = direct_children(terminal_pid);
    for child_pid in children {
        if let Some(tpgid) = read_proc_tpgid(child_pid) {
            if tpgid > 1 && tpgid != terminal_pid {
                let fg_dir = PathBuf::from(format!("/proc/{tpgid}"));
                let comm = fs::read_to_string(fg_dir.join("comm"))
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default();
                let cmdline = read_proc_cmdline(&fg_dir);
                if !comm.is_empty() || !cmdline.is_empty() {
                    return Some(TerminalChild { comm, cmdline });
                }
            }
        }
        let child_dir = PathBuf::from(format!("/proc/{child_pid}"));
        let comm = fs::read_to_string(child_dir.join("comm"))
            .ok()
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        let cmdline = read_proc_cmdline(&child_dir);
        if !comm.is_empty() && !is_shell_or_trivial_command(&comm) {
            return Some(TerminalChild { comm, cmdline });
        }
    }
    None
}

fn direct_children(pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let task_dir = format!("/proc/{pid}/task");
    let Ok(tasks) = fs::read_dir(task_dir) else {
        return out;
    };
    for task in tasks.flatten() {
        let children_path = task.path().join("children");
        if let Ok(text) = fs::read_to_string(children_path) {
            for tok in text.split_whitespace() {
                if let Ok(cpid) = tok.parse::<u32>() {
                    if !out.contains(&cpid) {
                        out.push(cpid);
                    }
                }
            }
        }
    }
    out
}

/// Extracts `tpgid` (field 8, 1-indexed) from `/proc/<pid>/stat`.
pub fn parse_proc_stat_tpgid(stat: &str) -> Option<u32> {
    // Field 2 `(comm)` can contain spaces and parentheses; find the last `)`.
    let after_comm = stat.rsplit_once(')')?.1.trim_start();
    // Fields after `)`: 3=state, 4=ppid, 5=pgrp, 6=session, 7=tty_nr, 8=tpgid
    let tpgid_str = after_comm.split_whitespace().nth(5)?;
    let tpgid = tpgid_str.parse::<i32>().ok()?;
    u32::try_from(tpgid).ok().filter(|&p| p > 0)
}

fn read_proc_tpgid(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_proc_stat_tpgid(&stat)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded_desktop_index() -> DesktopIndex {
        let files: &[(&str, &str)] = &[
            (
                "org.xfce.mousepad.desktop",
                "[Desktop Entry]\nType=Application\nName=Mousepad\nExec=mousepad %F\nStartupWMClass=mousepad\n",
            ),
            (
                "debian-xterm.desktop",
                "[Desktop Entry]\nType=Application\nName=XTerm\nExec=xterm\n",
            ),
            (
                "google-chrome.desktop",
                "[Desktop Entry]\nType=Application\nName=Google Chrome\nExec=/usr/bin/google-chrome-stable %U\nStartupWMClass=Google-chrome\n",
            ),
            (
                "org.mozilla.firefox.desktop",
                "[Desktop Entry]\nType=Application\nName=Firefox\nExec=flatpak run org.mozilla.firefox %u\nX-Flatpak=org.mozilla.firefox\n",
            ),
            (
                "org.gimp.GIMP.desktop",
                "[Desktop Entry]\nType=Application\nName=GIMP\nExec=flatpak run org.gimp.GIMP %U\nX-Flatpak=org.gimp.GIMP\nStartupWMClass=Gimp-2.10\n",
            ),
            (
                "slack_slack.desktop",
                "[Desktop Entry]\nType=Application\nName=Slack\nExec=/snap/bin/slack %U\nX-SnapInstanceName=slack\nStartupWMClass=Slack\n",
            ),
            (
                "obsidian.desktop",
                "[Desktop Entry]\nType=Application\nName=Obsidian\nExec=/usr/bin/obsidian %U\nStartupWMClass=obsidian\n",
            ),
            (
                "element-desktop.desktop",
                "[Desktop Entry]\nType=Application\nName=Element\nExec=/usr/bin/element-desktop %U\nStartupWMClass=Element\n",
            ),
            (
                "nvim.desktop",
                "[Desktop Entry]\nType=Application\nName=Neovim\nExec=nvim %F\nTerminal=true\n",
            ),
            (
                "htop.desktop",
                "[Desktop Entry]\nType=Application\nName=Htop\nExec=htop\nTerminal=true\n",
            ),
            (
                "foot.desktop",
                "[Desktop Entry]\nType=Application\nName=Foot\nExec=foot\n",
            ),
        ];

        let entries = files
            .iter()
            .filter_map(|(id, body)| parse_desktop_file(id, body))
            .collect();
        DesktopIndex::from_entries(entries)
    }

    #[test]
    fn maps_browsers_consistently_across_x11_wayland_flatpak_and_snap() {
        let resolver = AppIdentityResolver::new(recorded_desktop_index());

        // X11 Google Chrome (`google-chrome`, `Google-chrome`)
        let chrome_x11 = resolver.resolve(
            &WindowHint {
                class: "Google-chrome".into(),
                instance: Some("google-chrome".into()),
                ..WindowHint::default()
            },
            None,
        );
        assert_eq!(chrome_x11.id, "google-chrome");
        assert!(chrome_x11.matches_target("google-chrome"));
        assert!(chrome_x11.matches_target("Google-chrome"));

        // Flatpak Firefox on Wayland (`org.mozilla.firefox`)
        let ff_flatpak = resolver.resolve(
            &WindowHint {
                class: "org.mozilla.firefox".into(),
                ..WindowHint::default()
            },
            Some(&ProcessInfo {
                flatpak_id: Some("org.mozilla.firefox".into()),
                ..ProcessInfo::default()
            }),
        );
        assert_eq!(ff_flatpak.id, "firefox");
        assert_eq!(
            ff_flatpak.desktop_id.as_deref(),
            Some("org.mozilla.firefox")
        );

        // X11 Firefox (`Navigator`, `firefox-esr`)
        let ff_x11 = resolver.resolve(
            &WindowHint {
                class: "firefox-esr".into(),
                instance: Some("Navigator".into()),
                ..WindowHint::default()
            },
            None,
        );
        assert_eq!(ff_x11.id, "firefox");

        // Snap Chromium (`chromium_chromium`)
        let snap_chromium = resolver.resolve(
            &WindowHint {
                class: "Chromium-browser".into(),
                desktop_id: Some("chromium_chromium.desktop".into()),
                ..WindowHint::default()
            },
            Some(&ProcessInfo {
                snap_instance_name: Some("chromium".into()),
                ..ProcessInfo::default()
            }),
        );
        assert_eq!(snap_chromium.id, "chromium");

        // Brave / Zen / LibreWolf / Edge
        assert_eq!(
            resolver
                .resolve(&WindowHint::from_class("Brave-browser"), None)
                .id,
            "brave-browser"
        );
        assert_eq!(
            resolver
                .resolve(&WindowHint::from_class("app.zen_browser.zen"), None)
                .id,
            "zen"
        );
        assert_eq!(
            resolver
                .resolve(
                    &WindowHint::from_class("io.gitlab.librewolf-community"),
                    None
                )
                .id,
            "librewolf"
        );
        assert_eq!(
            resolver
                .resolve(&WindowHint::from_class("Microsoft-edge"), None)
                .id,
            "microsoft-edge"
        );
    }

    #[test]
    fn maps_desktop_entries_and_flatpak_and_snap_apps_consistently() {
        let resolver = AppIdentityResolver::new(recorded_desktop_index());

        // XFCE Mousepad reports `Org.xfce.mousepad` on X11, `org.xfce.mousepad` on Wayland
        let mp_x11 = resolver.resolve(
            &WindowHint {
                class: "Org.xfce.mousepad".into(),
                instance: Some("mousepad".into()),
                ..WindowHint::default()
            },
            None,
        );
        let mp_wl = resolver.resolve(
            &WindowHint {
                class: "org.xfce.mousepad".into(),
                desktop_id: Some("org.xfce.mousepad.desktop".into()),
                ..WindowHint::default()
            },
            None,
        );
        assert_eq!(mp_x11.id, "org.xfce.mousepad");
        assert_eq!(mp_wl.id, "org.xfce.mousepad");
        assert!(mp_x11.matches_target("Org.xfce.mousepad"));

        // Flatpak GIMP via cgroup + WM_CLASS `Gimp-2.10`
        let gimp = resolver.resolve(
            &WindowHint {
                class: "Gimp-2.10".into(),
                ..WindowHint::default()
            },
            Some(&ProcessInfo {
                cgroup: Some(
                    "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.gimp.GIMP-9123.scope\n"
                        .into(),
                ),
                ..ProcessInfo::default()
            }),
        );
        assert_eq!(gimp.id, "org.gimp.GIMP");
        assert!(gimp.matches_target("Gimp-2.10"));

        // Snap Slack via SNAP_INSTANCE_NAME and desktop id `slack_slack`
        let slack = resolver.resolve(
            &WindowHint {
                class: "Slack".into(),
                desktop_id: Some("slack_slack.desktop".into()),
                ..WindowHint::default()
            },
            Some(&ProcessInfo {
                snap_instance_name: Some("slack".into()),
                ..ProcessInfo::default()
            }),
        );
        assert_eq!(slack.id, "slack");
        assert!(slack.matches_target("Slack"));
    }

    #[test]
    fn disambiguates_electron_apps_sharing_the_same_class() {
        let resolver = AppIdentityResolver::new(recorded_desktop_index());

        // App 1: Obsidian launched through system Electron with `.asar` path
        let obsidian = resolver.resolve(
            &WindowHint {
                class: "Electron".into(),
                instance: Some("electron".into()),
                ..WindowHint::default()
            },
            Some(&ProcessInfo {
                comm: "electron".into(),
                exe: Some("/usr/lib/electron31/electron".into()),
                cmdline: vec![
                    "/usr/lib/electron31/electron".into(),
                    "/usr/lib/obsidian/app.asar".into(),
                ],
                ..ProcessInfo::default()
            }),
        );

        // App 2: Element launched through system Electron with CHROME_DESKTOP
        let element = resolver.resolve(
            &WindowHint {
                class: "Electron".into(),
                instance: Some("electron".into()),
                ..WindowHint::default()
            },
            Some(&ProcessInfo {
                comm: "electron".into(),
                exe: Some("/usr/lib/electron31/electron".into()),
                cmdline: vec![
                    "/usr/lib/electron31/electron".into(),
                    "/usr/share/element/resources/app.asar".into(),
                ],
                chrome_desktop: Some("element-desktop.desktop".into()),
                ..ProcessInfo::default()
            }),
        );

        assert_eq!(obsidian.id, "obsidian");
        assert_eq!(element.id, "element-desktop");
        assert_ne!(obsidian.id, element.id);
    }

    #[test]
    fn distinguishes_terminals_running_programs_and_custom_terminal_classes() {
        let resolver = AppIdentityResolver::new(recorded_desktop_index());

        // Idle terminal with bash -> stays `foot`
        let idle_foot = resolver.resolve(
            &WindowHint::from_class("foot"),
            Some(&ProcessInfo {
                comm: "foot".into(),
                terminal_foreground_child: Some(TerminalChild {
                    comm: "bash".into(),
                    cmdline: vec!["-bash".into()],
                }),
                ..ProcessInfo::default()
            }),
        );
        assert_eq!(idle_foot.id, "foot");

        // Terminal running `nvim` -> resolves to `nvim`, keeps `foot` as alias
        let foot_nvim = resolver.resolve(
            &WindowHint::from_class("foot"),
            Some(&ProcessInfo {
                comm: "foot".into(),
                terminal_foreground_child: Some(TerminalChild {
                    comm: "nvim".into(),
                    cmdline: vec!["nvim".into(), "README.md".into()],
                }),
                ..ProcessInfo::default()
            }),
        );
        assert_eq!(foot_nvim.id, "nvim");
        assert_eq!(foot_nvim.desktop_id.as_deref(), Some("nvim"));
        assert!(foot_nvim.matches_target("foot"));

        // XTerm running `htop` -> resolves to `htop`, same as foot running `htop`
        let xterm_htop = resolver.resolve(
            &WindowHint::from_class("XTerm"),
            Some(&ProcessInfo {
                comm: "xterm".into(),
                terminal_foreground_child: Some(TerminalChild {
                    comm: "htop".into(),
                    cmdline: vec!["htop".into()],
                }),
                ..ProcessInfo::default()
            }),
        );
        assert_eq!(xterm_htop.id, "htop");
        assert!(xterm_htop.matches_target("xterm"));
        assert!(xterm_htop.matches_target("XTerm"));

        // XTerm running `sleep 25` -> stays `xterm` (trivial wait utility)
        let xterm_sleep = resolver.resolve(
            &WindowHint::from_class("XTerm"),
            Some(&ProcessInfo {
                comm: "xterm".into(),
                terminal_foreground_child: Some(TerminalChild {
                    comm: "sleep".into(),
                    cmdline: vec!["sleep".into(), "25".into()],
                }),
                ..ProcessInfo::default()
            }),
        );
        assert_eq!(xterm_sleep.id, "xterm");

        // Custom throwaway app id (`foot -a killjoy-throwaway`) -> preserves custom id
        let custom = resolver.resolve(
            &WindowHint::from_class("killjoy-throwaway"),
            Some(&ProcessInfo {
                comm: "foot".into(),
                exe: Some("/usr/bin/foot".into()),
                terminal_foreground_child: Some(TerminalChild {
                    comm: "nvim".into(),
                    cmdline: vec!["nvim".into()],
                }),
                ..ProcessInfo::default()
            }),
        );
        assert_eq!(custom.id, "killjoy-throwaway");
        // Custom X11 `-class` on xterm (`instance="xterm", class="killjoy-throwaway-a"`)
        // must not be clobbered back to `xterm` via instance desktop lookup.
        let custom_xterm = resolver.resolve(
            &WindowHint {
                class: "killjoy-throwaway-a".into(),
                instance: Some("xterm".into()),
                ..WindowHint::default()
            },
            None,
        );
        assert_eq!(custom_xterm.id, "killjoy-throwaway-a");
    }

    #[test]
    fn parses_flatpak_info_and_proc_stat_tpgid() {
        let info = "[Application]\nname=org.signal.Signal\nruntime=runtime/org.freedesktop.Platform/x86_64/24.08\n";
        assert_eq!(
            parse_flatpak_info(info).as_deref(),
            Some("org.signal.Signal")
        );

        let stat = "1234 (my (weird) proc) S 1000 1234 1234 34816 5678 4194304 0 0";
        assert_eq!(parse_proc_stat_tpgid(stat), Some(5678));
    }
}
