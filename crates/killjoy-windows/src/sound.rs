//! Whether the app in front is playing sound, from WASAPI audio sessions.
//!
//! Windows keeps an audio session per process and output device. The
//! observer lists the sessions of every active output device once a second
//! (`sys::audio`) and turns them into a [`Sessions`] snapshot; the decision
//! is [`killjoy_platform::sound::front_is_playing`], the same as on Linux.
//!
//! - A session is playing while its state is `AudioSessionStateActive`: the
//!   app has started a stream on it. An inactive session (stopped or paused
//!   stream) or an expired one is not. The peak meter isn't read, so a
//!   session that is running but silent, or muted, counts: the question is
//!   whether something is playing, not whether it is loud.
//! - The system sounds session (notification and alert sounds) is left out.
//! - Sessions are matched by process: the window's process, which for an app
//!   hosted by `ApplicationFrameHost.exe` is the hosted app's, or one of its
//!   descendants, by the parent process ids Windows records.
//!
//! This module is portable so that its tests run on every target.

use std::collections::HashMap;

use killjoy_platform::sound::{front_is_playing, SoundStream};
use killjoy_platform::Foreground;

/// The state of one audio session, as `IAudioSessionControl::GetState`
/// reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Inactive,
    Active,
    Expired,
}

/// One audio session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The process that owns it; 0 for a session that spans processes.
    pub pid: u32,
    pub state: SessionState,
    /// The system sounds session.
    pub system: bool,
}

/// What was playing at one moment, with the process tree needed to match it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sessions {
    pub streams: Vec<SoundStream>,
    /// Each process's parent, for the processes in the system when the
    /// snapshot was taken. Empty when nothing was playing.
    pub parents: HashMap<u32, u32>,
}

impl Sessions {
    /// A snapshot of `sessions`, with the process tree from `parents`,
    /// which is only asked for when something is playing.
    pub fn new(sessions: &[Session], parents: impl FnOnce() -> HashMap<u32, u32>) -> Self {
        let streams: Vec<SoundStream> = sessions
            .iter()
            .filter(|s| !s.system && s.pid != 0)
            .map(|s| SoundStream {
                pid: Some(s.pid),
                app: None,
                playing: s.state == SessionState::Active,
            })
            .collect();
        let parents = if streams.iter().any(|s| s.playing) {
            parents()
        } else {
            HashMap::new()
        };
        Self { streams, parents }
    }

    /// Whether the window in `front` is playing sound.
    pub fn front_is_playing(&self, front: &Foreground) -> bool {
        front_is_playing(front, &self.streams, |pid| self.parents.get(&pid).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(pid: u32, state: SessionState) -> Session {
        Session {
            pid,
            state,
            system: false,
        }
    }

    fn front(pid: u32) -> Foreground {
        Foreground {
            app: "x".into(),
            pid: Some(pid),
            ..Foreground::default()
        }
    }

    /// explorer (4) → chrome (100) → its audio service (101); spotify (200).
    fn tree() -> HashMap<u32, u32> {
        [(100, 4), (101, 100), (200, 4)].into_iter().collect()
    }

    #[test]
    fn an_active_session_of_the_window_or_a_child_counts() {
        let sessions = Sessions::new(&[session(101, SessionState::Active)], tree);
        assert!(sessions.front_is_playing(&front(100)));
        assert!(sessions.front_is_playing(&front(101)));
        assert!(!sessions.front_is_playing(&front(200)));
    }

    #[test]
    fn inactive_expired_and_system_sessions_do_not() {
        let sessions = Sessions::new(
            &[
                session(100, SessionState::Inactive),
                session(100, SessionState::Expired),
                Session {
                    pid: 100,
                    state: SessionState::Active,
                    system: true,
                },
                session(0, SessionState::Active),
            ],
            || panic!("nothing plays, so the process tree isn't read"),
        );
        assert!(!sessions.front_is_playing(&front(100)));
        assert!(sessions.parents.is_empty());
    }

    #[test]
    fn a_window_without_a_process_matches_nothing() {
        let sessions = Sessions::new(&[session(100, SessionState::Active)], tree);
        let unknown = Foreground {
            app: "chrome".into(),
            ..Foreground::default()
        };
        assert!(!sessions.front_is_playing(&unknown));
    }
}
