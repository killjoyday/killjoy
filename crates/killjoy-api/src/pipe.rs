//! Where the local API lives on Windows: one named pipe per user,
//! `\\.\pipe\killjoy-<user>`, that only that user may open.
//!
//! The name and the access rule are worked out here, as plain strings, so
//! they can be tested on any platform. Applying the access rule to a pipe
//! needs Win32 calls that are `unsafe`, which this crate forbids; that part is
//! in `killjoy-windows`, which hands [`crate::server::serve_pipe`] its pipe
//! instances.

/// Every pipe name starts with this.
pub const PIPE_PREFIX: &str = r"\\.\pipe\killjoy-";

/// The pipe for `user`, a Windows account name as in `%USERNAME%` (a
/// `DOMAIN\name` form is cut down to the name). Lower case, because account
/// names don't distinguish case; anything outside `a-z 0-9 . _ -` becomes `_`
/// so the result is always one valid pipe name.
pub fn pipe_name(user: &str) -> String {
    let name = user.rsplit(['\\', '/']).next().unwrap_or(user);
    let safe: String = name
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '.' | '_' | '-' => c,
            _ => '_',
        })
        .collect();
    format!("{PIPE_PREFIX}{safe}")
}

/// The security descriptor, in SDDL, that lets the account with this SID
/// (`S-1-5-21-…`) do everything with the pipe and gives nobody else any
/// access: a protected access list with one entry. `None` if `sid` isn't
/// shaped like a SID, so nothing else can be smuggled into the descriptor.
pub fn user_only_sddl(sid: &str) -> Option<String> {
    let rest = sid.strip_prefix("S-1-")?;
    let well_formed = !rest.is_empty()
        && rest
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    well_formed.then(|| format!("D:P(A;;GA;;;{sid})"))
}

/// Connects to the pipe at `name`. All of a pipe's instances can be taken
/// for a moment while the server makes the next one, which Windows reports as
/// "pipe busy"; that is retried for up to a second.
#[cfg(all(windows, feature = "client"))]
pub(crate) async fn connect(
    name: &std::path::Path,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;

    /// `ERROR_PIPE_BUSY`.
    const PIPE_BUSY: i32 = 231;
    let mut attempts = 0;
    loop {
        match ClientOptions::new().open(name) {
            Err(error) if error.raw_os_error() == Some(PIPE_BUSY) && attempts < 50 => {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_names_are_lower_case_and_safe() {
        assert_eq!(pipe_name("callu"), r"\\.\pipe\killjoy-callu");
        assert_eq!(pipe_name("Callu"), r"\\.\pipe\killjoy-callu");
        assert_eq!(
            pipe_name(r"LAPTOP\Jo Bloggs"),
            r"\\.\pipe\killjoy-jo_bloggs"
        );
        assert_eq!(pipe_name("a.b-c_d9"), r"\\.\pipe\killjoy-a.b-c_d9");
        // Nothing in a name can add a path component.
        assert_eq!(pipe_name("x:y*z"), r"\\.\pipe\killjoy-x_y_z");
        assert_eq!(pipe_name("Zoë"), r"\\.\pipe\killjoy-zo_");
    }

    #[test]
    fn the_access_rule_names_one_account_and_is_protected() {
        assert_eq!(
            user_only_sddl("S-1-5-21-1004336348-1177238915-682003330-1001").as_deref(),
            Some("D:P(A;;GA;;;S-1-5-21-1004336348-1177238915-682003330-1001)")
        );
        assert_eq!(
            user_only_sddl("S-1-5-18").as_deref(),
            Some("D:P(A;;GA;;;S-1-5-18)")
        );
    }

    #[test]
    fn anything_that_is_not_a_sid_is_refused() {
        for bad in [
            "",
            "S-1-",
            "S-1-5-",
            "S-1-5--32",
            "WD",
            "S-1-1-0)(A;;GA;;;WD",
            "S-1-5-21-12a",
            "s-1-5-18",
        ] {
            assert_eq!(user_only_sddl(bad), None, "{bad}");
        }
    }
}
