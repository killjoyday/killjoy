//! The Killjoy guard: a small root service for Linux that enforces at the
//! network level and keeps restrictions standing when the user's service is
//! stopped, killed or tampered with. `docs/linux-guard.md` has the design.
//!
//! - [`proto`] and [`client`] are what `killjoyd` uses.
//! - [`lease`] is the policy: a pure state machine with no I/O.
//! - [`net`] turns its plan into one nftables table.
//! - [`dns_worker`] is the filtering resolver, run as an unprivileged child.
//! - [`daemon`] ties them together; [`install`] puts the service on a machine.

pub mod client;
pub mod config;
pub mod daemon;
pub mod dns_link;
pub mod dns_wire;
pub mod dns_worker;
pub mod install;
pub mod lease;
pub mod line;
pub mod net;
#[cfg(feature = "platform")]
pub mod platform;
pub mod proto;
pub mod server;
