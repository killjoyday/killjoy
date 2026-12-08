//! Safe process termination using `rustix` (no `unsafe` required).

use std::time::Duration;

use rustix::io::Errno;
use rustix::process::{kill_process, test_kill_process, Pid, Signal};

/// Result of attempting to terminate a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillResult {
    /// Process had already exited.
    AlreadyGone,
    /// Process exited after `SIGTERM`.
    Terminated,
    /// Process survived `SIGTERM` and was sent `SIGKILL`.
    Killed,
}

/// Validates that `pid` is safe for Killjoy to signal.
pub fn validate_target_pid(pid: u32) -> Result<Pid, String> {
    if pid <= 1 {
        return Err(format!("refusing to signal system pid {pid}"));
    }
    if pid == std::process::id() {
        return Err(format!("refusing to signal self pid {pid}"));
    }
    let raw = i32::try_from(pid).map_err(|_| format!("pid {pid} out of range"))?;
    Pid::from_raw(raw).ok_or_else(|| format!("invalid pid {pid}"))
}

/// Returns `true` if `pid` currently exists according to signal 0.
pub fn process_exists(pid: Pid) -> bool {
    match test_kill_process(pid) {
        Ok(()) => true,
        Err(Errno::PERM) => true,
        Err(_) => false,
    }
}

/// Sends `SIGTERM` to `pid`, waits up to `grace` for exit, then escalates to `SIGKILL`.
pub async fn terminate_pid(pid: u32, grace: Duration) -> Result<KillResult, String> {
    let target = validate_target_pid(pid)?;

    match kill_process(target, Signal::TERM) {
        Ok(()) => {}
        Err(Errno::SRCH) => return Ok(KillResult::AlreadyGone),
        Err(err) => return Err(format!("SIGTERM to pid {pid} failed: {err}")),
    }

    let poll_interval = Duration::from_millis(25);
    let deadline = tokio::time::Instant::now() + grace;
    while tokio::time::Instant::now() < deadline {
        if !process_exists(target) {
            return Ok(KillResult::Terminated);
        }
        tokio::time::sleep(poll_interval).await;
    }

    if !process_exists(target) {
        return Ok(KillResult::Terminated);
    }

    match kill_process(target, Signal::KILL) {
        Ok(()) => Ok(KillResult::Killed),
        Err(Errno::SRCH) => Ok(KillResult::Terminated),
        Err(err) => Err(format!("SIGKILL to pid {pid} failed: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_init_and_self_pids() {
        assert!(validate_target_pid(0).is_err());
        assert!(validate_target_pid(1).is_err());
        assert!(validate_target_pid(std::process::id()).is_err());
    }

    #[tokio::test]
    async fn terminates_spawned_child_process() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();

        let result = terminate_pid(pid, Duration::from_millis(500)).await;
        // Reap the child so it doesn't linger as a zombie during process_exists check.
        let _ = child.wait();
        assert!(
            matches!(result, Ok(KillResult::Terminated | KillResult::Killed)),
            "unexpected result: {result:?}"
        );
    }
}
