//! Execp process lifecycle and shared output state, ported from C
//! `src/execplugin/execplugin.c`.
//!
//! One [`ExecpRuntime`] exists per configured `execp` (C backend), shared by
//! every panel frontend. It owns the refresh child, its nonblocking pipes and
//! the parsed output. The runtime never calls `waitpid`/`Child::wait` for the
//! refresh child: the application's single [`crate::children::Children`]
//! reaper delivers exits through [`ExecpRuntime::on_child_exit_pid`]. Tests may
//! use [`ExecpRuntime::test_new`], whose local executor reaps in
//! [`ExecpRuntime::drain_until_eof`].
//!
//! Scheduling follows C: the first run is requested 10 ms after
//! initialization, a finished run with `interval > 0` schedules the next
//! start one interval after completion (`interval == 0` runs once), and
//! `force_update` requests a 10 ms start only while idle.

use std::collections::HashSet;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tint2_config::{Config, ExecpConfig, MonitorSelection};
use tint2_core::log::DEBUG_EXECUTORS;
use tint2_core::tint2_log;
use tint2_render::IconImage;
use tint2_ui::ExecpView;

use crate::children::OnExit;
use crate::exec::{AreaContext, CapturedChild, Executor};
use crate::runtime::execp_parse::{
    CLEAR_SCREEN, ContinuousParser, ExecpOutput, MAX_TOOLTIP_LEN, cap_tooltip, parse_final,
    timing_tooltip, tooltip_from_stderr,
};

/// C `change_timer(..., 10, ...)` before the first run and for forced runs.
const START_DELAY: Duration = Duration::from_millis(10);

/// Retry delay after a failed spawn when `execp_interval == 0`.
const SPAWN_RETRY_DELAY: Duration = Duration::from_secs(1);

/// C `read_from_pipe`'s minimum free-space growth threshold.
const GROW_THRESHOLD: usize = 1024;

/// Poll cap while an executor has a live refresh or click child.
///
/// C reaps through SIGCHLD; Task 31 adds the self-pipe, so Task 19 wakes at
/// least this often until the shared reaper can collect that child. Fully
/// idle executors use [`crate::runtime::clock::IDLE_POLL_MS`] instead.
pub const EXECP_IDLE_POLL_MS: u16 = 100;

/// C `strncmp(name, execp->backend->name, sizeof(name) - 1) == 0`.
///
/// `name` is the NUL-terminated bytes from the 8-bit ClientMessage payload
/// (already truncated by [`refresh_execp_name`]); `configured` is the config
/// `execp_name`. C's `name` array is `char[21]`, so the comparison limit is
/// 20 bytes; it stops earlier at the first NUL.
pub fn execp_name_matches(name: &str, configured: &str) -> bool {
    const LIMIT: usize = 20;
    let sent = &name.as_bytes()[..name.len().min(LIMIT)];
    let expected = &configured.as_bytes()[..configured.len().min(LIMIT)];
    sent == expected && name.len().min(LIMIT) == configured.len().min(LIMIT)
}

/// Decodes the executor name from a format-8 ClientMessage payload, stopping
/// at the first NUL like C's `name[sizeof(data.b) + 1]` copy + `strncmp`.
pub fn refresh_execp_name(data: &[u8]) -> String {
    let end = data
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

/// Number of `E` tokens in `panel_items`.
///
/// C `init_execp` truncates `panel_config.execp_list` to this count before
/// creating frontends, so configs beyond the panel's executor slots never run.
pub fn referenced_execp_count(panel_items: &str) -> usize {
    panel_items.chars().filter(|&letter| letter == 'E').count()
}

/// Builds one shared runtime per executor referenced by `panel_items`.
pub fn build_runtimes(config: &Config) -> Vec<ExecpRuntime> {
    config
        .execps
        .iter()
        .take(referenced_execp_count(&config.panel.items))
        .enumerate()
        .map(|(index, execp)| ExecpRuntime::new(index, execp.clone()))
        .collect()
}

/// Poll timeout until the next executor start.
///
/// Idle executors use the 1 s clock-style fallback. A running refresh or click
/// child lowers the cap to [`EXECP_IDLE_POLL_MS`] so the single reaper notices
/// its exit without SIGCHLD; a pending start can lower it further.
pub fn poll_timeout_ms(runtimes: &[ExecpRuntime], now: Instant) -> u16 {
    let mut timeout = if runtimes.iter().any(ExecpRuntime::has_async_child) {
        EXECP_IDLE_POLL_MS
    } else {
        crate::runtime::clock::IDLE_POLL_MS
    };
    for runtime in runtimes {
        if runtime.child.is_some() {
            continue;
        }
        if let Some(due) = runtime.next_update {
            let wait = due.saturating_duration_since(now);
            let millis = wait.as_millis().saturating_add(1).min(u128::from(u16::MAX)) as u16;
            timeout = timeout.min(millis.max(1));
        }
    }
    timeout
}

/// Refreshes every runtime whose configured name matches the message name.
///
/// Returns the number of matched executors.
pub fn refresh_execps(execps: &mut [ExecpRuntime], name: &str) -> usize {
    let mut matched = 0;
    for runtime in execps {
        // C compares the configured `backend->name`; an empty `execp_name`
        // never matches.
        if !runtime.backend.name.is_empty() && execp_name_matches(name, &runtime.backend.name) {
            tint2_log!("Refreshing executor: {name}");
            runtime.force_update();
            matched += 1;
        }
    }
    matched
}

/// C `main.c` format-8 `_TINT2_REFRESH_EXECP` handler.
///
/// Wrong atom/format and empty or mismatched names are ignored. Returns the
/// number of refreshed executors.
pub fn handle_refresh_message(
    execps: &mut [ExecpRuntime],
    format: u8,
    message_type: u32,
    expected_type: u32,
    data: &[u8],
) -> usize {
    if format != 8 || message_type != expected_type {
        return 0;
    }
    let name = refresh_execp_name(data);
    if name.is_empty() {
        return 0;
    }
    refresh_execps(execps, &name)
}

/// Display snapshots for one panel, applying `execp_monitor` through the
/// pre-resolved monitor selection.
pub fn views_for_panel(
    runtimes: &[ExecpRuntime],
    resolved: &[ResolvedMonitor],
    panel_monitor: usize,
) -> Vec<ExecpView> {
    runtimes
        .iter()
        .zip(resolved)
        .map(|(runtime, resolved)| ExecpView {
            config_index: runtime.index,
            on_screen: PanelExecp::build_resolved(*resolved, panel_monitor).area_on_screen,
            text: runtime.text.clone(),
            icon: runtime.icon.clone(),
            icon_path: runtime.icon_path.clone(),
        })
        .collect()
}

/// Tooltip getter for the executor at `config_index` (Task 23 display hook).
pub fn tooltip_for(runtimes: &[ExecpRuntime], config_index: usize, now: Instant) -> Option<String> {
    runtimes
        .iter()
        .find(|runtime| runtime.index == config_index)
        .and_then(|runtime| runtime.tooltip(now))
}

/// The refresh child (C `child` + `child_pipe_stdout/stderr`).
///
/// Dropping the struct closes the parent read ends.
#[derive(Debug)]
pub struct ExecpChild {
    pub pid: u32,
    pub stdout: OwnedFd,
    pub stderr: OwnedFd,
}

/// Monitor selection after `MonitorSelection::resolve` has eliminated
/// `Primary` and `Name`.
///
/// The application resolves the raw config once with the live monitor names,
/// then calls [`PanelExecp::build_resolved`] for each panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedMonitor {
    All,
    Index(usize),
}

impl ResolvedMonitor {
    /// Fallback for callers still holding a raw selection. `Primary` maps to
    /// monitor 0 and an unresolved `Name` to all monitors, matching config
    /// resolution.
    pub fn from_selection(selection: &MonitorSelection) -> Self {
        match selection {
            MonitorSelection::All => ResolvedMonitor::All,
            MonitorSelection::Primary => ResolvedMonitor::Index(0),
            MonitorSelection::Name(_) => ResolvedMonitor::All,
            MonitorSelection::Index(index) => ResolvedMonitor::Index(*index),
        }
    }
}

impl From<&MonitorSelection> for ResolvedMonitor {
    fn from(selection: &MonitorSelection) -> Self {
        Self::from_selection(selection)
    }
}

/// One panel's view of an executor backend.
///
/// C `create_execp_frontend`: a frontend exists only for the panel selected by
/// `execp_monitor`; every other panel gets a hidden dummy. The backend (and
/// therefore the process) is still shared and runs once per config. Frontends
/// are stored in config order, so callers pair them with their runtime by
/// position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelExecp {
    /// Whether this panel shows the executor area.
    pub area_on_screen: bool,
}

impl PanelExecp {
    /// Builds a frontend from an already-resolved monitor selection.
    ///
    /// This is the production entry point: Task 19/app must call
    /// `MonitorSelection::resolve` first and pass the result here.
    pub fn build_resolved(resolved: ResolvedMonitor, panel_monitor: usize) -> Self {
        let area_on_screen = match resolved {
            ResolvedMonitor::All => true,
            ResolvedMonitor::Index(monitor) => monitor == panel_monitor,
        };
        Self { area_on_screen }
    }

    /// Builds a frontend from raw config, with the config-resolution fallbacks
    /// (`Primary` -> monitor 0, unresolved `Name` -> all). `_index` is the
    /// config index; it is accepted for the original test/API shape but the
    /// frontend stores no backend identity because callers pair by position.
    ///
    /// This is the unresolved companion to [`PanelExecp::build_resolved`];
    /// production should resolve names against the live monitor list first.
    pub fn build_unresolved(_index: usize, config: &ExecpConfig, panel_monitor: usize) -> Self {
        Self::build_resolved(
            ResolvedMonitor::from_selection(&config.monitor),
            panel_monitor,
        )
    }
}

/// C `ExecpBackend` config + state for one executor.
#[derive(Debug)]
pub struct ExecpRuntime {
    /// Shared configuration.
    pub backend: ExecpConfig,
    /// Config index, used in `OnExit::Execp { index }`.
    pub index: usize,
    /// Parsed stdout text.
    pub text: String,
    /// Loaded natural icon, shared with every panel frontend.
    pub icon: Option<Arc<IconImage>>,
    /// Parsed icon path from stdout.
    pub icon_path: Option<String>,
    /// Configured `execp_tooltip` (even an empty value suppresses the timing
    /// tooltip, like C).
    pub tooltip_user: Option<String>,
    /// Tooltip parsed from stderr.
    pub tooltip_stderr: String,
    /// Finish time of the last output update.
    pub last_update: Option<Instant>,
    /// When the next refresh is due; `None` while running or after a one-shot.
    pub next_update: Option<Instant>,
    /// Active refresh child.
    pub child: Option<ExecpChild>,
    /// Non-continuous stdout accumulator; empty in continuous mode.
    pub pending_stdout: Vec<u8>,
    /// stderr accumulator (unbounded, like C; the tooltip is capped).
    pub pending_stderr: Vec<u8>,
    /// Continuous output parser (`execp_continuous > 0`).
    pub parser: Option<ContinuousParser>,
    /// A displayable update was produced since the last start.
    pub has_new_output: bool,
    last_update_duration: Duration,
    started_at: Option<Instant>,
    stdout_eof: bool,
    stderr_eof: bool,
    child_exited: bool,
    click_pids: HashSet<u32>,
    /// Local reaper for `test_new`; production leaves this `None` and uses the
    /// app's single reaper plus `start_with`/`on_child_exit_pid`.
    test_executor: Option<Executor>,
}

impl ExecpRuntime {
    /// Creates a backend from config. The first run is requested 10 ms later,
    /// matching `init_execp_panel`'s timer.
    ///
    /// Negative `execp_continuous` values are clamped to 0 with a warning.
    ///
    /// This is a deliberate, safe divergence: C's `!continuous` condition only
    /// matches `0`, and its `continuous > 0` branch skips negatives, so a
    /// negative value in C silently updates neither text nor tooltip. Clamping
    /// to 0 gives the intended one-shot non-continuous behavior at EOF and is
    /// recorded in `docs/specs/divergences.md`.
    pub fn new(index: usize, mut backend: ExecpConfig) -> Self {
        if backend.continuous < 0 {
            tint2_log!("execp: negative execp_continuous clamped to 0");
            backend.continuous = 0;
        }
        let tooltip_user = if backend.has_user_tooltip {
            backend.tooltip.clone()
        } else {
            None
        };
        Self {
            backend,
            index,
            text: String::new(),
            icon: None,
            icon_path: None,
            tooltip_user,
            tooltip_stderr: String::new(),
            last_update: None,
            next_update: Some(Instant::now() + START_DELAY),
            child: None,
            pending_stdout: Vec::new(),
            pending_stderr: Vec::new(),
            parser: None,
            has_new_output: false,
            last_update_duration: Duration::ZERO,
            started_at: None,
            stdout_eof: false,
            stderr_eof: false,
            child_exited: false,
            click_pids: HashSet::new(),
            test_executor: None,
        }
    }

    /// Test constructor: `command`/`interval`/`has_icon` with a private
    /// executor so `start_test()`/`drain_until_eof()` need no arguments.
    pub fn test_new(command: &str, interval: i32, has_icon: bool) -> Self {
        let backend = ExecpConfig {
            command: Some(command.to_owned()),
            interval,
            has_icon,
            ..Default::default()
        };
        let mut runtime = Self::new(0, backend);
        runtime.test_executor = Some(Executor::new("/tmp/execp-test.tint2rc"));
        runtime
    }

    /// Test path: starts through the local executor.
    ///
    /// Returns an error when the runtime was not created with
    /// [`ExecpRuntime::test_new`]. Production code must call
    /// [`ExecpRuntime::start_with`] with the shared [`Executor`].
    pub fn start_test(&mut self) -> io::Result<()> {
        let mut executor = self
            .test_executor
            .take()
            .ok_or_else(|| io::Error::other("start_test requires a runtime created by test_new"))?;
        let result = self.start_with(&mut executor);
        self.test_executor = Some(executor);
        result
    }

    /// Starts the refresh if a command is configured and no child is active.
    ///
    /// The child is registered in `executor` as `OnExit::Execp { index }`.
    /// A spawn failure schedules an explicit retry (`interval` when positive,
    /// otherwise 1 s) and returns the error; callers should log it rather than
    /// retrying in a tight loop.
    pub fn start_with(&mut self, executor: &mut Executor) -> io::Result<()> {
        if self.child.is_some() {
            return Ok(());
        }
        let Some(command) = self.backend.command.as_deref() else {
            self.next_update = None;
            return Ok(());
        };
        match executor.spawn_captured(command, None, OnExit::Execp { index: self.index }) {
            Ok(captured) => {
                self.install_child(captured);
                Ok(())
            }
            Err(error) => {
                self.next_update = Some(Instant::now() + self.retry_delay());
                Err(error)
            }
        }
    }

    fn retry_delay(&self) -> Duration {
        if self.backend.interval > 0 {
            Duration::from_secs(self.backend.interval as u64)
        } else {
            SPAWN_RETRY_DELAY
        }
    }

    fn install_child(&mut self, child: CapturedChild) {
        let now = Instant::now();
        self.child = Some(ExecpChild {
            pid: child.pid,
            stdout: child.stdout,
            stderr: child.stderr,
        });
        self.started_at = Some(now);
        self.next_update = None;
        self.stdout_eof = false;
        self.stderr_eof = false;
        self.child_exited = false;
        self.pending_stdout.clear();
        self.pending_stderr.clear();
        self.parser = (self.backend.continuous > 0).then(|| {
            ContinuousParser::new(self.backend.continuous as usize, self.backend.has_icon)
        });
        self.has_new_output = false;
    }

    /// Test path: starts if the local schedule is due.
    pub fn maybe_start_again_test(&mut self) -> io::Result<()> {
        if self.child.is_some() || !self.is_due(Instant::now()) {
            return Ok(());
        }
        self.start_test()
    }

    /// Production path: starts if `now` is at or past `next_update`.
    pub fn maybe_start_again_with(&mut self, executor: &mut Executor, now: Instant) {
        if self.child.is_some() || !self.is_due(now) {
            return;
        }
        if let Err(error) = self.start_with(executor) {
            // `start_with` already scheduled a retry; keep logs out of the
            // default path so a persistently failing command cannot spam.
            if DEBUG_EXECUTORS.load(Ordering::Relaxed) {
                tint2_log!("execp: could not start command: {error}");
            }
        }
    }

    /// Whether an idle executor is due to start at `now`.
    pub fn is_due(&self, now: Instant) -> bool {
        self.child.is_none() && self.next_update.is_some_and(|due| now >= due)
    }

    /// Whether this runtime owns a refresh or click child whose exit still
    /// needs the shared reaper.
    pub fn has_async_child(&self) -> bool {
        self.child.is_some() || !self.click_pids.is_empty()
    }

    /// Read end of the active, not-yet-EOF pipes for `poll(2)`.
    ///
    /// C stops polling a descriptor only when it is closed at finalization;
    /// here the child can exit with pipes already at EOF (for example
    /// `exec 1>&- 2>&-; sleep 4`) while the reaper still waits for its exit.
    /// Including those EOF descriptors would make `poll` return `POLLHUP`
    /// immediately forever, so they are excluded until finalization.
    pub fn poll_fds(&self) -> Vec<BorrowedFd<'_>> {
        let Some(child) = &self.child else {
            return Vec::new();
        };
        let mut fds = Vec::with_capacity(2);
        if !self.stdout_eof {
            fds.push(child.stdout.as_fd());
        }
        if !self.stderr_eof {
            fds.push(child.stderr.as_fd());
        }
        fds
    }

    /// C `execp_force_update`: request a 10 ms start only while idle.
    pub fn force_update(&mut self) {
        self.force_update_at(Instant::now());
    }

    pub fn force_update_at(&mut self, now: Instant) {
        if self.child.is_none() {
            self.next_update = Some(now + START_DELAY);
        }
    }

    /// Reads both pipes and finalizes if the child exited and both streams hit
    /// EOF. Call once per event-loop iteration; never blocks.
    pub fn poll(&mut self, now: Instant) {
        self.poll_pipes(now);
        self.try_finalize(now);
    }

    /// Whether both captured streams have reached EOF. Finalization also
    /// waits for the child-exit callback.
    pub fn pipes_eof(&self) -> bool {
        self.stdout_eof && self.stderr_eof
    }

    fn poll_pipes(&mut self, now: Instant) {
        let Some((stdout_fd, stderr_fd)) = self
            .child
            .as_ref()
            .map(|child| (child.stdout.as_raw_fd(), child.stderr.as_raw_fd()))
        else {
            return;
        };

        if !self.stdout_eof {
            if let Some(parser) = self.parser.as_mut() {
                let (eof, output) = read_into_parser(stdout_fd, parser);
                self.stdout_eof = eof;
                if let Some(output) = output {
                    self.apply_output(output, now);
                }
            } else {
                self.stdout_eof = read_into(stdout_fd, &mut self.pending_stdout);
            }
        }

        if !self.stderr_eof {
            self.stderr_eof = read_into(stderr_fd, &mut self.pending_stderr);
            if self.backend.continuous > 0 {
                self.update_continuous_tooltip();
            }
        }
    }

    /// C continuous stderr branch: keep the tail after the last clear, cap the
    /// buffer at 4096 and refresh the tooltip on every read.
    fn update_continuous_tooltip(&mut self) {
        if self.backend.has_user_tooltip {
            self.pending_stderr.clear();
            return;
        }
        if let Some(index) = self
            .pending_stderr
            .windows(CLEAR_SCREEN.len())
            .rposition(|window| window == CLEAR_SCREEN)
        {
            self.pending_stderr.drain(..index + CLEAR_SCREEN.len());
        }
        self.pending_stderr.truncate(MAX_TOOLTIP_LEN);
        self.tooltip_stderr = tooltip_from_stderr(&self.pending_stderr);
    }

    fn apply_output(&mut self, output: ExecpOutput, now: Instant) {
        self.text = output.text;
        // C `reload_icon` runs from `execp_update_post_read`: load the natural
        // image and let the panel frontend scale it to `icon_w`/`icon_h`.
        // `execp_cache_icon` keeps the decoded image while the path is stable;
        // with caching off the file is re-read on every output update.
        let path_changed = self.icon_path != output.icon_path;
        self.icon_path = output.icon_path;
        if !self.backend.has_icon {
            self.icon = None;
        } else if self.icon_path.is_some()
            && (path_changed || !self.backend.cache_icon || self.icon.is_none())
        {
            self.icon = self
                .icon_path
                .as_deref()
                .and_then(|path| IconImage::load_natural(Path::new(path)))
                .map(Arc::new);
        } else if self.icon_path.is_none() {
            self.icon = None;
        }
        self.last_update = Some(now);
        self.last_update_duration = self.started_at.map_or(Duration::ZERO, |started| {
            now.saturating_duration_since(started)
        });
        self.has_new_output = true;
    }

    fn try_finalize(&mut self, now: Instant) -> bool {
        if self.child.is_none() || !self.stdout_eof || !self.stderr_eof || !self.child_exited {
            return false;
        }
        self.finalize(now);
        true
    }

    /// C `read_execp`'s `command_finished` branch.
    fn finalize(&mut self, now: Instant) {
        if self.backend.continuous > 0 {
            // Complete groups were applied as the pipe was read; C does not
            // flush a partial final line.
            self.parser = None;
        } else {
            let output = parse_final(&self.pending_stdout, self.backend.has_icon);
            self.apply_output(output, now);
            self.pending_stdout.clear();
            if !self.backend.has_user_tooltip {
                self.tooltip_stderr = tooltip_from_stderr(&self.pending_stderr);
            }
            self.pending_stderr.clear();
        }

        self.child = None; // closes both parent read ends
        self.child_exited = false;
        self.started_at = None;
        self.next_update = (self.backend.interval > 0)
            .then(|| now + Duration::from_secs(self.backend.interval as u64));
    }

    /// C `destroy_execp`: kill the refresh child's process group with
    /// `SIGHUP` and close both parent pipe ends. Click children are not killed
    /// by C and keep running; they stay registered with the shared reaper.
    pub fn shutdown(&mut self) {
        if let Some(child) = self.child.take() {
            // The child called `setsid`, so its pgid equals its pid. C uses
            // `kill(-child, SIGHUP)`.
            // SAFETY: the pid names our own refresh child and SIGHUP only
            // terminates that process group.
            unsafe {
                libc::kill(-(child.pid as libc::pid_t), libc::SIGHUP);
            }
        }
        self.stdout_eof = false;
        self.stderr_eof = false;
        self.child_exited = false;
        self.click_pids.clear();
    }

    /// Dispatches a reaped executor child. The application's single reaper
    /// already knows the pid, so click children and refresh children cannot be
    /// confused.
    pub fn on_child_exit_pid(&mut self, pid: u32, status: ExitStatus) {
        let _ = status;
        if self.child.as_ref().is_some_and(|child| child.pid == pid) {
            self.child_exited = true;
            self.try_finalize(Instant::now());
        } else if self.click_pids.remove(&pid) {
            // C execp_cmd_completed: a click command finished, refresh output.
            self.force_update();
        }
    }

    fn click_command(&self, button: usize) -> Option<&str> {
        match button {
            1 => self.backend.lclick_command.as_deref(),
            2 => self.backend.mclick_command.as_deref(),
            3 => self.backend.rclick_command.as_deref(),
            4 => self.backend.uwheel_command.as_deref(),
            5 => self.backend.dwheel_command.as_deref(),
            _ => None,
        }
    }

    /// C `execp_action`: spawn the button command with `EXECP_X/Y/W/H`, or
    /// force a refresh when the button has no command.
    ///
    /// Returns whether a click command was spawned. The child is registered as
    /// `OnExit::Execp { index }`; its completion forces a refresh.
    #[allow(clippy::too_many_arguments)]
    pub fn click_with(
        &mut self,
        executor: &mut Executor,
        button: usize,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        area: Option<&AreaContext>,
    ) -> io::Result<bool> {
        let Some(command) = self.click_command(button) else {
            self.force_update();
            return Ok(false);
        };
        let x = x.to_string();
        let y = y.to_string();
        let w = w.to_string();
        let h = h.to_string();
        let env = [
            ("EXECP_X", x.as_str()),
            ("EXECP_Y", y.as_str()),
            ("EXECP_W", w.as_str()),
            ("EXECP_H", h.as_str()),
        ];
        let pid = executor.spawn_with_on_exit(
            command,
            None,
            None,
            area,
            false,
            true,
            Some(&env),
            OnExit::Execp { index: self.index },
        )?;
        self.click_pids.insert(pid);
        Ok(true)
    }

    /// [`ExecpRuntime::click_with`] through the local test executor.
    #[allow(clippy::too_many_arguments)]
    pub fn click_test(
        &mut self,
        button: usize,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        area: Option<&AreaContext>,
    ) -> io::Result<bool> {
        if self.click_command(button).is_none() {
            self.force_update();
            return Ok(false);
        }
        let Some(mut executor) = self.test_executor.take() else {
            return Err(io::Error::other(
                "click_test requires a runtime created by test_new",
            ));
        };
        let result = self.click_with(&mut executor, button, x, y, w, h, area);
        self.test_executor = Some(executor);
        result
    }

    /// [`Self::click_with`] for the event loop: a spawn failure is logged and
    /// must never abort the panel.
    #[allow(clippy::too_many_arguments)]
    pub fn click_or_log(
        &mut self,
        executor: &mut Executor,
        button: usize,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        area: Option<&AreaContext>,
    ) -> bool {
        match self.click_with(executor, button, x, y, w, h, area) {
            Ok(spawned) => spawned,
            Err(error) => {
                tint2_log!("execp: could not run click command: {error}");
                false
            }
        }
    }

    /// Reads and reaps through the local test executor. Returns the reaped
    /// tuples (already dispatched). Production uses the application's single
    /// reaper instead.
    pub fn reap_local(&mut self) -> Vec<(u32, OnExit, ExitStatus)> {
        let Some(mut executor) = self.test_executor.take() else {
            return Vec::new();
        };
        let reaped = executor.reap();
        self.test_executor = Some(executor);
        for (pid, kind, status) in &reaped {
            if matches!(kind, OnExit::Execp { .. }) {
                self.on_child_exit_pid(*pid, *status);
            }
        }
        reaped
    }

    /// Test pump: polls pipes and the local reaper until the refresh child is
    /// finalized. Panics on timeout instead of hanging the test binary.
    pub fn drain_until_eof(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            self.poll(Instant::now());
            self.reap_local();
            if self.child.is_none() && self.stdout_eof && self.stderr_eof {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "execp child did not finish in {timeout:?}; text={:?} child={:?} \
                 stdout_eof={} stderr_eof={} child_exited={}",
                self.text,
                self.child.as_ref().map(|child| child.pid),
                self.stdout_eof,
                self.stderr_eof,
                self.child_exited
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// C `destroy_execp` cleanup: `killpg(pid, SIGHUP)` and close the pipes.
    ///
    /// A child whose exit was already reaped is **not** signaled again: its
    /// pid (and process group) may have been reused. The pipes are dropped
    /// instead; if a grandchild still holds them, that is logged. Never blocks
    /// in production. A `test_new` runtime reaps a killed child through its
    /// local executor (bounded), so tests do not leak zombies.
    pub fn cleanup(&mut self) {
        let Some(child) = self.child.take() else {
            return;
        };
        let pid = child.pid;
        let already_reaped = self.child_exited;
        if already_reaped {
            if !self.pipes_eof() {
                tint2_log!(
                    "execp: refresh child exited with output pipes still open; \
                     a grandchild is holding them, not signaling the old process group"
                );
            }
        } else {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGHUP,
            );
        }
        drop(child); // closes the parent pipe read ends
        self.parser = None;
        self.child_exited = false;
        self.started_at = None;

        if !already_reaped && let Some(mut executor) = self.test_executor.take() {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if executor.reap().iter().any(|(reaped, _, _)| *reaped == pid) {
                    break;
                }
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            self.test_executor = Some(executor);
        }
    }

    /// Tooltip getter: user tooltip wins (even empty, which suppresses the
    /// fallback), then stderr, then C's timing text. Capped at
    /// [`MAX_TOOLTIP_LEN`] bytes.
    pub fn tooltip(&self, now: Instant) -> Option<String> {
        if let Some(user) = &self.tooltip_user {
            return (!user.is_empty()).then(|| cap_tooltip(user));
        }
        if !self.tooltip_stderr.is_empty() {
            return Some(cap_tooltip(&self.tooltip_stderr));
        }
        Some(cap_tooltip(&timing_tooltip(
            now,
            self.last_update,
            self.last_update_duration,
            self.backend.interval,
            self.child.is_some(),
            self.started_at,
        )))
    }
}

impl Drop for ExecpRuntime {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Reads until `EAGAIN`, EOF or an error, growing the buffer by doubling when
/// less than [`GROW_THRESHOLD`] bytes are free (C `read_from_pipe`).
///
/// Errors are treated as EOF, exactly like C. Returns whether EOF was seen.
fn read_into(fd: libc::c_int, buffer: &mut Vec<u8>) -> bool {
    loop {
        if buffer.capacity().saturating_sub(buffer.len()) < GROW_THRESHOLD {
            let target = (buffer.capacity() * 2).max(GROW_THRESHOLD);
            buffer.reserve(target.saturating_sub(buffer.len()));
        }
        let spare = buffer.spare_capacity_mut();
        // SAFETY: `read` writes at most `spare.len()` initialized bytes into
        // the spare capacity of our buffer; the descriptor is ours and
        // nonblocking. `set_len` is called only for bytes the kernel wrote.
        let count =
            unsafe { libc::read(fd, spare.as_mut_ptr().cast::<libc::c_void>(), spare.len()) };
        if count > 0 {
            // SAFETY: the kernel initialized `count` bytes.
            unsafe { buffer.set_len(buffer.len() + count as usize) };
            continue;
        }
        if count == 0 {
            return true;
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        if error.raw_os_error() == Some(libc::EAGAIN) {
            return false;
        }
        return true;
    }
}

fn read_into_parser(fd: libc::c_int, parser: &mut ContinuousParser) -> (bool, Option<ExecpOutput>) {
    let mut buffer = Vec::new();
    let eof = read_into(fd, &mut buffer);
    // One bulk call per chunk: the runtime only displays the final group, so
    // draining intermediate groups one by one would be O(lines * chunk).
    (eof, parser.push_bulk(&buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_name_matches_c_strncmp_prefix() {
        assert!(execp_name_matches("markup", "markup"));
        assert!(!execp_name_matches("markup-extra", "markup"));
        assert!(!execp_name_matches("mark", "markup"));
        assert!(!execp_name_matches("", "markup"));
        // C compares at most 20 bytes (`char name[21]`); the 20th byte is
        // significant and a mismatch there must not match.
        let long_a = "01234567890123456789";
        let long_b = "0123456789012345678x";
        assert!(execp_name_matches(long_a, long_a));
        assert!(!execp_name_matches(long_a, long_b));
        assert!(!execp_name_matches(&long_a[..19], long_a));
    }

    #[test]
    fn refresh_name_stops_at_nul_and_caps_at_payload_size() {
        let mut data = [0u8; 20];
        data[..6].copy_from_slice(b"markup");
        assert_eq!(refresh_execp_name(&data), "markup");
        data[6] = b'x';
        data[19] = b'y';
        assert_eq!(refresh_execp_name(&data), "markupx");
        let full = [b'z'; 20];
        assert_eq!(refresh_execp_name(&full).len(), 20);
    }

    #[test]
    fn execp_poll_timeout_wakes_for_the_next_start() {
        let mut runtime = ExecpRuntime::new(
            0,
            ExecpConfig {
                command: Some("true".to_owned()),
                ..Default::default()
            },
        );
        let now = Instant::now();
        runtime.next_update = Some(now + Duration::from_millis(25));
        let timeout = poll_timeout_ms(std::slice::from_ref(&runtime), now);
        assert!((1..=26).contains(&timeout), "timeout={timeout}");

        // No child, no due start: the 1 s idle fallback, not the 100 ms
        // child-reaping interval.
        runtime.next_update = Some(now + Duration::from_secs(30));
        assert_eq!(
            poll_timeout_ms(std::slice::from_ref(&runtime), now),
            crate::runtime::clock::IDLE_POLL_MS
        );
        runtime.next_update = None;
        assert_eq!(
            poll_timeout_ms(std::slice::from_ref(&runtime), now),
            crate::runtime::clock::IDLE_POLL_MS
        );
        assert_eq!(
            poll_timeout_ms(&[], now),
            crate::runtime::clock::IDLE_POLL_MS
        );
    }

    #[test]
    fn referenced_execp_count_matches_the_e_tokens() {
        assert_eq!(referenced_execp_count("E"), 1);
        assert_eq!(referenced_execp_count("P:E:F:E"), 2);
        assert_eq!(referenced_execp_count("TBC"), 0);
    }

    #[test]
    fn refresh_message_checks_atom_format_and_20_byte_name() {
        let long = "01234567890123456789";
        let far = Instant::now() + Duration::from_secs(60);
        let mut runtime = ExecpRuntime::new(
            0,
            ExecpConfig {
                name: long.to_owned(),
                ..Default::default()
            },
        );
        runtime.next_update = Some(far);
        assert_eq!(
            handle_refresh_message(
                std::slice::from_mut(&mut runtime),
                8,
                41,
                42,
                long.as_bytes()
            ),
            0,
            "wrong atom is ignored"
        );
        assert_eq!(runtime.next_update, Some(far));
        assert_eq!(
            handle_refresh_message(
                std::slice::from_mut(&mut runtime),
                32,
                42,
                42,
                long.as_bytes()
            ),
            0,
            "format 32 is ignored"
        );
        assert_eq!(runtime.next_update, Some(far));
        let mut mismatched = long.as_bytes().to_vec();
        mismatched[19] = b'x';
        assert_eq!(
            handle_refresh_message(std::slice::from_mut(&mut runtime), 8, 42, 42, &mismatched),
            0,
            "a mismatch in byte 20 is ignored"
        );
        assert_eq!(runtime.next_update, Some(far));
        assert_eq!(
            handle_refresh_message(
                std::slice::from_mut(&mut runtime),
                8,
                42,
                42,
                long.as_bytes()
            ),
            1,
            "an exact 20-byte name matches"
        );
        assert!(runtime.next_update.is_some_and(|due| due < far));
    }

    #[test]
    fn views_apply_the_resolved_monitor_per_panel() {
        let runtimes = vec![
            ExecpRuntime::new(0, ExecpConfig::default()),
            ExecpRuntime::new(1, ExecpConfig::default()),
        ];
        let resolved = [ResolvedMonitor::Index(0), ResolvedMonitor::All];
        let panel0 = views_for_panel(&runtimes, &resolved, 0);
        assert_eq!(
            panel0.iter().map(|view| view.on_screen).collect::<Vec<_>>(),
            vec![true, true]
        );
        let panel1 = views_for_panel(&runtimes, &resolved, 1);
        assert_eq!(
            panel1.iter().map(|view| view.on_screen).collect::<Vec<_>>(),
            vec![false, true]
        );
    }

    fn write_xpm(path: &Path, color: &str) {
        std::fs::write(
            path,
            format!(
                "/* XPM */\nstatic char * icon[] = {{\n\"1 1 1 1\",\n\"a c {color}\",\n\"a\"\n}};\n"
            ),
        )
        .unwrap();
    }

    fn pixel_icon(runtime: &ExecpRuntime) -> Option<(u8, u8, u8, u8)> {
        runtime.icon.as_ref().map(|icon| icon.pixel(0, 0))
    }

    #[test]
    fn icon_cache_controls_same_path_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("icon.xpm");
        write_xpm(&path, "#FF0000");
        let output = ExecpOutput {
            text: "x".to_owned(),
            icon_path: Some(path.to_string_lossy().into_owned()),
        };

        let mut cached = ExecpRuntime::new(
            0,
            ExecpConfig {
                has_icon: true,
                cache_icon: true,
                ..Default::default()
            },
        );
        cached.apply_output(output.clone(), Instant::now());
        assert_eq!(pixel_icon(&cached), Some((255, 0, 0, 255)));
        write_xpm(&path, "#0000FF");
        cached.apply_output(output.clone(), Instant::now());
        assert_eq!(
            pixel_icon(&cached),
            Some((255, 0, 0, 255)),
            "cache_icon=1 keeps the decoded image for an unchanged path"
        );

        write_xpm(&path, "#FF0000");
        let mut uncached = ExecpRuntime::new(
            0,
            ExecpConfig {
                has_icon: true,
                cache_icon: false,
                ..Default::default()
            },
        );
        uncached.apply_output(output.clone(), Instant::now());
        assert_eq!(pixel_icon(&uncached), Some((255, 0, 0, 255)));
        write_xpm(&path, "#0000FF");
        uncached.apply_output(output, Instant::now());
        assert_eq!(
            pixel_icon(&uncached),
            Some((0, 0, 255, 255)),
            "cache_icon=0 re-reads and adopts changed pixels"
        );
    }
}
