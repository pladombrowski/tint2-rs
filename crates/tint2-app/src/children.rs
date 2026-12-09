//! Child-process registry and reaping.
//!
//! C inserts every `tint_exec` pid into `server.pids` and reaps with
//! `waitpid(-1, &status, WNOHANG)` from its SIGCHLD handler. This registry
//! keeps the pid/callback model but must not reap from a signal handler:
//!
//! - [`Children::reap`] allocates its result vector and is main-event-loop
//!   only.
//! - Exactly one reaper may exist per process: `waitpid(-1)` consumes every
//!   exited child, including pids registered by other components.
//! - Task 18 (execp refreshes) and Task 31 (SIGCHLD) must cooperate around a
//!   single reaper: either register execp children here so one dispatcher
//!   reaps them, or funnel every completion through one dispatcher. Never
//!   call `Child::wait` or `waitpid(pid)` concurrently with
//!   [`Children::reap`]; they consume the same statuses and would steal each
//!   other's events.
//! - Task 31 must deliver SIGCHLD through a self-pipe or `signalfd` and call
//!   [`Children::reap`] from the event loop. Never call `reap` inside the
//!   async-signal-safe SIGCHLD handler. SIGCHLD must stay a real handler that
//!   writes the notification: do not set `SIG_IGN` or `SA_NOCLDWAIT`, because
//!   the kernel would auto-reap the children and the statuses would be lost.

#[cfg(test)]
use std::sync::Mutex;

use std::collections::HashMap;
use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::process::ExitStatus;

/// Serializes process-global child reaping in tests.
///
/// [`Children::reap`] uses `waitpid(-1)`, so a test that reaps can steal the
/// exit status of any other child in the test process. Tests that fork and
/// wait for a specific pid (see `selftest`) and tests that call `reap` must
/// share this lock.
#[cfg(test)]
pub(crate) static PROCESS_CHILD_LOCK: Mutex<()> = Mutex::new(());

/// What should happen when a registered child exits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OnExit {
    /// No completion callback.
    None,
    /// Refresh the execp at this index (Task 18).
    Execp { index: usize },
    /// Complete the startup notification with this `DESKTOP_STARTUP_ID`
    /// (Task 38).
    Startup { id: String },
}

/// Map of live child pids to their completion callback.
#[derive(Debug, Default)]
pub struct Children {
    map: HashMap<u32, OnExit>,
}

impl Children {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a pid. A repeated pid replaces the previous entry.
    pub fn register(&mut self, pid: u32, kind: OnExit) {
        self.map.insert(pid, kind);
    }

    /// Reaps every exited child without blocking. Main-event-loop only:
    /// this allocates and must never run inside a signal handler. Exactly one
    /// `Children` reaper should exist per process; Task 31 coordinates it
    /// through a self-pipe or `signalfd`.
    ///
    /// Pids that are not in the registry are still returned, with
    /// [`OnExit::None`]: `waitpid(-1)` reaps any child of this process, and
    /// dropping the status would leak the completion event. Registry entries
    /// are removed as they are reaped. Returns an empty list when no child has
    /// exited, when the process has no children (`ECHILD`), or on any other
    /// `waitpid` error; `EINTR` is retried.
    pub fn reap(&mut self) -> Vec<(u32, OnExit, ExitStatus)> {
        let mut reaped = Vec::new();
        loop {
            let mut status: libc::c_int = 0;
            // SAFETY: `waitpid` only writes the status out-parameter; a
            // negative pid means "any child" and WNOHANG never blocks.
            let result = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
            if result > 0 {
                let pid = result as u32;
                let kind = self.map.remove(&pid).unwrap_or(OnExit::None);
                reaped.push((pid, kind, ExitStatus::from_raw(status)));
                continue;
            }
            if result == 0 {
                break;
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            // ECHILD (or an unexpected error): there is nothing more to reap.
            break;
        }
        reaped
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Command, ExitStatus};
    use std::sync::{MutexGuard, PoisonError};
    use std::time::{Duration, Instant};

    use super::*;

    fn test_lock() -> MutexGuard<'static, ()> {
        PROCESS_CHILD_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn poll_reap(children: &mut Children) -> (u32, OnExit, ExitStatus) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let mut reaped = children.reap();
            if !reaped.is_empty() {
                assert_eq!(reaped.len(), 1, "unexpected extra reaps: {reaped:?}");
                return reaped.remove(0);
            }
            assert!(Instant::now() < deadline, "child was not reaped in time");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    #[allow(clippy::zombie_processes)] // `Children::reap` collects the child.
    fn reports_registered_exit_code() {
        let _guard = test_lock();
        let child = Command::new("sh").args(["-c", "exit 7"]).spawn().unwrap();
        let mut children = Children::new();
        children.register(child.id(), OnExit::Execp { index: 2 });
        let (pid, kind, status) = poll_reap(&mut children);
        assert_eq!(pid, child.id());
        assert_eq!(kind, OnExit::Execp { index: 2 });
        assert_eq!(status.code(), Some(7));
    }

    #[test]
    #[allow(clippy::zombie_processes)] // `Children::reap` collects the child.
    fn reports_signal_death() {
        let _guard = test_lock();
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let mut children = Children::new();
        children.register(child.id(), OnExit::None);
        // SAFETY: `child.id()` names our live child; SIGTERM only terminates
        // that process.
        assert_eq!(
            unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) },
            0
        );
        let (pid, kind, status) = poll_reap(&mut children);
        assert_eq!(pid, child.id());
        assert_eq!(kind, OnExit::None);
        assert_eq!(status.signal(), Some(libc::SIGTERM));
    }

    #[test]
    #[allow(clippy::zombie_processes)] // `Children::reap` collects the child.
    fn reports_unknown_pid_as_none() {
        let _guard = test_lock();
        let child = Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap();
        let mut children = Children::new();
        let (pid, kind, status) = poll_reap(&mut children);
        assert_eq!(pid, child.id());
        assert_eq!(kind, OnExit::None);
        assert!(status.success());
    }

    #[test]
    fn reap_without_children_is_empty() {
        let _guard = test_lock();
        let mut children = Children::new();
        assert!(children.reap().is_empty());
    }
}
