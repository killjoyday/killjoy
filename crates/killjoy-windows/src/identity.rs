//! Which app a window belongs to.
//!
//! Windows has no single answer. A classic program is known by its
//! executable. A packaged (Store, MSIX) app has an Application User Model ID
//! such as `Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`, and many packaged
//! apps don't own their top-level window at all: it belongs to
//! `ApplicationFrameHost.exe`, which hosts the real app in a child window.
//! Going by the window's process would make every such app the same app.
//!
//! The Win32 code gathers what Windows says about a window into
//! [`WindowFacts`]; everything here works from those facts alone, so it can
//! be tested on recorded data.

use killjoy_platform::Foreground;
use serde::{Deserialize, Serialize};

/// The app id given to a window whose process can't be examined, such as one
/// belonging to a protected system process.
pub const UNKNOWN_APP: &str = "unknown";

/// What Windows reports about one top-level window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowFacts {
    /// The window class, such as `Notepad` or `ApplicationFrameWindow`.
    pub class: String,
    /// The window's title; empty if it has none.
    pub title: String,
    /// The process that owns the window. `None` if it couldn't be opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<ProcessFacts>,
    /// For a window owned by `ApplicationFrameHost.exe`: the process of the
    /// app it hosts, found through the first child window that belongs to
    /// another process. `None` for other windows, and while the hosted app
    /// is starting, suspended or minimised (its window is then not a child
    /// of the frame).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosted: Option<ProcessFacts>,
    /// For a window owned by `ApplicationFrameHost.exe`: the Application
    /// User Model ID the frame window itself carries as a property, which
    /// is the hosted app's and is there whatever state the app is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_aumid: Option<String>,
}

/// What Windows reports about a process.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessFacts {
    /// The process id; 0 when not known.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pid: u32,
    /// Full path of the executable.
    pub exe: String,
    /// The Application User Model ID, if the process runs as a packaged app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aumid: Option<String>,
}

/// Window classes of the desktop and the taskbar. When one of them has the
/// focus, no app is in front.
const SHELL_CLASSES: [&str; 4] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];

/// The class of the windows `ApplicationFrameHost.exe` makes for the apps it hosts.
/// Programs that draw parts of Windows itself: the Start menu, search, the
/// notification centre, the on-screen keyboard and the lock screen. A
/// lock-out leaves them alone, so the person can still reach what is allowed.
const SYSTEM_SURFACES: [&str; 7] = [
    "startmenuexperiencehost",
    "searchhost",
    "searchapp",
    "shellexperiencehost",
    "textinputhost",
    "lockapp",
    "logonui",
];

fn is_zero(pid: &u32) -> bool {
    *pid == 0
}

const FRAME_CLASS: &str = "ApplicationFrameWindow";
const FRAME_HOST: &str = "applicationframehost";

impl ProcessFacts {
    /// The executable's file name without `.exe`, in lower case: file names
    /// on Windows don't distinguish case, so `Notepad.exe` and `notepad.exe`
    /// are one app.
    pub fn exe_stem(&self) -> String {
        let file = self.exe.rsplit(['\\', '/']).next().unwrap_or(&self.exe);
        let lower = file.to_lowercase();
        lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
    }

    /// The Application User Model ID for a packaged app, otherwise the
    /// executable's name.
    fn app_id(&self) -> String {
        match self.aumid.as_deref().filter(|id| !id.is_empty()) {
            Some(aumid) => aumid.to_owned(),
            None => self.exe_stem(),
        }
    }
}

impl WindowFacts {
    /// Whether this is a window `ApplicationFrameHost.exe` made to host a packaged app.
    pub fn is_frame(&self) -> bool {
        self.class == FRAME_CLASS
            || self
                .process
                .as_ref()
                .is_some_and(|p| p.exe_stem() == FRAME_HOST)
    }

    /// Whether this is the desktop or the taskbar rather than an app.
    pub fn is_shell(&self) -> bool {
        SHELL_CLASSES.contains(&self.class.as_str())
    }

    /// The process of the app the window belongs to: the hosted app's for a
    /// window of `ApplicationFrameHost.exe` whose app is running, otherwise
    /// the window's own.
    pub fn app_process(&self) -> Option<&ProcessFacts> {
        match (&self.hosted, &self.process) {
            (Some(hosted), _) if self.is_frame() => Some(hosted),
            (_, process) => process.as_ref(),
        }
    }

    /// Whether this window is part of Windows itself rather than an app:
    /// the desktop, the taskbar, or one of [`SYSTEM_SURFACES`].
    pub fn is_system_surface(&self) -> bool {
        let program = self.app_process();
        self.is_shell() || program.is_some_and(|p| SYSTEM_SURFACES.contains(&p.exe_stem().as_str()))
    }

    /// The stable id of the app this window belongs to:
    ///
    /// - the hosted app's id for a window of `ApplicationFrameHost.exe`,
    ///   from the hosted process or else from the frame's own property
    ///   (`applicationframehost` only if Windows gives neither);
    /// - the Application User Model ID for a packaged app;
    /// - the executable's lower-case name without `.exe` for anything else;
    /// - [`UNKNOWN_APP`] when the process can't be examined.
    pub fn app_id(&self) -> String {
        if self.is_frame() {
            if let Some(hosted) = &self.hosted {
                return hosted.app_id();
            }
            if let Some(aumid) = self.frame_aumid.as_deref().filter(|id| !id.is_empty()) {
                return aumid.to_owned();
            }
        }
        match &self.process {
            Some(process) => process.app_id(),
            None => UNKNOWN_APP.to_owned(),
        }
    }

    /// What to report when this window is in front. `None` for the desktop
    /// and the taskbar.
    pub fn foreground(&self) -> Option<Foreground> {
        if self.is_shell() {
            return None;
        }
        Some(Foreground {
            app: self.app_id(),
            title: (!self.title.is_empty()).then(|| self.title.clone()),
            pid: self.app_process().map(|p| p.pid).filter(|&pid| pid != 0),
            ..Foreground::default()
        })
    }
}

/// A name for an app id that reads well in a notice: `Calculator` for
/// `Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`, the id itself otherwise.
pub fn display_name(app: &str) -> String {
    let Some((family, _)) = app.split_once('!') else {
        return app.to_owned();
    };
    // A package family name is `<publisher>.<name>_<publisher id>`.
    let name = family.split('_').next().unwrap_or(family);
    let last = name.rsplit('.').next().unwrap_or(name);
    let last = last.strip_prefix("Windows").unwrap_or(last);
    if last.is_empty() {
        app.to_owned()
    } else {
        last.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows recorded on Windows 11 23H2 with `killjoy-windows-probe windows`.
    const RECORDED: &str = include_str!("../testdata/windows-11-23h2.json");

    fn recorded() -> Vec<(String, WindowFacts)> {
        #[derive(Deserialize)]
        struct Entry {
            expect: String,
            facts: WindowFacts,
        }
        let entries: Vec<Entry> = serde_json::from_str(RECORDED).unwrap();
        entries.into_iter().map(|e| (e.expect, e.facts)).collect()
    }

    #[test]
    fn recorded_windows_resolve_to_their_apps() {
        let windows = recorded();
        assert!(windows.len() >= 5);
        for (expect, facts) in windows {
            let got = facts
                .foreground()
                .map(|f| f.app)
                .unwrap_or_else(|| "<none>".to_owned());
            assert_eq!(got, expect, "{facts:?}");
        }
    }

    #[test]
    fn a_hosted_app_is_not_the_frame_host() {
        let facts = WindowFacts {
            class: "ApplicationFrameWindow".into(),
            title: "Calculator".into(),
            process: Some(ProcessFacts {
                pid: 900,
                exe: r"C:\Windows\System32\ApplicationFrameHost.exe".into(),
                aumid: None,
            }),
            hosted: Some(ProcessFacts {
                pid: 4321,
                exe: r"C:\Program Files\WindowsApps\Microsoft.WindowsCalculator_11.2405.2.0_x64__8wekyb3d8bbwe\CalculatorApp.exe".into(),
                aumid: Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into()),
            }),
            frame_aumid: None,
        };
        assert_eq!(
            facts.app_id(),
            "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"
        );
        let fg = facts.foreground().unwrap();
        assert_eq!(fg.title.as_deref(), Some("Calculator"));
        // Its sound is matched against the hosted app's process, not the host's.
        assert_eq!(fg.pid, Some(4321));
    }

    #[test]
    fn a_frame_whose_app_is_still_starting_is_the_frame_host() {
        let facts = WindowFacts {
            class: "ApplicationFrameWindow".into(),
            title: String::new(),
            process: Some(ProcessFacts {
                pid: 0,
                exe: r"C:\Windows\System32\ApplicationFrameHost.exe".into(),
                aumid: None,
            }),
            hosted: None,
            frame_aumid: None,
        };
        assert_eq!(facts.app_id(), "applicationframehost");
        assert_eq!(facts.foreground().unwrap().title, None);
    }

    #[test]
    fn a_frame_in_the_background_goes_by_its_own_property() {
        let facts = WindowFacts {
            class: "ApplicationFrameWindow".into(),
            title: "Settings".into(),
            process: Some(ProcessFacts {
                pid: 0,
                exe: r"C:\Windows\System32\ApplicationFrameHost.exe".into(),
                aumid: None,
            }),
            hosted: None,
            frame_aumid: Some(
                "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"
                    .into(),
            ),
        };
        assert_eq!(
            facts.app_id(),
            "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"
        );
    }

    #[test]
    fn classic_programs_go_by_executable_name_in_lower_case() {
        let window = |exe: &str| WindowFacts {
            class: "X".into(),
            title: "t".into(),
            process: Some(ProcessFacts {
                pid: 0,
                exe: exe.into(),
                aumid: None,
            }),
            hosted: None,
            frame_aumid: None,
        };
        assert_eq!(
            window(r"C:\Program Files\Mozilla Firefox\firefox.exe").app_id(),
            "firefox"
        );
        assert_eq!(window(r"C:\Windows\NOTEPAD.EXE").app_id(), "notepad");
        assert_eq!(window(r"D:\tools\thing").app_id(), "thing");
        assert_eq!(
            window("C:/odd/Path.With.Dots.exe").app_id(),
            "path.with.dots"
        );
    }

    #[test]
    fn a_packaged_program_that_owns_its_window_goes_by_its_model_id() {
        let facts = WindowFacts {
            class: "Notepad".into(),
            title: "Untitled - Notepad".into(),
            process: Some(ProcessFacts {
                pid: 0,
                exe: r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_11.2410.21.0_x64__8wekyb3d8bbwe\Notepad\Notepad.exe".into(),
                aumid: Some("Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".into()),
            }),
            hosted: None,
            frame_aumid: None,
        };
        assert_eq!(facts.app_id(), "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App");
    }

    #[test]
    fn a_process_that_cannot_be_opened_is_unknown() {
        let facts = WindowFacts {
            class: "Whatever".into(),
            title: "Secret".into(),
            process: None,
            hosted: None,
            frame_aumid: None,
        };
        assert_eq!(facts.app_id(), UNKNOWN_APP);
    }

    #[test]
    fn the_desktop_and_taskbar_are_no_app() {
        for class in SHELL_CLASSES {
            let facts = WindowFacts {
                class: class.into(),
                title: "Program Manager".into(),
                process: Some(ProcessFacts {
                    pid: 0,
                    exe: r"C:\Windows\explorer.exe".into(),
                    aumid: None,
                }),
                hosted: None,
                frame_aumid: None,
            };
            assert_eq!(facts.foreground(), None);
        }
        // A File Explorer window is an app like any other.
        let folder = WindowFacts {
            class: "CabinetWClass".into(),
            title: "Documents".into(),
            process: Some(ProcessFacts {
                pid: 0,
                exe: r"C:\Windows\explorer.exe".into(),
                aumid: None,
            }),
            hosted: None,
            frame_aumid: None,
        };
        assert_eq!(folder.foreground().unwrap().app, "explorer");
    }

    #[test]
    fn parts_of_windows_itself_are_system_surfaces() {
        let window = |class: &str, exe: &str| WindowFacts {
            class: class.into(),
            title: String::new(),
            process: Some(ProcessFacts {
                pid: 0,
                exe: exe.into(),
                aumid: None,
            }),
            hosted: None,
            frame_aumid: None,
        };
        assert!(window("Shell_TrayWnd", r"C:\Windows\explorer.exe").is_system_surface());
        assert!(window(
            "Windows.UI.Core.CoreWindow",
            r"C:\Windows\SystemApps\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\StartMenuExperienceHost.exe"
        )
        .is_system_surface());
        // File Explorer and everything else are apps.
        assert!(!window("CabinetWClass", r"C:\Windows\explorer.exe").is_system_surface());
        assert!(!window("Notepad", r"C:\Windows\notepad.exe").is_system_surface());
    }

    #[test]
    fn display_names_read_well() {
        assert_eq!(
            display_name("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            "Calculator"
        );
        assert_eq!(
            display_name("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            "SpotifyMusic"
        );
        assert_eq!(display_name("firefox"), "firefox");
        assert_eq!(
            display_name("Microsoft.Windows_x!y"),
            "Microsoft.Windows_x!y"
        );
    }
}
