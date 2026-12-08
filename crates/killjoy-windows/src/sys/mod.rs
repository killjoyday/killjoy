//! Everything that calls the Windows API. This is the only place in the
//! crate with `unsafe` code: each function here is a safe wrapper around one
//! or two calls, and the rest of the crate uses only those wrappers.

pub mod audio;
pub mod security;
pub mod ui;
pub mod win;
