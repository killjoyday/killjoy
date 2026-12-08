//! Windows, processes, input and the display: thin safe wrappers.

use std::ffi::c_void;

use windows::core::{BOOL, BSTR, GUID, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, PROPERTYKEY, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetUserObjectInformationW, UOI_NAME,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowLongW,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, PostMessageW, ShowWindowAsync, GWL_EXSTYLE, SW_MINIMIZE, WM_CLOSE,
    WS_EX_TOOLWINDOW,
};

use crate::identity::{ProcessFacts, WindowFacts};

/// A window handle. Handles are plain numbers that any thread may use, so
/// this is `Send`, which the raw pointer inside `HWND` is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Hwnd(pub isize);

impl Hwnd {
    pub fn raw(self) -> HWND {
        HWND(self.0 as *mut c_void)
    }

    pub fn from_raw(hwnd: HWND) -> Option<Self> {
        (!hwnd.0.is_null()).then_some(Self(hwnd.0 as isize))
    }
}

/// The window with the keyboard focus, if any. Windows reports none for a
/// moment while the focus moves from one window to another.
pub fn foreground_window() -> Option<Hwnd> {
    // SAFETY: takes no arguments and returns a handle or null.
    Hwnd::from_raw(unsafe { GetForegroundWindow() })
}

fn window_title(hwnd: Hwnd) -> String {
    // SAFETY: both calls take a window handle, which may be stale (they then
    // return 0), and the second writes at most `buffer.len()` UTF-16 units
    // into the slice it is given.
    let buffer = unsafe {
        let length = GetWindowTextLengthW(hwnd.raw()).max(0) as usize;
        let mut buffer = vec![0u16; length + 1];
        let written = GetWindowTextW(hwnd.raw(), &mut buffer).max(0) as usize;
        buffer.truncate(written);
        buffer
    };
    String::from_utf16_lossy(&buffer)
}

fn window_class(hwnd: Hwnd) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: writes at most `buffer.len()` UTF-16 units into the slice.
    let written = unsafe { GetClassNameW(hwnd.raw(), &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..written])
}

/// The id of the process that owns a window; 0 if the window is gone.
pub fn window_process(hwnd: Hwnd) -> u32 {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid place for the one `u32` the call writes.
    unsafe { GetWindowThreadProcessId(hwnd.raw(), Some(&mut pid)) };
    pid
}

/// This process's id.
pub fn own_process() -> u32 {
    // SAFETY: takes no arguments and can't fail.
    unsafe { GetCurrentProcessId() }
}

/// A process handle that is closed when dropped.
struct Process(HANDLE);

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle came from `OpenProcess` and is closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The executable and, for a packaged app, the Application User Model ID of
/// a process. `None` if the process can't be opened even for this limited
/// query, which is the case for some protected system processes.
fn process_facts(pid: u32) -> Option<ProcessFacts> {
    // SAFETY: opening a process by id has no preconditions; failure is an error value.
    let process =
        Process(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);

    let mut path = vec![0u16; 2048];
    let mut length = path.len() as u32;
    // SAFETY: `path` has room for `length` UTF-16 units, and the call sets
    // `length` to the number it wrote.
    unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut length,
        )
    }
    .ok()?;
    let exe = String::from_utf16_lossy(&path[..length as usize]);

    // The longest id is 130 characters.
    let mut id = [0u16; 256];
    let mut id_length = id.len() as u32;
    // SAFETY: `id` has room for `id_length` UTF-16 units including the
    // terminating zero, which is what the call is told.
    let status = unsafe {
        GetApplicationUserModelId(process.0, &mut id_length, Some(PWSTR(id.as_mut_ptr())))
    };
    // Any error means the process isn't a packaged app.
    let aumid = (status.0 == 0 && id_length > 1)
        .then(|| String::from_utf16_lossy(&id[..id_length as usize - 1]));

    Some(ProcessFacts { pid, exe, aumid })
}

struct ChildSearch {
    host: u32,
    found: Option<u32>,
}

/// Called by `EnumChildWindows` for each child window. Stops at the first
/// one that belongs to a process other than the host.
unsafe extern "system" fn find_hosted_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the pointer `hosted_process` passed, which points
    // to a `ChildSearch` that outlives the enumeration and is not otherwise
    // touched while it runs.
    let search = unsafe { &mut *(lparam.0 as *mut ChildSearch) };
    let Some(child) = Hwnd::from_raw(hwnd) else {
        return true.into();
    };
    let pid = window_process(child);
    if pid != 0 && pid != search.host {
        search.found = Some(pid);
        return false.into();
    }
    true.into()
}

/// The process of the app that an `ApplicationFrameHost.exe` window hosts:
/// the owner of the first child window that isn't the host's own.
fn hosted_process(frame: Hwnd, host: u32) -> Option<ProcessFacts> {
    let mut search = ChildSearch { host, found: None };
    // SAFETY: the callback matches the signature Windows expects, and the
    // pointer it is handed stays valid for the whole (synchronous) call.
    let _ = unsafe {
        EnumChildWindows(
            Some(frame.raw()),
            Some(find_hosted_child),
            LPARAM(&mut search as *mut ChildSearch as isize),
        )
    };
    process_facts(search.found?)
}

/// The Application User Model ID a window carries as a property, if any.
/// The frame windows of `ApplicationFrameHost.exe` carry their hosted app's.
fn window_aumid(hwnd: Hwnd) -> Option<String> {
    /// `PKEY_AppUserModel_ID`.
    const APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };
    // SAFETY: the window handle may be stale (the call then fails), and
    // the key is a valid PROPERTYKEY for the length of the call. The store
    // and the value release themselves when dropped.
    let value = unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd.raw()).ok()?;
        store.GetValue(&APP_USER_MODEL_ID).ok()?
    };
    let id = BSTR::try_from(&value).ok()?.to_string();
    (!id.is_empty()).then_some(id)
}

/// Everything about a window that its app identity is worked out from.
pub fn window_facts(hwnd: Hwnd) -> WindowFacts {
    let pid = window_process(hwnd);
    let mut facts = WindowFacts {
        class: window_class(hwnd),
        title: window_title(hwnd),
        process: process_facts(pid),
        hosted: None,
        frame_aumid: None,
    };
    if facts.is_frame() {
        facts.hosted = hosted_process(hwnd, pid);
        if facts.hosted.is_none() {
            facts.frame_aumid = window_aumid(hwnd);
        }
    }
    facts
}

/// Called by `EnumWindows` for each top-level window.
unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the pointer `app_windows` passed, which points to
    // a `Vec<Hwnd>` that outlives the enumeration and is not otherwise
    // touched while it runs.
    let windows = unsafe { &mut *(lparam.0 as *mut Vec<Hwnd>) };
    windows.extend(Hwnd::from_raw(hwnd));
    true.into()
}

fn is_visible(hwnd: Hwnd) -> bool {
    // SAFETY: takes a window handle, which may be stale.
    unsafe { IsWindowVisible(hwnd.raw()) }.as_bool()
}

/// Whether the window manager is hiding a window that still counts as
/// visible: a suspended packaged app, or a window on another virtual desktop.
fn is_cloaked(hwnd: Hwnd) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the attribute is a `u32`, and that is the size passed.
    let result = unsafe {
        DwmGetWindowAttribute(
            hwnd.raw(),
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    result.is_ok() && cloaked != 0
}

fn is_tool_window(hwnd: Hwnd) -> bool {
    // SAFETY: takes a window handle, which may be stale.
    let style = unsafe { GetWindowLongW(hwnd.raw(), GWL_EXSTYLE) } as u32;
    style & WS_EX_TOOLWINDOW.0 != 0
}

/// The top-level windows a person could be using: visible, not hidden by
/// the window manager, not floating tool windows, and not this process's.
/// Minimised windows are included.
pub fn app_windows() -> Vec<Hwnd> {
    let mut windows: Vec<Hwnd> = Vec::new();
    // SAFETY: the callback matches the signature Windows expects, and the
    // pointer it is handed stays valid for the whole (synchronous) call.
    let _ = unsafe {
        EnumWindows(
            Some(collect_window),
            LPARAM(&mut windows as *mut Vec<Hwnd> as isize),
        )
    };
    let own = own_process();
    windows.retain(|&hwnd| {
        is_visible(hwnd)
            && !is_cloaked(hwnd)
            && !is_tool_window(hwnd)
            && window_process(hwnd) != own
    });
    windows
}

pub fn exists(hwnd: Hwnd) -> bool {
    // SAFETY: takes a window handle, which may be stale.
    unsafe { IsWindow(Some(hwnd.raw())) }.as_bool()
}

pub fn is_minimised(hwnd: Hwnd) -> bool {
    // SAFETY: takes a window handle, which may be stale.
    unsafe { IsIconic(hwnd.raw()) }.as_bool()
}

/// Asks a window to minimise, without waiting for it to answer.
pub fn minimise(hwnd: Hwnd) {
    // SAFETY: takes a window handle, which may be stale.
    let _ = unsafe { ShowWindowAsync(hwnd.raw(), SW_MINIMIZE) };
}

/// Asks a window to close, as clicking its close button does. The program
/// may refuse or ask a question first.
pub fn request_close(hwnd: Hwnd) -> bool {
    // SAFETY: posting a message with no pointers in it has no preconditions.
    unsafe { PostMessageW(Some(hwnd.raw()), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok()
}

/// Whether this process runs in the signed-in person's desktop: its window
/// station is `WinSta0`. Services and SSH sessions get another station,
/// from which no window can be seen.
pub fn is_interactive() -> bool {
    let mut name = [0u16; 64];
    let mut needed = 0u32;
    // SAFETY: the process's window station handle is valid for as long as
    // the process, and the call writes at most the given number of bytes
    // into `name`.
    let read = unsafe {
        GetProcessWindowStation().and_then(|station| {
            GetUserObjectInformationW(
                HANDLE(station.0),
                UOI_NAME,
                Some(name.as_mut_ptr().cast()),
                size_of_val(&name) as u32,
                Some(&mut needed),
            )
        })
    };
    if read.is_err() {
        return false;
    }
    let length = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    String::from_utf16_lossy(&name[..length]).eq_ignore_ascii_case("WinSta0")
}

/// Milliseconds since the last keyboard or mouse input in this session.
/// `None` if Windows won't say, which happens outside the desktop session.
pub fn idle_for_ms() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is a correctly sized structure for the call to fill.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return None;
    }
    // SAFETY: takes no arguments and can't fail.
    let now = unsafe { GetTickCount() };
    Some(crate::idle::idle_for_ms(now, info.dwTime))
}

/// Locks the workstation, as Win+L does.
pub fn lock_workstation() -> Result<(), String> {
    // SAFETY: takes no arguments.
    unsafe { LockWorkStation() }.map_err(|e| e.message())
}
