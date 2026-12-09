//! Command execution, ported from C `src/util/common.c::tint_exec`.
//!
//! The executor never touches the parent environment: all `TINT2_*` values
//! are set on the child's [`Command`] only. C instead `setenv`s and unsets in
//! the parent around `fork`; per-child env is the safer equivalent.
//!
//! If an area is given, the child receives the C button geometry contract:
//! `TINT2_CONFIG`, `TINT2_BUTTON_X/Y/W/H`,
//! `TINT2_BUTTON_ALIGNED_X/Y/X1/Y1/X2/Y2` and
//! `TINT2_BUTTON_PANEL_X1/Y1/X2/Y2`. `extra_env` is applied last so callers
//! can override anything (for example `EXECP_*` and test `$OUT` sinks).
//!
//! The executor owns the [`Children`] registry and registers every pid it
//! spawns (`OnExit::None` by default, or the callback passed to
//! [`Executor::spawn_with_on_exit`]).
//!
//! Executables are resolved to an absolute path against the child's working
//! directory before the fork (`resolve_program`), so a relative `PATH` entry
//! cannot be reinterpreted against a different directory at `exec` time.
//!
//! # `PATH` and executable resolution
//!
//! Empty and relative `PATH` components are resolved against the *target
//! child's* cwd (the `cwd` passed to `spawn`, or the parent cwd when `None`).
//! This is `execvp`-compatible and deliberate, but it means the caller's cwd
//! choice influences lookup. tint2's own helpers (`sh`,
//! `x-terminal-emulator`) use the same lookup, so they inherit that behavior.
//! If a child cwd can ever become untrusted, prefer an absolute `PATH` or
//! reject the spawn instead of relying on this resolution.
//!
//! A check-to-exec TOCTOU window remains: `resolve_program` verifies the
//! candidate at one moment, and the file can still be replaced or have its
//! permissions changed before `exec` (the absolute path only removes the
//! cwd-reinterpretation part of the race).
//!
//! # Descriptor strategy
//!
//! C closes every descriptor above stdio in the forked child
//! (`close_all_fds`). Here the parent marks descriptors >= 3 `FD_CLOEXEC`
//! immediately before [`Command::spawn`] instead (raw
//! `close_range(..., CLOSE_RANGE_CLOEXEC)` with an `fcntl` fallback). A
//! successful `exec` closes them exactly like C, but std's exec-error channel,
//! created inside `spawn` after the marking, stays usable, so a failed `exec`
//! returns `Err` from `spawn` and the terminal fallback can run. The only
//! divergence is that the child briefly inherits the (already cloexec)
//! descriptors between `fork` and `exec`; `pre_exec` opens nothing.
//!
//! The marking is process-global and persists in the parent:
//!
//! - C and the plan include a SIGUSR2 self re-exec. Any future self-exec, or
//!   a child expected to keep a descriptor, must clear `FD_CLOEXEC` on the
//!   descriptors it needs or replace this with a scoped marking strategy.
//! - The fast path (`close_range` with `CLOSE_RANGE_CLOEXEC`) is constant
//!   time. Fallbacks are a `/proc/self/fd` scan and a
//!   `sysconf(_SC_OPEN_MAX)` `fcntl` loop. That loop has no arbitrary cap: on
//!   a host with a very large soft limit and no `close_range`, it runs to the
//!   reported limit (bounded only by `c_int::MAX`), so it can be slow; this
//!   matches C's `close_all_fds` bound but is a residual cost, not the
//!   primary path.
//!
//! # Security: `extra_env` is privileged
//!
//! `extra_env` is applied last and can override `PATH`, `LD_PRELOAD`,
//! `LD_LIBRARY_PATH`, `HOME`, `TINT2_*` and every other variable. Callers may
//! use only a fixed set of tint2-chosen variable *names* (for example
//! `EXECP_*`, plus `OUT`/markers in tests) with trusted or validated values.
//! Never forward a desktop-entry key/value map, raw config text, or any other
//! untrusted data into it: an attacker-chosen name could override `PATH` or
//! `LD_PRELOAD`. The child also inherits the full parent environment,
//! including agent/display credentials, exactly like C's `fork`/`exec`;
//! `extra_env` only adds or overrides entries on top. NUL in an environment
//! name or value is rejected by std with [`io::ErrorKind::InvalidInput`].

use std::cell::RefCell;
use std::ffi::OsString;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use tint2_core::log::DEBUG_EXECUTORS;
use tint2_core::tint2_log;
use tint2_x11::X11;

use crate::children::{Children, OnExit};
use crate::runtime::startup::StartupRuntime;

/// Every `TINT2_BUTTON_*` name from C `tint_exec`.
const BUTTON_ENV_NAMES: [&str; 14] = [
    "TINT2_BUTTON_X",
    "TINT2_BUTTON_Y",
    "TINT2_BUTTON_W",
    "TINT2_BUTTON_H",
    "TINT2_BUTTON_ALIGNED_X",
    "TINT2_BUTTON_ALIGNED_Y",
    "TINT2_BUTTON_ALIGNED_X1",
    "TINT2_BUTTON_ALIGNED_Y1",
    "TINT2_BUTTON_ALIGNED_X2",
    "TINT2_BUTTON_ALIGNED_Y2",
    "TINT2_BUTTON_PANEL_X1",
    "TINT2_BUTTON_PANEL_Y1",
    "TINT2_BUTTON_PANEL_X2",
    "TINT2_BUTTON_PANEL_Y2",
];

/// One panel area's geometry, as expanded by C `tint_exec` before it sets the
/// `TINT2_BUTTON_*` variables.
///
/// `x`/`y` are the click coordinates **relative to the area** (C passes the
/// event position minus the area origin) and `w`/`h` are the area size. Every
/// `aligned_*`/`panel_*` value is an absolute root-window coordinate. The
/// executor only formats these values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AreaContext {
    /// Area-local click x (C `TINT2_BUTTON_X`).
    pub x: i32,
    /// Area-local click y (C `TINT2_BUTTON_Y`).
    pub y: i32,
    /// Area width (C `TINT2_BUTTON_W`).
    pub w: i32,
    /// Area height (C `TINT2_BUTTON_H`).
    pub h: i32,
    pub aligned_x: i32,
    pub aligned_y: i32,
    pub aligned_x1: i32,
    pub aligned_y1: i32,
    pub aligned_x2: i32,
    pub aligned_y2: i32,
    pub panel_x1: i32,
    pub panel_y1: i32,
    pub panel_x2: i32,
    pub panel_y2: i32,
}

/// A launched command with captured stdout/stderr, used by the execp
/// refresh. The pid is already registered in [`Executor::children`].
///
/// The parent read ends are `O_NONBLOCK` and `FD_CLOEXEC`; the child is a
/// session/process-group leader (`setsid`), so cleanup can `killpg` it.
#[derive(Debug)]
pub struct CapturedChild {
    pub pid: u32,
    pub stdout: OwnedFd,
    pub stderr: OwnedFd,
}

/// The values for [`BUTTON_ENV_NAMES`], in the same order.
fn button_environment(area: &AreaContext) -> [(&'static str, i32); 14] {
    [
        ("TINT2_BUTTON_X", area.x),
        ("TINT2_BUTTON_Y", area.y),
        ("TINT2_BUTTON_W", area.w),
        ("TINT2_BUTTON_H", area.h),
        ("TINT2_BUTTON_ALIGNED_X", area.aligned_x),
        ("TINT2_BUTTON_ALIGNED_Y", area.aligned_y),
        ("TINT2_BUTTON_ALIGNED_X1", area.aligned_x1),
        ("TINT2_BUTTON_ALIGNED_Y1", area.aligned_y1),
        ("TINT2_BUTTON_ALIGNED_X2", area.aligned_x2),
        ("TINT2_BUTTON_ALIGNED_Y2", area.aligned_y2),
        ("TINT2_BUTTON_PANEL_X1", area.panel_x1),
        ("TINT2_BUTTON_PANEL_Y1", area.panel_y1),
        ("TINT2_BUTTON_PANEL_X2", area.panel_x2),
        ("TINT2_BUTTON_PANEL_Y2", area.panel_y2),
    ]
}

/// Launches commands the way C `tint_exec` does.
pub struct Executor {
    pub config_path: String,
    children: Children,
    startup: Option<Rc<RefCell<StartupRuntime>>>,
}

impl std::fmt::Debug for Executor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Executor")
            .field("config_path", &self.config_path)
            .field("startup", &self.startup.is_some())
            .finish_non_exhaustive()
    }
}

impl Executor {
    pub fn new(config_path: impl Into<String>) -> Self {
        Self {
            config_path: config_path.into(),
            children: Children::new(),
            startup: None,
        }
    }

    /// Enables the Task 38 startup-notification sender for this session.
    ///
    /// `startup_notifications = 0` (the C default) leaves the executor
    /// without a runtime, so `spawn` ignores the per-action flag exactly like
    /// C's `if (startup_notifications && startup_notification && time)`.
    pub fn set_startup(&mut self, x11: Rc<X11>, enabled: bool) {
        self.startup = enabled.then(|| Rc::new(RefCell::new(StartupRuntime::new(x11, true))));
    }

    /// The shared tracker, for the event loop's window-match and timeout
    /// checks.
    pub fn startup_handle(&self) -> Option<Rc<RefCell<StartupRuntime>>> {
        self.startup.clone()
    }

    /// Registers one launch and returns the `DESKTOP_STARTUP_ID` value.
    fn start_startup(
        &self,
        startup_notification: bool,
        name: &str,
        binary: &str,
    ) -> Option<String> {
        let runtime = self.startup.as_ref()?;
        if !startup_notification {
            return None;
        }
        runtime
            .borrow_mut()
            .begin(Instant::now(), None, name, binary, None, None)
    }

    fn attach_startup_pid(&self, startup_id: Option<&str>, pid: u32) {
        if let (Some(id), Some(runtime)) = (startup_id, self.startup.as_ref()) {
            runtime.borrow_mut().attach_pid(id, pid);
        }
    }

    /// Spawns `command` and returns its pid, registering it with
    /// [`OnExit::None`]. Only the empty string is rejected with
    /// [`io::ErrorKind::InvalidInput`], matching C's `return -1` for
    /// `!command || strlen(command) == 0`; whitespace-only commands are valid
    /// and run through `sh -c`.
    ///
    /// `terminal` runs the command through `x-terminal-emulator -e` first and
    /// falls back to `sh -c` when the terminal is missing. `tooltip` names the
    /// startup notification and `startup_notification` requests one; both are
    /// only effective when the session was created with
    /// [`Executor::set_startup`] (`startup_notifications = 1`).
    ///
    /// `extra_env` is applied last and is a privileged internal API (it can
    /// override `PATH`, `LD_PRELOAD`, ...): fixed tint2-chosen names and
    /// trusted values only; see the module security note.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        &mut self,
        command: &str,
        cwd: Option<&str>,
        tooltip: Option<&str>,
        area: Option<&AreaContext>,
        terminal: bool,
        startup_notification: bool,
        extra_env: Option<&[(&str, &str)]>,
    ) -> io::Result<u32> {
        self.spawn_inner(
            command,
            cwd,
            tooltip,
            area,
            terminal,
            startup_notification,
            extra_env,
            OnExit::None,
        )
    }

    /// [`Executor::spawn`] with an explicit completion callback. Task 18 uses
    /// it for execp refreshes and Task 38 for startup notifications.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_on_exit(
        &mut self,
        command: &str,
        cwd: Option<&str>,
        tooltip: Option<&str>,
        area: Option<&AreaContext>,
        terminal: bool,
        startup_notification: bool,
        extra_env: Option<&[(&str, &str)]>,
        on_exit: OnExit,
    ) -> io::Result<u32> {
        self.spawn_inner(
            command,
            cwd,
            tooltip,
            area,
            terminal,
            startup_notification,
            extra_env,
            on_exit,
        )
    }

    /// Spawns a program and arguments directly, without a shell.
    ///
    /// This is the external XDND drop path: a launcher's `Exec` is tokenized by
    /// the caller and field codes become literal argv elements, so URI
    /// metacharacters can never reach a shell parser. `cwd`, terminal wrapping,
    /// startup-notification bookkeeping, environment and child registration are
    /// the same as [`Executor::spawn`].
    ///
    /// `terminal` runs `x-terminal-emulator -e <argv...>`; there is no shell
    /// fallback because that would reintroduce string concatenation.
    pub fn spawn_argv(
        &mut self,
        argv: &[String],
        cwd: Option<&str>,
        terminal: bool,
        startup_notification: bool,
        extra_env: Option<&[(&str, &str)]>,
    ) -> io::Result<u32> {
        if argv.is_empty() || argv[0].is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty argv"));
        }
        let startup_id = self.start_startup(startup_notification, &argv[0], &argv.join(" "));
        let path_override = extra_env.and_then(|pairs| {
            pairs
                .iter()
                .rev()
                .find(|(name, _)| *name == "PATH")
                .map(|(_, value)| *value)
        });
        let child = if terminal {
            self.spawn_argv_terminal(argv, cwd, extra_env, path_override, startup_id.as_deref())?
        } else {
            self.spawn_argv_direct(argv, cwd, extra_env, path_override, startup_id.as_deref())?
        };
        let pid = child.id();
        self.attach_startup_pid(startup_id.as_deref(), pid);
        self.children.register(pid, OnExit::None);
        Ok(pid)
    }

    fn spawn_argv_direct(
        &self,
        argv: &[String],
        cwd: Option<&str>,
        extra_env: Option<&[(&str, &str)]>,
        path_override: Option<&str>,
        startup_id: Option<&str>,
    ) -> io::Result<Child> {
        let program = resolve_program(&argv[0], cwd, path_override)?;
        let mut command_line = Command::new(program);
        command_line.args(&argv[1..]);
        self.configure(&mut command_line, cwd, None, extra_env, startup_id);
        mark_extra_fds_cloexec();
        command_line.spawn()
    }

    fn spawn_argv_terminal(
        &self,
        argv: &[String],
        cwd: Option<&str>,
        extra_env: Option<&[(&str, &str)]>,
        path_override: Option<&str>,
        startup_id: Option<&str>,
    ) -> io::Result<Child> {
        let program = resolve_program("x-terminal-emulator", cwd, path_override)?;
        let mut command_line = Command::new(program);
        command_line.arg("-e").args(argv);
        self.configure(&mut command_line, cwd, None, extra_env, startup_id);
        mark_extra_fds_cloexec();
        command_line.spawn()
    }

    /// Reaps exited children through the owned registry. Main-event-loop only:
    /// `Children::reap` allocates and must not be called from a signal handler.
    pub fn reap(&mut self) -> Vec<(u32, OnExit, ExitStatus)> {
        self.children.reap()
    }

    /// Spawns `command` through `sh -c` with piped stdout/stderr, for C
    /// `execplugin.c`'s refresh child (Task 18).
    ///
    /// `on_exit` is registered in [`Executor::children`]; the panel's single
    /// reaper dispatches it. The parent read ends are set nonblocking before
    /// returning. stdin is inherited like C; the child gets no extra
    /// environment beyond `TINT2_CONFIG` and `extra_env` (C sets `EXECP_*`
    /// only for click commands, which use [`Executor::spawn_with_on_exit`]).
    ///
    /// # Error cleanup
    ///
    /// If the child starts but a parent pipe setup step fails, the child is
    /// registered as [`OnExit::None`] and `SIGKILL`ed. Collection therefore
    /// depends on the owner's shared reaper: dropping the [`Executor`] before
    /// a reap can leave a zombie until process exit.
    pub fn spawn_captured(
        &mut self,
        command: &str,
        extra_env: Option<&[(&str, &str)]>,
        on_exit: OnExit,
    ) -> io::Result<CapturedChild> {
        if command.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
        }
        let path_override = extra_env.and_then(|pairs| {
            pairs
                .iter()
                .rev()
                .find(|(name, _)| *name == "PATH")
                .map(|(_, value)| *value)
        });
        let program = resolve_program("sh", None, path_override)?;
        let mut command_line = Command::new(program);
        command_line.arg("-c").arg(command);
        self.configure(&mut command_line, None, None, extra_env, None);
        command_line
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        mark_extra_fds_cloexec();
        let mut child = command_line.spawn()?;
        let pid = child.id();
        let stdout: OwnedFd = match child.stdout.take() {
            Some(stdout) => stdout.into(),
            None => {
                // The child is already running but the pipe handle is missing
                // (a std invariant violation): register so the single reaper
                // collects it, kill it, and report.
                self.children.register(pid, OnExit::None);
                // SAFETY: `pid` names our own freshly spawned child.
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
                }
                return Err(io::Error::other("captured stdout pipe is missing"));
            }
        };
        let stderr: OwnedFd = match child.stderr.take() {
            Some(stderr) => stderr.into(),
            None => {
                self.children.register(pid, OnExit::None);
                // SAFETY: `pid` names our own freshly spawned child.
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
                }
                return Err(io::Error::other("captured stderr pipe is missing"));
            }
        };
        if let Err(error) =
            set_nonblocking_cloexec(&stdout).and_then(|()| set_nonblocking_cloexec(&stderr))
        {
            // Register first so the single reaper can collect the SIGKILLed
            // child; dropping the pipe OwnedFds closes the parent ends.
            self.children.register(pid, OnExit::None);
            // SAFETY: `pid` names our own freshly spawned child.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
            return Err(error);
        }
        self.children.register(pid, on_exit);
        Ok(CapturedChild {
            pid,
            stdout,
            stderr,
        })
    }

    /// Read access to the owned child registry.
    pub fn children(&self) -> &Children {
        &self.children
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_inner(
        &mut self,
        command: &str,
        cwd: Option<&str>,
        tooltip: Option<&str>,
        area: Option<&AreaContext>,
        terminal: bool,
        startup_notification: bool,
        extra_env: Option<&[(&str, &str)]>,
        on_exit: OnExit,
    ) -> io::Result<u32> {
        if command.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty command"));
        }
        let startup_id =
            self.start_startup(startup_notification, tooltip.unwrap_or(command), command);

        let path_override = extra_env.and_then(|pairs| {
            pairs
                .iter()
                .rev()
                .find(|(name, _)| *name == "PATH")
                .map(|(_, value)| *value)
        });
        let child = if terminal {
            tint2_log!("executing in x-terminal-emulator: {command}");
            match self.spawn_in_terminal(
                command,
                cwd,
                area,
                extra_env,
                path_override,
                startup_id.as_deref(),
            ) {
                Ok(child) => child,
                Err(error) => {
                    tint2_log!(
                        "could not execute command in x-terminal-emulator: {command}, executting in shell"
                    );
                    note_terminal_spawn_error(&error);
                    self.spawn_shell(
                        command,
                        cwd,
                        area,
                        extra_env,
                        path_override,
                        startup_id.as_deref(),
                    )?
                }
            }
        } else {
            self.spawn_shell(
                command,
                cwd,
                area,
                extra_env,
                path_override,
                startup_id.as_deref(),
            )?
        };

        // Dropping `Child` intentionally does not wait or kill; the process
        // keeps running and the registry reaps it (C does not wait either).
        let pid = child.id();
        self.attach_startup_pid(startup_id.as_deref(), pid);
        self.children.register(pid, on_exit);
        Ok(pid)
    }

    fn spawn_shell(
        &self,
        command: &str,
        cwd: Option<&str>,
        area: Option<&AreaContext>,
        extra_env: Option<&[(&str, &str)]>,
        path_override: Option<&str>,
        startup_id: Option<&str>,
    ) -> io::Result<Child> {
        let program = resolve_program("sh", cwd, path_override)?;
        let mut command_line = Command::new(program);
        command_line.arg("-c").arg(command);
        self.configure(&mut command_line, cwd, area, extra_env, startup_id);
        mark_extra_fds_cloexec();
        command_line.spawn()
    }

    fn spawn_in_terminal(
        &self,
        command: &str,
        cwd: Option<&str>,
        area: Option<&AreaContext>,
        extra_env: Option<&[(&str, &str)]>,
        path_override: Option<&str>,
        startup_id: Option<&str>,
    ) -> io::Result<Child> {
        let words = shell_words::split(command)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        // C uses `wordexp`, which also expands `$VAR`; the plan chose
        // `shell_words`, which only tokenizes and strips quotes. The terminal
        // receives the literal words.
        let program = resolve_program("x-terminal-emulator", cwd, path_override)?;
        let mut command_line = Command::new(program);
        command_line.arg("-e").args(words);
        self.configure(&mut command_line, cwd, area, extra_env, startup_id);
        mark_extra_fds_cloexec();
        command_line.spawn()
    }
}

/// Appends the OS-level reason for a terminal spawn failure on its own debug
/// line; C only prints the two command lines.
fn note_terminal_spawn_error(error: &io::Error) {
    if DEBUG_EXECUTORS.load(Ordering::Relaxed) {
        tint2_log!("x-terminal-emulator exec failed: {error}");
    }
}

impl Executor {
    /// Applies the shared child environment and process setup.
    fn configure(
        &self,
        command: &mut Command,
        cwd: Option<&str>,
        area: Option<&AreaContext>,
        extra_env: Option<&[(&str, &str)]>,
        startup_id: Option<&str>,
    ) {
        command.env("TINT2_CONFIG", &self.config_path);
        // The button contract exists only when an area is given: remove any
        // inherited `TINT2_BUTTON_*` first so a parent sentinel cannot leak
        // into an area-less child.
        for name in BUTTON_ENV_NAMES {
            command.env_remove(name);
        }
        // `sn_launcher_context_setup_child_process` sets this only in the
        // child; removing it first keeps a parent value from leaking into a
        // launch that did not request startup notification.
        command.env_remove("DESKTOP_STARTUP_ID");
        if let Some(startup_id) = startup_id {
            command.env("DESKTOP_STARTUP_ID", startup_id);
        }
        if let Some(area) = area {
            for (name, value) in button_environment(area) {
                command.env(name, value.to_string());
            }
        }
        // Applied last: overrides the contract, like C's execp/desktop-entry
        // extra environment.
        if let Some(extra_env) = extra_env {
            for (name, value) in extra_env {
                command.env(name, value);
            }
        }
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        command
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        // No `process_group(0)`: C calls `setsid()` instead, and std applies
        // the pgroup before `pre_exec`, which would make setsid fail with
        // EPERM. The session created in `child_setup` also creates the
        // process group, so the child is isolated from terminal signals.
        // SAFETY: `child_setup` only calls async-signal-safe libc functions
        // and performs no allocation, locking or Rust panic. It runs after
        // std's fork and before exec.
        unsafe {
            command.pre_exec(child_setup);
        }
    }
}

/// Runs in the forked child, between `fork` and `exec`.
///
/// C's child does `setsid()`, `chdir()` (handled by std's `current_dir`),
/// `close_all_fds()` and `reset_signals()`. Descriptor closing moved to the
/// parent as `FD_CLOEXEC` marking (`mark_extra_fds_cloexec`), because closing
/// std's exec-error socket here would hide `exec` failures from `spawn()`.
fn child_setup() -> io::Result<()> {
    // SAFETY: the calls below are async-signal-safe syscalls on the forked
    // child. The child is not a process-group leader (no setpgid is applied),
    // so `setsid` succeeds and makes it a session and process-group leader;
    // its pid is the new session id. A failure is ignored like C's, which
    // also does not check the return value.
    unsafe {
        libc::setsid();
        reset_signals();
    }
    Ok(())
}

/// Resets every catchable signal to its default action and clears the signal
/// mask. No allocation: this runs in the forked child.
fn reset_signals() {
    // SAFETY: `zeroed` is valid for `sigaction` (all-zero with SIG_DFL set
    // below), `sigemptyset`/`sigaction`/`sigprocmask` are async-signal-safe.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = libc::SIG_DFL;
        action.sa_flags = 0;
        libc::sigemptyset(&mut action.sa_mask);
        // Linux signal numbers are 1..=64 (glibc's NSIG is 65); libc does not
        // export NSIG for linux-gnu. Signals outside a process's range make
        // sigaction return EINVAL, which is ignored like SIGKILL/SIGSTOP.
        for signal in 1..=64 {
            // SIGKILL and SIGSTOP cannot be changed; ignore their EINVAL.
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
        let mut empty: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut empty);
        libc::sigprocmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut());
    }
}

/// Marks every descriptor above stdio `FD_CLOEXEC` in the parent, immediately
/// before [`Command::spawn`].
///
/// C's child calls `close_all_fds`; doing that in `pre_exec` would also close
/// std's exec-error channel and hide `exec` failures. `FD_CLOEXEC` gives the
/// same result on a successful `exec` (the kernel closes the descriptors)
/// while leaving the error channel reportable on failure.
///
/// The raw `close_range` syscall with `CLOSE_RANGE_CLOEXEC` is used when the
/// kernel supports it (Linux >= 5.11); older kernels return `ENOSYS`/`EINVAL`
/// and fall through to per-descriptor `fcntl`. Calling the syscall directly
/// (not glibc's wrapper) keeps glibc < 2.34 working. The flags remain set in
/// the parent after the spawn; only future children are affected.
fn mark_extra_fds_cloexec() {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `syscall` is a plain wrapper; CLOSE_RANGE_CLOEXEC only flips
        // FD_CLOEXEC, it does not close anything.
        let result = unsafe {
            libc::syscall(
                libc::SYS_close_range,
                3 as libc::c_long,
                libc::c_uint::MAX as libc::c_long,
                libc::CLOSE_RANGE_CLOEXEC as libc::c_long,
            )
        };
        if result == 0 {
            return;
        }
    }
    if mark_fds_from_proc() {
        return;
    }
    mark_fds_with_open_max();
}

/// Fallback: mark every descriptor listed in `/proc/self/fd`. Returns `false`
/// when `/proc` is unavailable so the caller can use `sysconf`.
fn mark_fds_from_proc() -> bool {
    let Ok(entries) = std::fs::read_dir("/proc/self/fd") else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(fd) = entry.file_name().to_string_lossy().parse::<libc::c_int>() else {
            continue;
        };
        mark_fd_cloexec(fd);
    }
    true
}

/// Last-resort fallback: C `close_all_fds`'s `sysconf(_SC_OPEN_MAX)` bound.
fn mark_fds_with_open_max() {
    // SAFETY: `sysconf` is a read-only query; `mark_fd_cloexec` ignores EBADF.
    unsafe {
        let open_max = libc::sysconf(libc::_SC_OPEN_MAX);
        let max = if open_max > 3 && open_max <= libc::c_int::MAX as libc::c_long {
            open_max as libc::c_int
        } else {
            1024
        };
        for fd in 3..max {
            mark_fd_cloexec(fd);
        }
    }
}

fn mark_fd_cloexec(fd: libc::c_int) {
    if fd < 3 {
        return;
    }
    // SAFETY: `fcntl` only reads/writes flags on the descriptor; EBADF is
    // ignored, matching C's blind `close` loop over possibly-unused fds.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
            libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
}

/// Sets `O_NONBLOCK` and `FD_CLOEXEC` on a captured pipe read end.
///
/// C `execplugin.c` does `fcntl(fd, F_SETFL, O_NONBLOCK | F_GETFL)` for both
/// parent read ends. `FD_CLOEXEC` keeps later children from inheriting them.
fn set_nonblocking_cloexec(fd: &OwnedFd) -> io::Result<()> {
    let raw = fd.as_raw_fd();
    // SAFETY: `fcntl` only reads/writes flags on our own valid descriptor.
    unsafe {
        let status = libc::fcntl(raw, libc::F_GETFL);
        if status == -1 {
            return Err(io::Error::last_os_error());
        }
        if libc::fcntl(raw, libc::F_SETFL, status | libc::O_NONBLOCK) == -1 {
            return Err(io::Error::last_os_error());
        }
        let flags = libc::fcntl(raw, libc::F_GETFD);
        if flags == -1 {
            return Err(io::Error::last_os_error());
        }
        if libc::fcntl(raw, libc::F_SETFD, flags | libc::FD_CLOEXEC) == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Resolves `program` to an absolute executable path for the child.
///
/// `cwd` is the child's working directory (from `Command::current_dir`), or
/// `None` to use the parent's working directory. It is the base for relative
/// program paths and for relative or empty `PATH` components, matching
/// `execvp` (an empty component means the current directory). Returning an
/// absolute path prevents `exec` from resolving a relative entry against a
/// different directory.
///
/// `PATH` comes from `path_override` (the final `extra_env` `PATH`) or the
/// parent; an unset `PATH` uses the POSIX default `/bin:/usr/bin`. A program
/// found nowhere yields [`io::ErrorKind::NotFound`]; a program that exists
/// but is not executable yields [`io::ErrorKind::PermissionDenied`].
fn resolve_program(
    program: &str,
    cwd: Option<&str>,
    path_override: Option<&str>,
) -> io::Result<PathBuf> {
    let base = child_base_dir(cwd)?;
    let program_path = Path::new(program);
    if program_path.is_absolute() {
        return executable_or_error(program_path.to_path_buf(), program);
    }
    if program.contains('/') {
        // Contains a slash: execvp does not search PATH.
        return executable_or_error(base.join(program_path), program);
    }
    let path = match path_override {
        Some(value) => OsString::from(value),
        None => std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/bin:/usr/bin")),
    };
    let mut saw_non_executable = false;
    for directory in std::env::split_paths(&path) {
        let directory = if directory.as_os_str().is_empty() {
            base.clone()
        } else if directory.is_absolute() {
            directory
        } else {
            base.join(directory)
        };
        let candidate = directory.join(program);
        match candidate_kind(&candidate) {
            CandidateKind::Executable => return Ok(candidate),
            CandidateKind::NotExecutable => saw_non_executable = true,
            CandidateKind::Missing => {}
        }
    }
    if saw_non_executable {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{program} exists in PATH but is not executable"),
        ));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("{program} not found in PATH"),
    ))
}

/// The child's working directory as an absolute path, or the parent's when
/// `cwd` is `None`.
///
/// Relative `cwd` values are joined to the parent's current directory, which
/// is what `Command::current_dir` does in the child. `..` components are kept
/// rather than lexically collapsed so the kernel resolves them with normal
/// symlink semantics.
fn child_base_dir(cwd: Option<&str>) -> io::Result<PathBuf> {
    match cwd {
        Some(cwd) if Path::new(cwd).is_absolute() => Ok(PathBuf::from(cwd)),
        Some(cwd) => Ok(std::env::current_dir()?.join(cwd)),
        None => std::env::current_dir(),
    }
}

enum CandidateKind {
    Executable,
    NotExecutable,
    Missing,
}

fn candidate_kind(path: &Path) -> CandidateKind {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            if has_exec_permission(path) {
                CandidateKind::Executable
            } else {
                CandidateKind::NotExecutable
            }
        }
        // Directories and other non-regular files fail `execve` with EACCES.
        Ok(_) => CandidateKind::NotExecutable,
        Err(error) if error.kind() == io::ErrorKind::NotFound => CandidateKind::Missing,
        // EACCES on a path component and similar errors also fail the exec.
        Err(_) => CandidateKind::NotExecutable,
    }
}

fn executable_or_error(candidate: PathBuf, program: &str) -> io::Result<PathBuf> {
    match candidate_kind(&candidate) {
        CandidateKind::Executable => Ok(candidate),
        CandidateKind::NotExecutable => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{program} is not executable"),
        )),
        CandidateKind::Missing => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{program} not found"),
        )),
    }
}

fn has_exec_permission(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is a valid NUL-terminated path and `access` only reads
    // file metadata. This runs in the parent before fork, so allocation and
    // libc calls are unrestricted.
    unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
}

/// Waits for one specific child and returns its exit status. Test helper; the
/// panel itself reaps asynchronously through [`Executor::reap`]. `EINTR` is
/// retried; any other `waitpid` error is returned to the caller.
///
/// Pid 0 is rejected with [`io::ErrorKind::InvalidInput`]: although
/// `waitpid(0, ...)` is valid, it means "any child in the caller's process
/// group", not a specific child. Pids above `pid_t::MAX` (2^31 - 1 on Linux)
/// cannot exist and are rejected the same way instead of being silently
/// truncated.
pub fn wait_for_child(pid: u32) -> io::Result<ExitStatus> {
    if pid == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pid 0 means any child in the process group",
        ));
    }
    let pid = libc::pid_t::try_from(pid).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("pid {pid} exceeds pid_t::MAX"),
        )
    })?;
    loop {
        let mut status: libc::c_int = 0;
        // SAFETY: `waitpid` writes the status of the child named by `pid`;
        // `status` is a valid out-parameter.
        let result = unsafe { libc::waitpid(pid, &mut status, 0) };
        if result == pid {
            return Ok(ExitStatus::from_raw(status));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(error);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn write_script(path: &Path, mode: u32) {
        std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn as_str(path: &Path) -> &str {
        path.to_str().unwrap()
    }

    #[test]
    fn resolves_relative_path_against_child_cwd() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("child");
        let bin = child.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        write_script(&bin.join("tool"), 0o755);

        let resolved = resolve_program("tool", Some(as_str(&child)), Some("bin")).unwrap();
        assert_eq!(resolved, bin.join("tool"));
        assert!(resolved.is_absolute());
    }

    #[test]
    fn resolves_relative_program_with_slash_against_child_cwd() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        write_script(&bin.join("tool"), 0o755);

        let resolved = resolve_program("bin/tool", Some(as_str(root.path())), None).unwrap();
        assert_eq!(resolved, bin.join("tool"));
    }

    #[test]
    fn empty_path_component_means_child_cwd() {
        let root = tempfile::tempdir().unwrap();
        let tool = root.path().join("tool");
        write_script(&tool, 0o755);

        let resolved = resolve_program("tool", Some(as_str(root.path())), Some("")).unwrap();
        assert_eq!(resolved, tool);
    }

    #[test]
    fn absolute_path_entries_and_programs_are_used_directly() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let tool = bin.join("tool");
        write_script(&tool, 0o755);

        let from_path = resolve_program("tool", Some("/"), Some(as_str(&bin))).unwrap();
        assert_eq!(from_path, tool);

        let absolute = resolve_program(as_str(&tool), None, None).unwrap();
        assert_eq!(absolute, tool);
    }

    #[test]
    fn missing_and_non_executable_are_distinguished() {
        let root = tempfile::tempdir().unwrap();
        write_script(&root.path().join("tool"), 0o644);
        let cwd = as_str(root.path());

        let not_executable = resolve_program("tool", Some(cwd), Some("")).unwrap_err();
        assert_eq!(not_executable.kind(), io::ErrorKind::PermissionDenied);

        let missing = resolve_program("absent", Some(cwd), Some("")).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }
}
