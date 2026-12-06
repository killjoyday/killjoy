//! Where the loopback transport keeps its token and address, shared by the
//! server (which writes them) and clients such as `mast open` (which read
//! them). See "Loopback TCP" in `docs/local-api.md`.
//!
//! Both files sit beside the Unix socket, in the directory the server keeps
//! at mode 700, and are themselves mode 600: anything that can read them can
//! already use the socket.

use std::io;
use std::path::{Path, PathBuf};

/// The port the service listens on by default.
pub const DEFAULT_PORT: u16 = 47_310;

/// The bearer token, beside the socket. It lasts until the file is removed
/// (the runtime directory is cleared on logout), so restarting the service
/// doesn't sign out an open dashboard.
pub const TOKEN_FILE: &str = "loopback-token";

/// The address the server is listening on, such as `127.0.0.1:47310`. Written
/// once the port is bound and removed on a clean shutdown.
pub const ADDRESS_FILE: &str = "loopback-address";

fn beside(socket: &Path, name: &str) -> PathBuf {
    socket
        .parent()
        .map_or_else(|| PathBuf::from(name), |dir| dir.join(name))
}

/// The token file for the server whose socket is at `socket`.
pub fn token_path(socket: &Path) -> PathBuf {
    beside(socket, TOKEN_FILE)
}

/// The address file for the server whose socket is at `socket`.
pub fn address_path(socket: &Path) -> PathBuf {
    beside(socket, ADDRESS_FILE)
}

/// The dashboard's URL with the token, for opening in a browser. Fails with
/// `NotFound` when the loopback server isn't running.
pub fn dashboard_url(socket: &Path) -> io::Result<String> {
    let address = std::fs::read_to_string(address_path(socket))?;
    let token = std::fs::read_to_string(token_path(socket))?;
    Ok(format!("http://{}/?token={}", address.trim(), token.trim()))
}
