//! The poll set that drives the full event loop.
//!
//! C `main.c::run_tint2_event_loop` waits on `select(2)` over the X connection,
//! the SIGCHLD self-pipe, every execp stdout/stderr fd and the uevent socket,
//! using the earliest timer deadline as the timeout. This module is the same
//! wait: it reports *readiness*, and [`crate::app`] keeps C's processing order
//! (uevent, reap, execp pipes, one X event, expired timers).

use std::io;

/// Which sources became ready during one [`wait`] call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Readiness {
    pub x: bool,
    pub signals: bool,
    pub execp: bool,
    pub extra: bool,
    /// The timeout expired with no descriptor ready.
    pub timeout: bool,
    /// `poll` was interrupted by a signal before any descriptor was ready.
    pub interrupted: bool,
}

impl Readiness {
    pub fn any(&self) -> bool {
        self.x || self.signals || self.execp || self.extra || self.interrupted
    }
}

/// Waits up to `timeout_ms` for one of the loop's descriptors.
///
/// `x_fd` is the XCB connection, `signal_fd` the signal self-pipe, `execp_fds`
/// the executor read ends and `extra_fd` an optional uevent socket (Task 37).
/// `EINTR` is not an error: the loop must re-check the self-pipe and timers, so
/// it is reported as [`Readiness::interrupted`] and the next iteration drains.
/// `EAGAIN` never comes out of `poll`; the individual drains treat it as "not
/// ready now" so a nonblocking fd cannot spin the loop.
pub fn wait(
    x_fd: i32,
    signal_fd: i32,
    execp_fds: &[i32],
    extra_fd: Option<i32>,
    timeout_ms: u16,
) -> io::Result<Readiness> {
    let mut fds = Vec::with_capacity(2 + execp_fds.len() + usize::from(extra_fd.is_some()));
    fds.push(libc::pollfd {
        fd: x_fd,
        events: libc::POLLIN,
        revents: 0,
    });
    fds.push(libc::pollfd {
        fd: signal_fd,
        events: libc::POLLIN,
        revents: 0,
    });
    for fd in execp_fds {
        fds.push(libc::pollfd {
            fd: *fd,
            events: libc::POLLIN,
            revents: 0,
        });
    }
    if let Some(fd) = extra_fd {
        fds.push(libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
    }

    // SAFETY: `fds` is a valid array of `pollfd` for its length and the timeout
    // is a plain millisecond count.
    let result = unsafe {
        libc::poll(
            fds.as_mut_ptr(),
            fds.len() as libc::nfds_t,
            i32::from(timeout_ms),
        )
    };
    if result < 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::EINTR) => Ok(Readiness {
                interrupted: true,
                ..Readiness::default()
            }),
            _ => Err(error),
        };
    }
    if result == 0 {
        return Ok(Readiness {
            timeout: true,
            ..Readiness::default()
        });
    }

    let mut ready = Readiness::default();
    let mut index = 0;
    let mut next = || {
        let entry = fds.get(index).copied()?;
        index += 1;
        Some(entry)
    };
    let Some(entry) = next() else {
        return Ok(ready);
    };
    ready.x = entry.revents & (libc::POLLIN | libc::POLLPRI | libc::POLLHUP | libc::POLLERR) != 0;
    let Some(entry) = next() else {
        return Ok(ready);
    };
    ready.signals = entry.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0;
    for _ in execp_fds {
        let Some(entry) = next() else {
            break;
        };
        ready.execp |= entry.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0;
    }
    if extra_fd.is_some()
        && let Some(entry) = next()
    {
        ready.extra = entry.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0;
    }
    Ok(ready)
}

#[cfg(test)]
mod tests {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::time::{Duration, Instant};

    use super::*;

    fn pipe() -> (OwnedFd, OwnedFd) {
        let mut fds = [0i32; 2];
        // SAFETY: `pipe` writes two fds into the valid array.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: fresh owned fds.
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
    }

    #[test]
    fn times_out_without_ready_descriptors() {
        let (read, write) = pipe();
        let start = Instant::now();
        let readiness = wait(read.as_raw_fd(), write.as_raw_fd(), &[], None, 30).unwrap();
        assert!(readiness.timeout);
        assert!(!readiness.any());
        assert!(start.elapsed() >= Duration::from_millis(20));
    }

    #[test]
    fn reports_the_signal_pipe_independently_from_x() {
        let (x_read, _x_write) = pipe();
        let (read, write) = pipe();
        // SAFETY: writing one byte to the live pipe write end.
        assert_eq!(
            unsafe { libc::write(write.as_raw_fd(), b"x".as_ptr().cast(), 1) },
            1
        );
        let readiness = wait(x_read.as_raw_fd(), read.as_raw_fd(), &[], None, 1000).unwrap();
        assert!(readiness.signals);
        assert!(!readiness.x);
    }

    #[test]
    fn reports_execp_and_extra_descriptors() {
        let (x_read, _x_write) = pipe();
        let (signal_read, _signal_write) = pipe();
        let (execp_read, execp_write) = pipe();
        let (extra_read, extra_write) = pipe();
        // SAFETY: writing one byte to the live extra pipe write end.
        assert_eq!(
            unsafe { libc::write(extra_write.as_raw_fd(), b"x".as_ptr().cast(), 1) },
            1
        );
        let readiness = wait(
            x_read.as_raw_fd(),
            signal_read.as_raw_fd(),
            &[execp_read.as_raw_fd()],
            Some(extra_read.as_raw_fd()),
            1000,
        )
        .unwrap();
        assert!(readiness.extra);
        assert!(!readiness.execp);
        // SAFETY: same write helper.
        assert_eq!(
            unsafe { libc::write(execp_write.as_raw_fd(), b"y".as_ptr().cast(), 1) },
            1
        );
        let readiness = wait(
            x_read.as_raw_fd(),
            signal_read.as_raw_fd(),
            &[execp_read.as_raw_fd()],
            None,
            1000,
        )
        .unwrap();
        assert!(readiness.execp);
    }
}
