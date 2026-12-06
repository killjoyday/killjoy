//! `mast open`: the dashboard's URL, with the loopback token, opened in the
//! browser or printed.

use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

/// Prints the URL and, unless `print_only`, asks the desktop to open it.
pub fn open(socket: &Path, print_only: bool) -> Result<()> {
    let url = match mast_api::loopback::dashboard_url(socket) {
        Ok(url) => url,
        Err(e) if e.kind() == ErrorKind::NotFound => bail!(
            "the dashboard isn't being served: the service isn't running, \
             or it was started without the loopback server ({} is missing)",
            mast_api::loopback::address_path(socket).display()
        ),
        Err(e) => return Err(e).context("can't read the dashboard's address or token"),
    };
    println!("{url}");
    if print_only {
        return Ok(());
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(opener)
        .arg(&url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("can't run {opener}; open the URL above yourself"))?;
    Ok(())
}
