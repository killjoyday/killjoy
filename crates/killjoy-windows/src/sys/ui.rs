//! The thread that owns Killjoy's windows.
//!
//! Windows delivers what Killjoy needs to know as window messages: a hook for
//! "the foreground window changed", session notifications for lock and
//! unlock, a timer, and requests to stop. Messages go to the thread that
//! made the window, so one thread makes two windows and runs a message loop:
//!
//! - an invisible top-level window that receives all of the above;
//! - the notice, a small always-on-top window that is shown for a few
//!   seconds when Killjoy acts.
//!
//! The rest of the process talks to this thread through [`UiThread`], which
//! queues a [`Command`] and posts a message to wake the loop.
//!
//! The thread's state lives in a thread-local. The window procedure is
//! entered again by Windows in the middle of some calls made from this
//! thread (hiding a window sends that window messages), so it only ever
//! *tries* to borrow the state and otherwise falls back to the default
//! handling; none of the messages handled here arrive that way.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use killjoy_platform::{now_ms, Foreground, Observation, ObservationKind};
use tokio::sync::{mpsc, watch};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, DEFAULT_CHARSET,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_WORDBREAK, FW_NORMAL, FW_SEMIBOLD,
    HDC, HFONT, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Magnification::{
    MagGetFullscreenColorEffect, MagInitialize, MagSetFullscreenColorEffect, MAGCOLOREFFECT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect,
    GetMessageW, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW, SetTimer,
    SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage,
    EVENT_SYSTEM_FOREGROUND, HWND_TOPMOST, IDC_ARROW, MSG, SC_MONITORPOWER, SPI_GETWORKAREA,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WINDOW_EX_STYLE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_CLOSE, WM_DESTROY, WM_ENDSESSION,
    WM_LBUTTONUP, WM_PAINT, WM_PRINTCLIENT, WM_SYSCOMMAND, WM_TIMER, WM_WTSSESSION_CHANGE,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPED, WS_POPUP,
    WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};

use super::audio;
use super::win::{self, Hwnd};
use crate::idle::{IdleChange, IdleTracker};
use crate::notice::{NoticeText, NOTICE_DURATION, NOTICE_INTERVAL};

const MAIN_CLASS: PCWSTR = w!("KilljoyPlatformWindow");
const NOTICE_CLASS: PCWSTR = w!("KilljoyNoticeWindow");
/// The title of the main window of a running service, by which
/// [`ask_service_to_stop`] finds it.
const SERVICE_TITLE: PCWSTR = w!("Killjoy service");

/// Posted to the main window to say there are commands to take.
const WM_WAKE: u32 = WM_APP + 1;
const TICK_TIMER: usize = 1;
const NOTICE_TIMER: usize = 2;
/// How often the foreground window and the idle time are polled, and how
/// often a lock-out puts windows away. The foreground hook reports changes
/// at once; the poll catches title changes and anything the hook missed.
const TICK_MS: u32 = 500;

const NOTICE_WIDTH: i32 = 420;
const NOTICE_HEIGHT: i32 = 124;
const NOTICE_MARGIN: i32 = 16;

/// The colour matrix that leaves colours as they are.
const IDENTITY: [f32; 25] = [
    1.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, 1.0,
];

/// The colour matrix that replaces each colour with its brightness.
const GREY: [f32; 25] = [
    0.299, 0.299, 0.299, 0.0, 0.0, //
    0.587, 0.587, 0.587, 0.0, 0.0, //
    0.114, 0.114, 0.114, 0.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, 1.0,
];

/// A lock-out in force: which apps are left alone, and what to tell the person.
#[derive(Debug, Clone)]
pub struct LockOut {
    pub allow: Vec<String>,
    pub notice: NoticeText,
}

/// What the rest of the process asks the UI thread to do.
pub enum Command {
    /// Start reporting observations to `tx` until `stop` turns true or the
    /// receiver goes away. Replaces any earlier observer.
    Observe {
        tx: mpsc::Sender<Observation>,
        stop: watch::Receiver<bool>,
        idle_timeout_ms: u32,
    },
    /// Show the notice window.
    Notice(NoticeText),
    /// Start (or replace) a lock-out, or end it with `None`.
    LockOut(Option<LockOut>),
    /// Turn the grey screen on or off and report whether Windows accepted it.
    Grayscale(bool, std_mpsc::Sender<bool>),
    Quit,
}

/// A handle to the UI thread. Dropping it stops the thread.
pub struct UiThread {
    main: Hwnd,
    commands: std_mpsc::Sender<Command>,
    shutdown: watch::Receiver<bool>,
    magnification: bool,
}

impl UiThread {
    /// Starts the thread and waits until its windows exist.
    pub fn spawn() -> Result<Self, String> {
        let (commands, receiver) = std_mpsc::channel();
        let (shutdown_tx, shutdown) = watch::channel(false);
        let (ready_tx, ready_rx) = std_mpsc::channel();
        std::thread::Builder::new()
            .name("killjoy-ui".into())
            .spawn(move || run(receiver, shutdown_tx, ready_tx))
            .map_err(|e| format!("starting the UI thread: {e}"))?;
        let (main, magnification) = ready_rx
            .recv()
            .map_err(|_| "the UI thread stopped while starting".to_owned())??;
        Ok(Self {
            main,
            commands,
            shutdown,
            magnification,
        })
    }

    /// Whether the Magnification API started, which grayscale needs.
    pub fn magnification(&self) -> bool {
        self.magnification
    }

    /// Queues a command. False if the thread has gone.
    pub fn send(&self, command: Command) -> bool {
        self.commands.send(command).is_ok() && self.post(WM_WAKE, 0, 0)
    }

    /// Turns true when Windows asks this process to stop: its main window
    /// was asked to close (which is what `taskkill` without `/F` and
    /// [`ask_service_to_stop`] do) or the session is ending.
    pub fn shutdown_requested(&self) -> watch::Receiver<bool> {
        self.shutdown.clone()
    }

    /// Turns the displays off, or back on. This is the message a window
    /// gets when the system wants the monitor power changed; sending it to
    /// our own window makes the default handling carry it out.
    pub fn screen_power(&self, off: bool) -> bool {
        /// `lparam` values of `SC_MONITORPOWER`.
        const POWER_OFF: isize = 2;
        const POWER_ON: isize = -1;
        self.post(
            WM_SYSCOMMAND,
            SC_MONITORPOWER as usize,
            if off { POWER_OFF } else { POWER_ON },
        )
    }

    /// Names the main window so [`ask_service_to_stop`] can find this process.
    pub fn mark_as_service(&self) {
        // SAFETY: the title is a static string, and the window belongs to
        // this process.
        let _ = unsafe { SetWindowTextW(self.main.raw(), SERVICE_TITLE) };
    }

    fn post(&self, message: u32, wparam: usize, lparam: isize) -> bool {
        // SAFETY: posting a message with no pointers in it has no preconditions.
        unsafe {
            PostMessageW(
                Some(self.main.raw()),
                message,
                WPARAM(wparam),
                LPARAM(lparam),
            )
        }
        .is_ok()
    }
}

impl Drop for UiThread {
    fn drop(&mut self) {
        self.send(Command::Quit);
    }
}

/// Asks a running `killjoy-windows-service` in this desktop session to stop
/// cleanly, by asking its main window to close. False if none was found.
pub fn ask_service_to_stop() -> bool {
    // SAFETY: both strings are static, and posting a message with no
    // pointers in it has no preconditions.
    unsafe {
        match FindWindowW(MAIN_CLASS, SERVICE_TITLE) {
            Ok(hwnd) if !hwnd.0.is_null() => {
                PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok()
            }
            _ => false,
        }
    }
}

/// An observer being fed.
struct Observing {
    tx: mpsc::Sender<Observation>,
    stop: watch::Receiver<bool>,
    idle: IdleTracker,
    /// What was last reported in front. `None` before the first report.
    last: Option<Option<Foreground>>,
    /// Polls in a row that found no foreground window. Windows reports none
    /// for an instant whenever the focus moves, so one such poll means nothing.
    no_window_polls: u32,
    /// Observations the channel had no room for yet.
    waiting: VecDeque<Observation>,
    /// The latest audio sessions, for whether the app in front plays sound.
    sound: audio::Latest,
}

impl Observing {
    fn report(&mut self, kind: ObservationKind) {
        self.waiting.push_back(Observation::new(now_ms(), kind));
    }

    /// Looks at the foreground window and reports it if it changed.
    /// `polled` is false when called from the foreground hook.
    fn check_foreground(&mut self, polled: bool) {
        let mut now = match win::foreground_window() {
            Some(hwnd) => {
                self.no_window_polls = 0;
                win::window_facts(hwnd).foreground()
            }
            None => {
                if polled {
                    self.no_window_polls += 1;
                }
                if self.no_window_polls < 2 {
                    return;
                }
                None
            }
        };
        if let Some(front) = now.as_mut() {
            front.audible = self
                .sound
                .lock()
                .ok()
                .and_then(|sessions| sessions.as_ref().map(|s| s.front_is_playing(front)))
                .unwrap_or(false);
        }
        // A change of sound alone is reported too: the poll finds it.
        if self.last.as_ref() != Some(&now) {
            self.last = Some(now.clone());
            self.report(ObservationKind::Foreground(now));
        }
    }

    fn check_idle(&mut self) {
        let Some(idle_for) = win::idle_for_ms() else {
            return;
        };
        match self.idle.sample(idle_for) {
            Some(IdleChange::Idle) => self.report(ObservationKind::Idle),
            Some(IdleChange::Active) => self.report(ObservationKind::Active),
            None => {}
        }
    }

    /// Sends what is waiting. False when the observer has gone.
    fn flush(&mut self) -> bool {
        if *self.stop.borrow() {
            return false;
        }
        while let Some(observation) = self.waiting.pop_front() {
            match self.tx.try_send(observation) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(observation)) => {
                    self.waiting.push_front(observation);
                    break;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => return false,
            }
        }
        true
    }
}

/// The UI thread's state.
struct Ui {
    main: Hwnd,
    notice: Hwnd,
    commands: std_mpsc::Receiver<Command>,
    shutdown: watch::Sender<bool>,
    observing: Option<Observing>,
    lock_out: Option<LockOut>,
    /// When the lock-out notice was last shown.
    lock_out_noticed: Option<Instant>,
    /// What the notice window says.
    notice_text: NoticeText,
    heading_font: HFONT,
    body_font: HFONT,
    magnification: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    /// The main window, readable while `UI` is borrowed.
    static MAIN: Cell<isize> = const { Cell::new(0) };
}

/// Runs `f` on the thread's state, unless it is already in use further up
/// the stack (see the module comment) or the thread is shutting down.
fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|ui| ui.try_borrow_mut().ok()?.as_mut().map(f))
}

impl Ui {
    fn take_commands(&mut self) {
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Observe {
                    tx,
                    stop,
                    idle_timeout_ms,
                } => {
                    let mut observing = Observing {
                        tx,
                        stop,
                        idle: IdleTracker::new(idle_timeout_ms),
                        last: None,
                        no_window_polls: 0,
                        waiting: VecDeque::new(),
                        sound: audio::spawn(),
                    };
                    observing.check_foreground(true);
                    observing.flush();
                    self.observing = Some(observing);
                }
                Command::Notice(text) => self.show_notice(text),
                Command::LockOut(lock_out) => {
                    self.lock_out = lock_out;
                    self.lock_out_noticed = None;
                    self.sweep();
                }
                Command::Grayscale(on, reply) => {
                    let _ = reply.send(self.magnification && set_colour_effect(on));
                }
                Command::Quit => {
                    // SAFETY: the window belongs to this thread. Its
                    // WM_DESTROY handler ends the message loop.
                    let _ = unsafe { DestroyWindow(self.main.raw()) };
                }
            }
        }
    }

    fn tick(&mut self) {
        if let Some(observing) = &mut self.observing {
            observing.check_foreground(true);
            observing.check_idle();
            if !observing.flush() {
                self.observing = None;
            }
        }
        self.sweep();
    }

    fn foreground_changed(&mut self) {
        if let Some(observing) = &mut self.observing {
            observing.check_foreground(false);
            if !observing.flush() {
                self.observing = None;
            }
        }
    }

    fn session_changed(&mut self, locked: bool) {
        if let Some(observing) = &mut self.observing {
            observing.report(if locked {
                ObservationKind::Locked
            } else {
                ObservationKind::Unlocked
            });
            if !observing.flush() {
                self.observing = None;
            }
        }
    }

    /// While a lock-out is in force, minimises every window that isn't
    /// allowed, and says why when it had to.
    fn sweep(&mut self) {
        let Some(lock_out) = &self.lock_out else {
            return;
        };
        let mut put_away = 0;
        for hwnd in win::app_windows() {
            if win::is_minimised(hwnd) {
                continue;
            }
            let facts = win::window_facts(hwnd);
            if facts.is_system_surface() || lock_out.allow.contains(&facts.app_id()) {
                continue;
            }
            win::minimise(hwnd);
            put_away += 1;
        }
        let quiet = self
            .lock_out_noticed
            .is_some_and(|at| at.elapsed() < NOTICE_INTERVAL);
        if put_away > 0 && !quiet {
            self.lock_out_noticed = Some(Instant::now());
            let text = lock_out.notice.clone();
            self.show_notice(text);
        }
    }

    /// Shows the notice at the bottom right of the work area, above every
    /// other window and without taking the focus, for [`NOTICE_DURATION`].
    fn show_notice(&mut self, text: NoticeText) {
        self.notice_text = text;
        let mut area = RECT::default();
        // SAFETY: `area` is the `RECT` this query fills. The window calls
        // act on this thread's own window; the timer has no callback, so it
        // arrives as a WM_TIMER message.
        unsafe {
            if SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut area as *mut RECT).cast::<c_void>()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_err()
            {
                area = RECT {
                    left: 0,
                    top: 0,
                    right: 1024,
                    bottom: 768,
                };
            }
            let _ = SetWindowPos(
                self.notice.raw(),
                Some(HWND_TOPMOST),
                area.right - NOTICE_WIDTH - NOTICE_MARGIN,
                area.bottom - NOTICE_HEIGHT - NOTICE_MARGIN,
                NOTICE_WIDTH,
                NOTICE_HEIGHT,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(Some(self.notice.raw()), None, true);
            SetTimer(
                Some(self.notice.raw()),
                NOTICE_TIMER,
                duration_ms(NOTICE_DURATION),
                None,
            );
        }
    }

    fn hide_notice(&mut self) {
        // SAFETY: both calls act on this thread's own window.
        unsafe {
            let _ = KillTimer(Some(self.notice.raw()), NOTICE_TIMER);
            let _ = ShowWindow(self.notice.raw(), SW_HIDE);
        }
    }

    /// Paints the notice for WM_PAINT.
    fn paint_notice(&self) {
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: called for WM_PAINT on this thread's own window;
        // `BeginPaint` and `EndPaint` are paired around the drawing.
        unsafe {
            let dc = BeginPaint(self.notice.raw(), &mut paint);
            self.draw_notice(dc);
            let _ = EndPaint(self.notice.raw(), &paint);
        }
    }

    /// Draws the notice into `dc`: the window's own while painting, or one
    /// handed over by a program capturing the window (WM_PRINTCLIENT).
    fn draw_notice(&self, dc: HDC) {
        let mut heading: Vec<u16> = self.notice_text.heading.encode_utf16().collect();
        let mut body: Vec<u16> = self.notice_text.body.encode_utf16().collect();
        let mut client = RECT::default();
        // SAFETY: `dc` is a device context valid for the message being
        // handled. Every pointer is to a local that outlives the call it
        // is passed to, the brushes made here are deleted here, and the
        // font selected into the context is swapped back out.
        unsafe {
            let _ = GetClientRect(self.notice.raw(), &mut client);

            let background = CreateSolidBrush(rgb(32, 34, 40));
            FillRect(dc, &client, background);
            let _ = DeleteObject(background.into());
            let stripe = CreateSolidBrush(rgb(214, 96, 64));
            let stripe_area = RECT { right: 6, ..client };
            FillRect(dc, &stripe_area, stripe);
            let _ = DeleteObject(stripe.into());

            SetBkMode(dc, TRANSPARENT);
            let previous = SelectObject(dc, self.heading_font.into());
            SetTextColor(dc, rgb(255, 255, 255));
            let mut heading_area = RECT {
                left: 22,
                top: 16,
                right: client.right - 16,
                bottom: 46,
            };
            if !heading.is_empty() {
                DrawTextW(
                    dc,
                    &mut heading,
                    &mut heading_area,
                    DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
            SelectObject(dc, self.body_font.into());
            SetTextColor(dc, rgb(206, 210, 218));
            let mut body_area = RECT {
                left: 22,
                top: 50,
                right: client.right - 16,
                bottom: client.bottom - 12,
            };
            if !body.is_empty() {
                DrawTextW(
                    dc,
                    &mut body,
                    &mut body_area,
                    DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
            SelectObject(dc, previous);
        }
    }
}

fn duration_ms(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(u32::from(red) | u32::from(green) << 8 | u32::from(blue) << 16)
}

/// Applies the grey or the normal colour matrix to the whole screen and
/// checks that Windows took it. The effect belongs to this process: Windows
/// drops it when the process ends, and nothing is written to the person's
/// settings.
fn set_colour_effect(grey: bool) -> bool {
    let wanted = MAGCOLOREFFECT {
        transform: if grey { GREY } else { IDENTITY },
    };
    let mut got = MAGCOLOREFFECT::default();
    // SAFETY: both pointers are to correctly typed locals, and the API was
    // started on this thread by `run`.
    let applied = unsafe {
        MagSetFullscreenColorEffect(&wanted).as_bool()
            && MagGetFullscreenColorEffect(&mut got).as_bool()
    };
    applied
        && got
            .transform
            .iter()
            .zip(wanted.transform)
            .all(|(a, b)| (a - b).abs() < 0.01)
}

/// The window procedure of both windows.
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match handle_message(hwnd, message, wparam) {
        Some(result) => result,
        // SAFETY: passes on exactly the arguments Windows gave us.
        None => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// Handles a message, or returns `None` to leave it to Windows.
fn handle_message(hwnd: HWND, message: u32, wparam: WPARAM) -> Option<LRESULT> {
    let is_main = MAIN.get() == hwnd.0 as isize;
    match message {
        WM_DESTROY if is_main => {
            // SAFETY: ends this thread's message loop; no preconditions.
            unsafe { PostQuitMessage(0) };
            Some(LRESULT(0))
        }
        // Asked to close: that is a request to stop the whole process
        // cleanly, which is the owner's to carry out. The window stays.
        WM_CLOSE if is_main => with_ui(|ui| {
            ui.shutdown.send_replace(true);
            LRESULT(0)
        }),
        WM_ENDSESSION if is_main && wparam.0 != 0 => with_ui(|ui| {
            ui.shutdown.send_replace(true);
            LRESULT(0)
        }),
        WM_WAKE if is_main => with_ui(|ui| {
            ui.take_commands();
            LRESULT(0)
        }),
        WM_TIMER if is_main && wparam.0 == TICK_TIMER => with_ui(|ui| {
            ui.tick();
            LRESULT(0)
        }),
        WM_WTSSESSION_CHANGE if is_main => {
            let locked = match wparam.0 as u32 {
                WTS_SESSION_LOCK => true,
                WTS_SESSION_UNLOCK => false,
                _ => return None,
            };
            with_ui(|ui| {
                ui.session_changed(locked);
                LRESULT(0)
            })
        }
        WM_PAINT if !is_main => with_ui(|ui| {
            ui.paint_notice();
            LRESULT(0)
        }),
        // A screenshot tool asking the window to draw itself.
        WM_PRINTCLIENT if !is_main => with_ui(|ui| {
            ui.draw_notice(HDC(wparam.0 as *mut c_void));
            LRESULT(0)
        }),
        WM_TIMER | WM_LBUTTONUP | WM_CLOSE if !is_main => with_ui(|ui| {
            ui.hide_notice();
            LRESULT(0)
        }),
        _ => None,
    }
}

/// Called by Windows, on this thread's message loop, when the foreground
/// window changes.
unsafe extern "system" fn foreground_hook(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    with_ui(Ui::foreground_changed);
}

fn font(height: i32, weight: i32) -> HFONT {
    // SAFETY: every argument is a plain value or a static string.
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            Default::default(),
            Default::default(),
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        )
    }
}

/// Makes the two windows. Runs on the UI thread.
fn create_windows() -> Result<(Hwnd, Hwnd), String> {
    // SAFETY: the class structures point at static strings and at
    // `window_proc`, which has the signature Windows expects; the windows
    // are created on the thread that will run their message loop.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| e.message())?;
        for class in [MAIN_CLASS, NOTICE_CLASS] {
            let registered = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            });
            if registered == 0 {
                return Err("registering a window class failed".to_owned());
            }
        }
        // A real top-level window, never shown: session notifications and
        // requests to close don't reach message-only windows.
        let main = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            MAIN_CLASS,
            w!("Killjoy"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|e| e.message())?;
        // Above everything, absent from the taskbar and Alt+Tab, and never
        // given the focus, so it can't get in the way of typing.
        let notice = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            NOTICE_CLASS,
            w!("Killjoy notice"),
            WS_POPUP,
            0,
            0,
            NOTICE_WIDTH,
            NOTICE_HEIGHT,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|e| e.message())?;
        match (Hwnd::from_raw(main), Hwnd::from_raw(notice)) {
            (Some(main), Some(notice)) => Ok((main, notice)),
            _ => Err("creating a window failed".to_owned()),
        }
    }
}

/// The body of the UI thread.
fn run(
    commands: std_mpsc::Receiver<Command>,
    shutdown: watch::Sender<bool>,
    ready: std_mpsc::Sender<Result<(Hwnd, bool), String>>,
) {
    let (main, notice) = match create_windows() {
        Ok(windows) => windows,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    MAIN.set(main.0);

    // SAFETY: `main` is this thread's window, the hook procedure has the
    // signature Windows expects and is called on this thread's message loop
    // (WINEVENT_OUTOFCONTEXT), and the timer has no callback. Each of these
    // may fail; none of the failures is fatal: without session
    // notifications lock and unlock aren't reported, and without the hook
    // the timer still polls the foreground window.
    let (hook, magnification) = unsafe {
        let _ = WTSRegisterSessionNotification(main.raw(), NOTIFY_FOR_THIS_SESSION);
        let hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(foreground_hook),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        SetTimer(Some(main.raw()), TICK_TIMER, TICK_MS, None);
        (hook, MagInitialize().as_bool())
    };

    UI.with(|ui| {
        *ui.borrow_mut() = Some(Ui {
            main,
            notice,
            commands,
            shutdown,
            observing: None,
            lock_out: None,
            lock_out_noticed: None,
            notice_text: NoticeText {
                heading: String::new(),
                body: String::new(),
            },
            heading_font: font(22, FW_SEMIBOLD.0 as i32),
            body_font: font(18, FW_NORMAL.0 as i32),
            magnification,
        });
    });
    let _ = ready.send(Ok((main, magnification)));

    let mut message = MSG::default();
    // SAFETY: the standard message loop: `message` is a valid `MSG` for
    // `GetMessageW` to fill, and is passed on unchanged.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    // Dropping the state closes the observation channel. A grey screen
    // ends with the process; the lock-out ends with this thread.
    let state = UI.with(|ui| ui.borrow_mut().take());
    // SAFETY: undoes what was set up above, on the same thread; the
    // objects are this thread's own and are not used again.
    unsafe {
        if !hook.is_invalid() {
            let _ = UnhookWinEvent(hook);
        }
        let _ = WTSUnRegisterSessionNotification(main.raw());
        let _ = DestroyWindow(notice.raw());
        if let Some(state) = state {
            let _ = DeleteObject(state.heading_font.into());
            let _ = DeleteObject(state.body_font.into());
        }
    }
}
