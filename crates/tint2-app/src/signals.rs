//! Process signals delivered through an async-signal-safe self-pipe.
//!
//! C `util/signals.c` stores the last signal in a `sig_atomic_t` and polls it
//! between events; Task 31 wakes a blocked `poll(2)` instead. The handler only
//! writes one byte to a nonblocking `O_CLOEXEC` pipe, which is
//! async-signal-safe. Reaping happens on the main loop, never in the handler:
//! the kernel must keep child exit statuses for [`crate::children::Children`].

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};

/// Write end used by the handler. It always names the most recently installed
/// live [`Signals`] instance.
static WRITE_FD: AtomicI32 = AtomicI32::new(-1);

/// Write ends of every live instance. Used only from install/drop (never from
/// the signal handler) to keep two `Signals` instances from disabling each
/// other when either one drops.
static LIVE_WRITE_FDS: Mutex<Vec<i32>> = Mutex::new(Vec::new());

/// The handlers replaced by the first live install; restored when the last
/// instance drops.
static ORIGINAL_ACTIONS: Mutex<Option<Vec<(Signal, SigAction)>>> = Mutex::new(None);

/// The six signals the panel consumes.
const HANDLED: [Signal; 6] = [
    Signal::SIGUSR1,
    Signal::SIGUSR2,
    Signal::SIGINT,
    Signal::SIGTERM,
    Signal::SIGHUP,
    Signal::SIGCHLD,
];

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The action the main loop takes when it observes a pending signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pending {
    /// `SIGUSR1`: clean teardown then reinitialize over the same connection.
    Restart,
    /// `SIGUSR2`: clean teardown then `execvp` the original argv.
    Reexec,
    /// `SIGINT`, `SIGTERM`, `SIGHUP`: clean exit. `SIGHUP` does not reload.
    Terminate,
}

/// Signals drained from the pipe in one wakeup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Drained {
    /// Last restart/exit signal observed; C `signal_pending` is last-wins.
    pub pending: Option<Pending>,
    /// At least one `SIGCHLD` arrived; the loop must reap with `WNOHANG`.
    pub chld: bool,
}

impl Drained {
    pub fn any(&self) -> bool {
        self.pending.is_some() || self.chld
    }
}

extern "C" fn handler(signal: libc::c_int) {
    let fd = WRITE_FD.load(Ordering::Relaxed);
    if fd < 0 {
        return;
    }
    let saved_errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
    let byte = signal as u8;
    // SAFETY: `write` is async-signal-safe; `fd` is a live nonblocking pipe
    // write end owned by the process and `byte` is a valid one-byte buffer.
    unsafe {
        libc::write(fd, (&byte as *const u8).cast(), 1);
    }
    // SAFETY: restoring the errno the interrupted code observed is required by
    // POSIX for signal handlers that call libc functions.
    unsafe {
        *libc::__errno_location() = saved_errno;
    }
}

/// The self-pipe plus the last pending restart/exit signal.
pub struct Signals {
    read: OwnedFd,
    write: OwnedFd,
    pending: Option<Pending>,
    chld: bool,
}

impl Signals {
    /// Creates the pipe and installs handlers for the six signals the panel
    /// consumes. Called once per process; tests serialize installation because
    /// the pipe and `sigaction` table are process globals.
    pub fn install() -> io::Result<Self> {
        // C `reset_signals` unblocks the signals it handles.
        unblock_signals()?;
        let (read, write) = pipe()?;
        let write_fd = write.as_raw_fd();

        let mut live = lock(&LIVE_WRITE_FDS);
        if live.is_empty() {
            // First live instance installs the handlers and saves the actions
            // they replace. A partial failure restores the already-installed
            // ones before returning.
            let saved = install_handlers()?;
            *lock(&ORIGINAL_ACTIONS) = Some(saved);
        }
        live.push(write_fd);
        WRITE_FD.store(write_fd, Ordering::SeqCst);
        drop(live);

        Ok(Self {
            read,
            write,
            pending: None,
            chld: false,
        })
    }

    /// Read end for the poll set.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.read.as_fd()
    }

    /// Pending restart/exit action, if any.
    pub fn pending(&self) -> Option<Pending> {
        self.pending
    }

    /// Clears the last restart/exit action after a session consumed it.
    pub fn clear_pending(&mut self) {
        self.pending = None;
    }

    /// True while a child exit still needs a `waitpid(-1, WNOHANG)` pass.
    pub fn chld(&self) -> bool {
        self.chld
    }

    /// Drains every queued signal byte. Nonblocking: `EAGAIN` means the pipe is
    /// empty. `SIGCHLD` only raises `chld`; it never overrides a restart/exit
    /// action, matching C's separate child handler.
    pub fn drain(&mut self) -> io::Result<Drained> {
        let mut drained = Drained::default();
        let mut buffer = [0u8; 64];
        loop {
            // SAFETY: `read` writes at most `buffer.len()` bytes into a valid
            // buffer and the fd is a live nonblocking pipe read end.
            let count =
                unsafe { libc::read(self.read.as_raw_fd(), buffer.as_mut_ptr().cast(), 64) };
            if count > 0 {
                for byte in &buffer[..count as usize] {
                    match *byte as libc::c_int {
                        libc::SIGUSR1 => {
                            self.pending = Some(Pending::Restart);
                            drained.pending = Some(Pending::Restart);
                        }
                        libc::SIGUSR2 => {
                            self.pending = Some(Pending::Reexec);
                            drained.pending = Some(Pending::Reexec);
                        }
                        libc::SIGINT | libc::SIGTERM | libc::SIGHUP => {
                            self.pending = Some(Pending::Terminate);
                            drained.pending = Some(Pending::Terminate);
                        }
                        libc::SIGCHLD => {
                            self.chld = true;
                            drained.chld = true;
                        }
                        _ => {}
                    }
                }
                continue;
            }
            if count == 0 {
                break;
            }
            let error = io::Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::EAGAIN) => break,
                Some(libc::EINTR) => continue,
                _ => return Err(error),
            }
        }
        Ok(drained)
    }

    /// Mimics C `emit_self_restart`: queue a `SIGUSR1` for this process.
    ///
    /// Used when a compositor appears or the root window is reconfigured.
    /// `kill(getpid(), SIGUSR1)` reaches the same code path as an external
    /// signal, including the self-pipe write.
    pub fn emit_restart() {
        // SAFETY: `getpid` has no preconditions and `kill` only signals this
        // process; the installed handler writes the self-pipe.
        unsafe {
            libc::kill(libc::getpid(), libc::SIGUSR1);
        }
    }

    /// Keeps the caller-owned X connection fd out of a `SIGUSR2` re-exec.
    ///
    /// The old X connection must close during `execvp`, otherwise the X server
    /// keeps the previous panel windows alive and the re-executed image would
    /// see two sets of panels.
    pub fn set_close_on_exec(fd: i32) -> io::Result<()> {
        set_cloexec(fd)
    }

    /// The write fd used by the handler. Kept alive by `self`.
    pub fn write_fd(&self) -> i32 {
        self.write.as_raw_fd()
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        let own = self.write.as_raw_fd();
        let mut live = lock(&LIVE_WRITE_FDS);
        if let Some(position) = live.iter().position(|fd| *fd == own) {
            live.remove(position);
        }
        // Only the active instance may change the handler's target. The
        // compare-exchange leaves another newer instance untouched.
        let next = live.last().copied().unwrap_or(-1);
        let _ = WRITE_FD.compare_exchange(own, next, Ordering::SeqCst, Ordering::SeqCst);

        if live.is_empty()
            && let Some(actions) = lock(&ORIGINAL_ACTIONS).take()
        {
            // Restore while holding the live-list lock so a concurrent install
            // cannot publish its handlers between our check and restore.
            for (signal, action) in actions.iter().rev() {
                // SAFETY: `action` is the exact SigAction previously returned
                // by sigaction for this signal.
                let _ = unsafe { sigaction(*signal, action) };
            }
        }
    }
}

/// Installs the six handlers, returning the previous actions.
fn install_handlers() -> io::Result<Vec<(Signal, SigAction)>> {
    let action = SigAction::new(
        SigHandler::Handler(handler),
        SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    let mut saved = Vec::with_capacity(HANDLED.len());
    for signal in HANDLED {
        // SAFETY: `handler` has the required `extern "C" fn(c_int)`
        // signature and only performs an atomic load and `write(2)`.
        match unsafe { sigaction(signal, &action) } {
            Ok(previous) => saved.push((signal, previous)),
            Err(error) => {
                for (installed, previous) in saved.iter().rev() {
                    // SAFETY: `previous` came from sigaction for this signal.
                    let _ = unsafe { sigaction(*installed, previous) };
                }
                return Err(error.into());
            }
        }
    }
    Ok(saved)
}

/// `sigprocmask(SIG_UNBLOCK, ...)` for the six handled signals.
fn unblock_signals() -> io::Result<()> {
    // SAFETY: `sigemptyset`/`sigaddset`/`sigprocmask` only touch the local
    // `sigset_t` and the calling thread's signal mask.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        if libc::sigemptyset(&mut set) != 0 {
            return Err(io::Error::last_os_error());
        }
        for signal in HANDLED {
            if libc::sigaddset(&mut set, signal as libc::c_int) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if libc::sigprocmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// `pipe2(O_NONBLOCK | O_CLOEXEC)`.
fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0i32; 2];
    // SAFETY: `pipe2` writes two fds into the valid two-element array.
    let result = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `pipe2` returned two fresh owned fds.
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

fn set_cloexec(fd: i32) -> io::Result<()> {
    // SAFETY: `fcntl` only reads and updates flags on the caller-owned fd.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above; `F_SETFD` sets the close-on-exec bit.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Installs the panic hook that writes a crash report.
///
/// With `RUST_BACKTRACE` set, appends the panic location, message and a forced
/// backtrace to `$HOME/.tint2-crash.log`; the default hook still prints the
/// panic to stderr. C's `BACKTRACE_ON_SIGNAL` crash handler is a debug-only
/// build in this rewrite, so this covers the plan's panic requirement.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        if std::env::var_os("RUST_BACKTRACE").is_none() {
            return;
        }
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let path = std::path::PathBuf::from(home).join(".tint2-crash.log");
        let backtrace = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>");
        let report = format!(
            "tint2 panic: {info}\nthread: {name}\n\n{backtrace}\n",
            info = info
        );
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(report.as_bytes());
        }
    }));
}

/// Serializes tests that touch the process-global signal handlers and write
/// fd, including tests in other modules of this crate.
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn wait_drain(signals: &mut Signals, timeout: Duration) -> Drained {
        let deadline = Instant::now() + timeout;
        loop {
            let drained = signals.drain().unwrap();
            if drained.any() {
                return drained;
            }
            assert!(Instant::now() < deadline, "signal was not delivered");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn usr1_is_reported_as_restart() {
        let _guard = test_lock();
        let mut signals = Signals::install().unwrap();
        // SAFETY: the test installed the handler; raising a signal for this
        // process only runs it.
        unsafe { libc::raise(libc::SIGUSR1) };
        assert_eq!(
            wait_drain(&mut signals, Duration::from_secs(2)).pending,
            Some(Pending::Restart)
        );
        assert_eq!(signals.pending(), Some(Pending::Restart));
    }

    #[test]
    fn ignored_signals_do_not_change_pending() {
        let _guard = test_lock();
        let mut signals = Signals::install().unwrap();
        // SAFETY: see `usr1_is_reported_as_restart`.
        unsafe { libc::raise(libc::SIGCHLD) };
        let drained = wait_drain(&mut signals, Duration::from_secs(2));
        assert!(drained.chld);
        assert_eq!(drained.pending, None);
        assert_eq!(signals.pending(), None);
    }

    #[test]
    fn last_pending_signal_wins() {
        let _guard = test_lock();
        let mut signals = Signals::install().unwrap();
        // SAFETY: see `usr1_is_reported_as_restart`.
        unsafe {
            libc::raise(libc::SIGUSR1);
            libc::raise(libc::SIGTERM);
        }
        let drained = wait_drain(&mut signals, Duration::from_secs(2));
        assert_eq!(drained.pending, Some(Pending::Terminate));
        assert_eq!(signals.pending(), Some(Pending::Terminate));
    }

    #[test]
    fn drop_restores_original_handlers_and_instances_coexist() {
        let _guard = test_lock();

        fn raw_action(signal: libc::c_int) -> libc::sigaction {
            // SAFETY: a null new action only queries the current disposition.
            unsafe {
                let mut old: libc::sigaction = std::mem::zeroed();
                assert_eq!(libc::sigaction(signal, std::ptr::null(), &mut old), 0);
                old
            }
        }
        assert_eq!(
            raw_action(libc::SIGTERM).sa_sigaction,
            libc::SIG_DFL,
            "test process starts with SIGTERM at its default disposition"
        );

        let signals1 = Signals::install().unwrap();
        assert_ne!(raw_action(libc::SIGTERM).sa_sigaction, libc::SIG_DFL);
        let mut signals2 = Signals::install().unwrap();

        // Dropping the older instance must not disable the newer one.
        drop(signals1);
        assert_ne!(raw_action(libc::SIGTERM).sa_sigaction, libc::SIG_DFL);
        // SAFETY: the remaining instance installed the handler.
        unsafe { libc::raise(libc::SIGUSR1) };
        assert_eq!(
            wait_drain(&mut signals2, Duration::from_secs(2)).pending,
            Some(Pending::Restart)
        );

        drop(signals2);
        for signal in [libc::SIGUSR1, libc::SIGTERM, libc::SIGCHLD] {
            assert_eq!(
                raw_action(signal).sa_sigaction,
                libc::SIG_DFL,
                "signal {signal} was not restored after the last Signals drop"
            );
        }
    }

    #[test]
    fn emit_restart_goes_through_the_pipe() {
        let _guard = test_lock();
        let mut signals = Signals::install().unwrap();
        Signals::emit_restart();
        assert_eq!(
            wait_drain(&mut signals, Duration::from_secs(2)).pending,
            Some(Pending::Restart)
        );
    }

    #[test]
    fn draining_an_empty_pipe_is_nonblocking() {
        let _guard = test_lock();
        let mut signals = Signals::install().unwrap();
        assert_eq!(signals.drain().unwrap(), Drained::default());
        assert!(signals.write_fd() >= 0);
    }
}
