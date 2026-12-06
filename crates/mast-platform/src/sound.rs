//! Whether the app in front is playing sound.
//!
//! Idle time counts toward a limit only while what is in front plays sound
//! (`docs/engine.md`, "Usage from observation"), so a film keeps counting
//! when nobody touches the keyboard. A platform lists the streams of sound
//! that apps are sending to its sound server (PulseAudio or PipeWire on
//! Linux, WASAPI audio sessions on Windows) as [`SoundStream`] values, and
//! [`front_is_playing`] decides whether one of them belongs to the window in
//! front. The decision is here so that every platform makes it the same way.
//!
//! The rules:
//!
//! - Only a stream that is running counts. A stream an app has paused
//!   (corked, in PulseAudio's words; an inactive session on Windows) is not
//!   playing. A stream at zero volume or muted does count: the question is
//!   whether something is playing, not whether it is loud, and muting a
//!   film doesn't make watching it something else.
//! - When both the window and the stream name a process, the stream belongs
//!   to the window if its process is the window's process or a descendant of
//!   it. Players and browsers play sound from helper processes (Chromium's
//!   audio service, Firefox's and Electron's child processes), and a program
//!   in a terminal is a descendant of the terminal.
//! - When either side has no process the platform can vouch for (a Wayland
//!   compositor that doesn't say which process owns a window, or a stream
//!   from a Flatpak sandbox, whose process ids are the sandbox's own), the
//!   stream belongs to the window if both name the same app id.
//! - A stream that matches nothing is ignored: sound from an app that isn't
//!   in front doesn't make idle time count.
//!
//! A browser is the exception the node handles: the browser extension's own
//! report of whether the tab in front is audible overrides this one while the
//! extension is reporting (`docs/node.md`, "Sound"), so a browser playing music
//! in a background tab doesn't make every site in front count as playing.

use serde::{Deserialize, Serialize};

use crate::Foreground;

/// How far up the process tree [`front_is_playing`] looks before giving up.
/// Real chains are a handful of processes deep; this only stops a loop.
const MAX_DEPTH: usize = 64;

/// One stream of sound an app is sending to the sound server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundStream {
    /// The process that opened the stream, in this system's process ids.
    /// `None` when the platform can't vouch for it, such as a stream from a
    /// sandbox that reports its own process ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// The app the stream belongs to, in the same form as
    /// [`Foreground::app`], when the platform can tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// The stream is running, not paused.
    pub playing: bool,
}

/// Whether one of `streams` is playing and belongs to the window in `front`.
/// `parent` gives a process's parent, or `None` when it has none or is gone.
pub fn front_is_playing(
    front: &Foreground,
    streams: &[SoundStream],
    parent: impl Fn(u32) -> Option<u32>,
) -> bool {
    streams
        .iter()
        .filter(|stream| stream.playing)
        .any(|stream| belongs_to(front, stream, &parent))
}

fn belongs_to(
    front: &Foreground,
    stream: &SoundStream,
    parent: &impl Fn(u32) -> Option<u32>,
) -> bool {
    match (front.pid, stream.pid) {
        (Some(window), Some(process)) => descends_from(process, window, parent),
        _ => stream
            .app
            .as_deref()
            .is_some_and(|app| !app.is_empty() && app.eq_ignore_ascii_case(&front.app)),
    }
}

/// `process` is `ancestor` or one of its descendants.
fn descends_from(process: u32, ancestor: u32, parent: &impl Fn(u32) -> Option<u32>) -> bool {
    // Process 0 and 1 (the kernel and init) are everyone's ancestors.
    if ancestor <= 1 {
        return false;
    }
    let mut current = process;
    for _ in 0..MAX_DEPTH {
        if current == ancestor {
            return true;
        }
        match parent(current) {
            Some(next) if next > 1 && next != current => current = next,
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn front(app: &str, pid: Option<u32>) -> Foreground {
        Foreground {
            app: app.into(),
            pid,
            ..Foreground::default()
        }
    }

    fn stream(pid: Option<u32>, app: Option<&str>, playing: bool) -> SoundStream {
        SoundStream {
            pid,
            app: app.map(str::to_owned),
            playing,
        }
    }

    /// systemd (1) → terminal (100) → shell (101) → mpv (102);
    /// systemd → firefox (200) → its audio child (201);
    /// systemd → music player (300).
    fn tree() -> impl Fn(u32) -> Option<u32> {
        let parents: HashMap<u32, u32> = [
            (100, 1),
            (101, 100),
            (102, 101),
            (200, 1),
            (201, 200),
            (300, 1),
        ]
        .into_iter()
        .collect();
        move |pid| parents.get(&pid).copied()
    }

    #[test]
    fn a_stream_from_the_window_process_or_a_child_counts() {
        let firefox = front("firefox", Some(200));
        assert!(front_is_playing(
            &firefox,
            &[stream(Some(200), None, true)],
            tree()
        ));
        assert!(front_is_playing(
            &firefox,
            &[stream(Some(201), None, true)],
            tree()
        ));
        // A program in a terminal plays through the terminal's window.
        assert!(front_is_playing(
            &front("foot", Some(100)),
            &[stream(Some(102), None, true)],
            tree()
        ));
    }

    #[test]
    fn a_stream_from_another_app_does_not_count() {
        let firefox = front("firefox", Some(200));
        assert!(!front_is_playing(
            &firefox,
            &[stream(Some(300), Some("org.example.Music"), true)],
            tree()
        ));
        // Nor does the window's parent playing: only descendants count.
        assert!(!front_is_playing(
            &front("mpv", Some(102)),
            &[stream(Some(100), None, true)],
            tree()
        ));
    }

    #[test]
    fn a_paused_stream_does_not_count() {
        assert!(!front_is_playing(
            &front("mpv", Some(102)),
            &[stream(Some(102), None, false)],
            tree()
        ));
        assert!(front_is_playing(
            &front("mpv", Some(102)),
            &[
                stream(Some(102), None, false),
                stream(Some(102), None, true)
            ],
            tree()
        ));
    }

    #[test]
    fn with_no_process_on_either_side_the_app_id_decides() {
        // A compositor that doesn't name the window's process.
        assert!(front_is_playing(
            &front("mpv", None),
            &[stream(Some(102), Some("mpv"), true)],
            tree()
        ));
        assert!(!front_is_playing(
            &front("mpv", None),
            &[stream(Some(300), Some("org.example.Music"), true)],
            tree()
        ));
        // A sandboxed stream, whose process ids are the sandbox's own.
        let vlc = front("org.videolan.VLC", Some(400));
        assert!(front_is_playing(
            &vlc,
            &[stream(None, Some("org.videolan.VLC"), true)],
            tree()
        ));
        assert!(!front_is_playing(&vlc, &[stream(None, None, true)], tree()));
        assert!(!front_is_playing(
            &front("", None),
            &[stream(None, Some(""), true)],
            tree()
        ));
    }

    #[test]
    fn when_both_have_a_process_the_app_id_is_not_enough() {
        // Two windows of the same app: the one in front is silent.
        assert!(!front_is_playing(
            &front("mpv", Some(102)),
            &[stream(Some(300), Some("mpv"), true)],
            tree()
        ));
    }

    #[test]
    fn init_is_nobody_s_window_and_loops_end() {
        assert!(!front_is_playing(
            &front("x", Some(1)),
            &[stream(Some(300), None, true)],
            tree()
        ));
        let looping = |pid: u32| Some(if pid == 5 { 6 } else { 5 });
        assert!(!front_is_playing(
            &front("x", Some(7)),
            &[stream(Some(5), None, true)],
            looping
        ));
    }
}
