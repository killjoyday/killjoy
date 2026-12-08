//! `killjoy open`: the dashboard's URL, with the loopback token, opened in the
//! browser or printed.

use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

fn opener_command(url: &str) -> Command {
    if cfg!(target_os = "windows") {
        let mut cmd = Command::new("rundll32");
        cmd.arg("url.dll,FileProtocolHandler").arg(url);
        cmd
    } else if cfg!(target_os = "macos") {
        let mut cmd = Command::new("open");
        cmd.arg(url);
        cmd
    } else {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(url);
        cmd
    }
}

/// Whether this process looks able to open a browser window on this machine.
/// Returns `false` when `KILLJOY_NO_BROWSER_OPEN` is set or, on Linux, when no
/// graphical display environment is present.
pub fn can_open_browser() -> bool {
    if std::env::var_os("KILLJOY_NO_BROWSER_OPEN").is_some() {
        return false;
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        true
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
    }
}

/// Asks the desktop to open `url` in the user's browser.
pub fn open_url(url: &str) -> Result<()> {
    let mut cmd = opener_command(url);
    let program = cmd.get_program().to_string_lossy().into_owned();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("can't run {program}; open the URL above yourself"))?;
    Ok(())
}

/// Prints the URL and, unless `print_only`, asks the desktop to open it.
pub fn open(socket: &Path, print_only: bool) -> Result<()> {
    let url = match killjoy_api::loopback::dashboard_url(socket) {
        Ok(url) => url,
        Err(e) if e.kind() == ErrorKind::NotFound => bail!(
            "the dashboard isn't being served: the service isn't running, \
             or it was started without the loopback server ({} is missing)",
            killjoy_api::loopback::address_path(socket).display()
        ),
        Err(e) => return Err(e).context("can't read the dashboard's address or token"),
    };
    println!("{url}");
    if print_only {
        return Ok(());
    }
    open_url(&url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opener_passes_url_to_platform_handler() {
        let url = "http://127.0.0.1:47310/?token=0123456789abcdef";
        let cmd = opener_command(url);
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        if cfg!(target_os = "windows") {
            assert_eq!(cmd.get_program(), "rundll32");
            assert_eq!(args, vec!["url.dll,FileProtocolHandler", url]);
        } else if cfg!(target_os = "macos") {
            assert_eq!(cmd.get_program(), "open");
            assert_eq!(args, vec![url]);
        } else {
            assert_eq!(cmd.get_program(), "xdg-open");
            assert_eq!(args, vec![url]);
        }
    }
}
