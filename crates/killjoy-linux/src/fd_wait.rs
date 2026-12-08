//! Safe `poll(2)`-based fd wait with instant cancellation from a `tokio::sync::watch` stop channel.

use std::os::fd::{AsFd, OwnedFd};

use rustix::event::{poll, PollFd, PollFlags};
use rustix::io::{write, Errno};
use tokio::sync::watch;

/// Bridges a `tokio::sync::watch<bool>` shutdown signal into a pollable pipe fd.
pub struct StopPipe {
    read_fd: OwnedFd,
}

impl StopPipe {
    pub fn from_watch(mut stop: watch::Receiver<bool>) -> std::io::Result<Self> {
        let (read_fd, write_fd) = rustix::pipe::pipe()?;
        tokio::spawn(async move {
            while !*stop.borrow() {
                if stop.changed().await.is_err() {
                    break;
                }
            }
            let _ = write(&write_fd, &[1u8]);
            drop(write_fd);
        });
        Ok(Self { read_fd })
    }

    /// Blocks until `target` becomes readable or the stop signal fires.
    ///
    /// Returns `Ok(true)` if `target` has data/error to read, or `Ok(false)` if stopped.
    pub fn wait_readable<F: AsFd>(&self, target: &F) -> std::io::Result<bool> {
        let mut fds = [
            PollFd::new(target, PollFlags::IN),
            PollFd::new(&self.read_fd, PollFlags::IN),
        ];
        loop {
            match poll(&mut fds, None) {
                Ok(_) => {
                    if !fds[1].revents().is_empty() {
                        return Ok(false);
                    }
                    if !fds[0].revents().is_empty() {
                        return Ok(true);
                    }
                }
                Err(Errno::INTR) => continue,
                Err(err) => return Err(std::io::Error::from(err)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn wakes_immediately_when_stop_fires() {
        let (stop_tx, stop_rx) = watch::channel(false);
        let pipe = StopPipe::from_watch(stop_rx).unwrap();
        let (dummy_r, _dummy_w) = rustix::pipe::pipe().unwrap();

        let waiter = tokio::task::spawn_blocking(move || pipe.wait_readable(&dummy_r));
        stop_tx.send(true).unwrap();

        let ready = waiter.await.unwrap().unwrap();
        assert!(!ready);
    }

    #[tokio::test]
    async fn wakes_when_target_fd_becomes_readable() {
        let (_stop_tx, stop_rx) = watch::channel(false);
        let pipe = StopPipe::from_watch(stop_rx).unwrap();
        let (target_r, target_w) = rustix::pipe::pipe().unwrap();

        let waiter = tokio::task::spawn_blocking(move || pipe.wait_readable(&target_r));
        write(&target_w, b"x").unwrap();

        let ready = waiter.await.unwrap().unwrap();
        assert!(ready);
    }
}
