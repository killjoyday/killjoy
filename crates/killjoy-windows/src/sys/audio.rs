//! WASAPI audio sessions and the process tree, for [`crate::sound`].
//!
//! A thread of its own lists the audio sessions of every active output
//! device once a second and keeps the latest [`Sessions`] where the UI
//! thread reads it when it reports the foreground. COM is initialised for
//! that thread only, so the UI thread's own COM state is left alone.
//! Polling is the simple way: being told of new sessions and of state
//! changes needs COM callback objects for every session, and a second's
//! delay is well inside the tracker's 30-second hold.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, HANDLE, S_OK};
use windows::Win32::Media::Audio::{
    eRender, AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2,
    IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

use crate::sound::{Session, SessionState, Sessions};

const POLL: Duration = Duration::from_secs(1);

/// The latest snapshot of audio sessions; `None` until the first one, or
/// while the sessions can't be listed (no audio service), which means
/// nothing is known to be playing.
pub type Latest = Arc<Mutex<Option<Sessions>>>;

/// Starts the polling thread. It ends when `latest` is the last reference
/// to the snapshot left, that is, when the observer that read it is gone.
pub fn spawn() -> Latest {
    let latest: Latest = Arc::new(Mutex::new(None));
    let shared = latest.clone();
    // If the thread can't start, the snapshot stays `None`: no sound known.
    let _ = std::thread::Builder::new()
        .name("killjoy-audio".into())
        .spawn(move || poll(&shared));
    latest
}

fn poll(latest: &Latest) {
    // SAFETY: initialises COM for this thread, which is ours alone; the
    // matching `CoUninitialize` below runs on the same thread.
    let initialised = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    while Arc::strong_count(latest) > 1 {
        let snapshot = list_sessions()
            .ok()
            .map(|sessions| Sessions::new(&sessions, parents));
        if let Ok(mut slot) = latest.lock() {
            *slot = snapshot;
        }
        std::thread::sleep(POLL);
    }
    if initialised {
        // SAFETY: balances the successful `CoInitializeEx` above, on the
        // same thread, after every COM object made here has been dropped.
        unsafe { CoUninitialize() };
    }
}

/// The audio sessions of every active output device.
fn list_sessions() -> windows::core::Result<Vec<Session>> {
    let mut out = Vec::new();
    // SAFETY: COM is initialised on this thread (or the call fails with an
    // error value); every interface returned releases itself when dropped,
    // and indices passed stay below the counts Windows reported.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for d in 0..devices.GetCount()? {
            let Ok(device) = devices.Item(d) else {
                continue;
            };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let sessions = manager.GetSessionEnumerator()?;
            for i in 0..sessions.GetCount()? {
                let Ok(control) = sessions.GetSession(i) else {
                    continue;
                };
                let Ok(control) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                let state = match control.GetState() {
                    Ok(s) if s == AudioSessionStateActive => SessionState::Active,
                    Ok(s) if s == AudioSessionStateExpired => SessionState::Expired,
                    Ok(_) => SessionState::Inactive,
                    Err(_) => continue,
                };
                out.push(Session {
                    pid: control.GetProcessId().unwrap_or(0),
                    state,
                    // `S_OK` means it is the system sounds session; `S_FALSE` that it isn't.
                    system: control.IsSystemSoundsSession() == S_OK,
                });
            }
        }
    }
    Ok(out)
}

/// A handle that is closed when dropped.
struct Snapshot(HANDLE);

impl Drop for Snapshot {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CreateToolhelp32Snapshot` and is closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Every process's parent. Windows keeps a process's parent id after the
/// parent exits, and ids are reused, so an entry can name an unrelated
/// newer process; that can only make a stream match a window it doesn't
/// belong to, which counts more, not less.
fn parents() -> HashMap<u32, u32> {
    let mut out = HashMap::new();
    // SAFETY: the snapshot handle is closed by `Snapshot`; `entry` is a
    // valid PROCESSENTRY32W with `dwSize` set, as both calls require.
    unsafe {
        let Ok(handle) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let snapshot = Snapshot(handle);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot.0, &mut entry).is_ok();
        while more {
            out.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(snapshot.0, &mut entry).is_ok();
        }
    }
    out
}
