//! Windows implementation of `killjoy-platform`.
//!
//! - **Observing:** the foreground window through a WinEvent hook backed by
//!   a poll, resolved to a stable app id (see [`identity`]); idle and active
//!   from the time of the last input; lock and unlock from session change
//!   notifications.
//! - **Enforcing:** block by closing or minimising windows, with a small
//!   always-on-top notice saying why; lock-out by keeping every window not
//!   on the allowlist minimised and locking the workstation; screen off;
//!   grey screen through the Magnification API.
//!
//! The decisions (which app a window is, when someone counts as idle, what
//! a directive turns into, what is supported) are portable and are built
//! and tested on every target. The code that calls Windows is in `sys` and
//! exists only on Windows; on other targets this crate has no platform in it.

// Calls into the Windows API are `unsafe`, so the crate can't forbid it
// outright (see `Cargo.toml`). Where there is no Windows, there is no excuse.
#![cfg_attr(not(windows), forbid(unsafe_code))]

pub mod identity;
pub mod idle;
pub mod notice;
pub mod plan;
pub mod sound;

#[cfg(windows)]
mod platform;
#[cfg(windows)]
mod sys;

pub use identity::{ProcessFacts, WindowFacts};
pub use plan::{capabilities, DryRunLog, Step, Support};

#[cfg(windows)]
pub use platform::WindowsPlatform;
#[cfg(windows)]
pub use sys::security::{current_user_sid, user_only_instances};
#[cfg(windows)]
pub use sys::ui::ask_service_to_stop;
