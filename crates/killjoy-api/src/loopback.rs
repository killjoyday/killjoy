//! Where the loopback transport keeps its token and address, shared by the
//! server (which writes them) and clients such as `killjoy open` (which read
//! them). See "Loopback TCP" in `docs/local-api.md`.
//!
//! On Unix both files sit beside the Unix socket, in the directory the server
//! keeps at mode 700, and are themselves mode 600: anything that can read them
//! can already use the socket.
//!
//! On Windows the local API runs on a named pipe (`\\.\pipe\…`), which is not
//! a filesystem directory, so both files live under `%LOCALAPPDATA%\Killjoy` (for
//! the user's default pipe) or `%LOCALAPPDATA%\Killjoy\pipes\<name>` (for any
//! other pipe), inheriting the user profile's access list.

use std::io;
use std::path::{Path, PathBuf};

/// Default local transport when the desktop has no XDG runtime directory.
#[cfg(unix)]
pub fn platform_socket(home: Option<&Path>) -> Option<PathBuf> {
    home.filter(|_| cfg!(target_os = "macos"))
        .map(|dir| dir.join("Library/Application Support/Killjoy/run/killjoy.sock"))
}

/// The port the service listens on by default.
pub const DEFAULT_PORT: u16 = 47_310;

/// The bearer token, beside the socket. It lasts until the file is removed
/// (the runtime directory is cleared on logout), so restarting the service
/// doesn't sign out an open dashboard.
pub const TOKEN_FILE: &str = "loopback-token";

/// The address the server is listening on, such as `127.0.0.1:47310`. Written
/// once the port is bound and removed on a clean shutdown.
pub const ADDRESS_FILE: &str = "loopback-address";

fn strip_pipe_prefix(socket: &Path) -> Option<&str> {
    let text = socket.to_str()?;
    let bytes = text.as_bytes();
    if bytes.len() < 9 {
        return None;
    }
    let sep = |b: u8| b == b'\\' || b == b'/';
    if sep(bytes[0])
        && sep(bytes[1])
        && bytes[2] == b'.'
        && sep(bytes[3])
        && bytes[4..8].eq_ignore_ascii_case(b"pipe")
        && sep(bytes[8])
    {
        let rest = &text[9..];
        (!rest.is_empty()).then_some(rest)
    } else {
        None
    }
}

fn pipe_dir(leaf: &str, local_app_data: Option<&Path>, username: Option<&str>) -> PathBuf {
    let base = local_app_data
        .map(|dir| dir.join("Killjoy"))
        .unwrap_or_else(|| PathBuf::from("Killjoy"));
    let is_default = username.is_some_and(|user| {
        let default = crate::pipe::pipe_name(user);
        strip_pipe_prefix(Path::new(&default))
            .is_some_and(|expected| expected.eq_ignore_ascii_case(leaf))
    });
    if is_default {
        return base;
    }
    let safe: String = leaf
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '_' | '-' => c,
            _ => '_',
        })
        .collect();
    base.join("pipes").join(safe)
}

fn beside_with(
    socket: &Path,
    name: &str,
    local_app_data: Option<&Path>,
    username: Option<&str>,
) -> PathBuf {
    if let Some(leaf) = strip_pipe_prefix(socket) {
        return pipe_dir(leaf, local_app_data, username).join(name);
    }
    socket
        .parent()
        .map_or_else(|| PathBuf::from(name), |dir| dir.join(name))
}

fn env_local_app_data() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(|profile| PathBuf::from(profile).join("AppData").join("Local"))
}

fn beside(socket: &Path, name: &str) -> PathBuf {
    let local = env_local_app_data();
    let username = std::env::var("USERNAME").ok().filter(|v| !v.is_empty());
    beside_with(socket, name, local.as_deref(), username.as_deref())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_sockets_keep_files_in_their_parent_directory() {
        let socket = Path::new("/run/user/1000/killjoy/killjoy.sock");
        assert_eq!(
            beside_with(socket, TOKEN_FILE, None, None),
            PathBuf::from("/run/user/1000/killjoy/loopback-token")
        );
        assert_eq!(
            beside_with(socket, ADDRESS_FILE, None, None),
            PathBuf::from("/run/user/1000/killjoy/loopback-address")
        );
    }

    #[test]
    fn default_windows_pipe_uses_local_app_data_killjoy_dir() {
        let local = Path::new("/users/callu/AppData/Local");
        let pipe = Path::new(r"\\.\pipe\killjoy-callu");
        assert_eq!(
            beside_with(pipe, TOKEN_FILE, Some(local), Some("callu")),
            local.join("Killjoy").join(TOKEN_FILE)
        );
        assert_eq!(
            beside_with(pipe, ADDRESS_FILE, Some(local), Some("Callu")),
            local.join("Killjoy").join(ADDRESS_FILE)
        );
    }

    #[test]
    fn custom_windows_pipe_gets_its_own_subdirectory() {
        let local = Path::new("/users/callu/AppData/Local");
        let pipe = Path::new(r"\\.\pipe\killjoy-test-42");
        assert_eq!(
            beside_with(pipe, TOKEN_FILE, Some(local), Some("callu")),
            local
                .join("Killjoy")
                .join("pipes")
                .join("killjoy-test-42")
                .join(TOKEN_FILE)
        );
        // Anything that could escape the directory is sanitised.
        let weird = Path::new(r"//./PIPE/..\evil/name");
        assert_eq!(
            beside_with(weird, ADDRESS_FILE, Some(local), Some("callu")),
            local
                .join("Killjoy")
                .join("pipes")
                .join("___evil_name")
                .join(ADDRESS_FILE)
        );
    }
}
