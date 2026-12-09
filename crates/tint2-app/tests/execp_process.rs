//! `tint2_app::runtime::execp` process lifecycle contract.
//!
//! Every test that spawns a child holds [`TEST_LOCK`]: `Children::reap` uses
//! the process-global `waitpid(-1)`, so two tests reaping in parallel would
//! steal each other's exit statuses. Production uses one shared reaper and
//! dispatches with `on_child_exit_pid`; `test_new`/`drain_until_eof` are the
//! local test path.

use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tint2_app::children::OnExit;
use tint2_app::exec::{AreaContext, Executor};
use tint2_app::runtime::execp::{
    ExecpRuntime, PanelExecp, ResolvedMonitor, build_runtimes, handle_refresh_message,
    poll_timeout_ms,
};
use tint2_config::{Config, ExecpConfig, MonitorSelection};

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn test_lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn config(command: &str, interval: i32) -> ExecpConfig {
    ExecpConfig {
        command: Some(command.to_owned()),
        interval,
        ..Default::default()
    }
}

/// Drives pipes and the shared reaper until the refresh child has been
/// finalized. The caller owns the single reaper (`executor`).
fn pump_until_idle(e: &mut ExecpRuntime, executor: &mut Executor, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        e.poll(Instant::now());
        for (pid, kind, status) in executor.reap() {
            assert_eq!(kind, OnExit::Execp { index: e.index });
            e.on_child_exit_pid(pid, status);
        }
        if e.child.is_none() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "execp child did not finish; text={:?}",
            e.text
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_dead(pid: u32, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        // SAFETY: signal 0 only probes the pid; it does not touch the process.
        let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if result == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return;
        }
        assert!(Instant::now() < deadline, "pid {pid} is still alive");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn runs_once_when_interval_is_zero() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("printf 'once\\n'", 0, false);
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    assert_eq!(e.text, "once");
    assert!(e.child.is_none());
    assert!(e.last_update.is_some());
    assert_eq!(e.next_update, None);
}

#[test]
fn repeats_at_interval() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("date +%s%N", 1, false);
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    let first = e.text.clone();
    std::thread::sleep(Duration::from_millis(1100));
    e.maybe_start_again_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    assert_ne!(first, e.text);
}

#[test]
fn non_matching_monitor_produces_hidden_frontend() {
    let p = PanelExecp::build_unresolved(
        0,
        &ExecpConfig {
            monitor: MonitorSelection::Index(1),
            ..Default::default()
        },
        2,
    );
    assert!(!p.area_on_screen);
}

#[test]
fn monitor_selection_all_index_and_nonmatch() {
    let all = ExecpConfig {
        monitor: MonitorSelection::All,
        ..Default::default()
    };
    assert!(PanelExecp::build_unresolved(0, &all, 0).area_on_screen);
    assert!(PanelExecp::build_unresolved(1, &all, 3).area_on_screen);

    let index = ExecpConfig {
        monitor: MonitorSelection::Index(1),
        ..Default::default()
    };
    assert!(!PanelExecp::build_unresolved(0, &index, 0).area_on_screen);
    assert!(PanelExecp::build_unresolved(0, &index, 1).area_on_screen);
    assert!(!PanelExecp::build_unresolved(0, &index, 2).area_on_screen);
}

#[test]
fn resolved_monitor_matches_primary_names_and_unmatched() {
    let monitors = vec![
        vec!["eDP-1".to_owned()],
        vec!["HDMI-1".to_owned()],
        vec!["DP-2".to_owned()],
    ];

    let primary_config = ExecpConfig {
        monitor: MonitorSelection::Primary,
        ..Default::default()
    };
    let primary = ResolvedMonitor::from(&primary_config.monitor.resolve(&monitors, Some(1)));
    assert_eq!(primary, ResolvedMonitor::Index(1));
    assert!(PanelExecp::build_resolved(primary, 1).area_on_screen);
    assert!(!PanelExecp::build_resolved(primary, 0).area_on_screen);
    // Raw build keeps the documented Primary -> monitor 0 fallback.
    assert!(PanelExecp::build_unresolved(0, &primary_config, 0).area_on_screen);

    let named_config = ExecpConfig {
        monitor: MonitorSelection::Name("HDMI-1".to_owned()),
        ..Default::default()
    };
    let named = ResolvedMonitor::from(&named_config.monitor.resolve(&monitors, None));
    assert_eq!(named, ResolvedMonitor::Index(1));
    assert!(PanelExecp::build_resolved(named, 1).area_on_screen);
    assert!(!PanelExecp::build_resolved(named, 2).area_on_screen);
    // Unresolved raw Name falls back to all monitors.
    assert!(PanelExecp::build_unresolved(0, &named_config, 9).area_on_screen);

    let unmatched = ExecpConfig {
        monitor: MonitorSelection::Name("missing".to_owned()),
        ..Default::default()
    };
    let unmatched = ResolvedMonitor::from(&unmatched.monitor.resolve(&monitors, None));
    assert_eq!(unmatched, ResolvedMonitor::All);
    assert!(PanelExecp::build_resolved(unmatched, 0).area_on_screen);
    assert!(PanelExecp::build_resolved(unmatched, 5).area_on_screen);
}

#[test]
fn captured_pipes_are_nonblocking_and_cloexec() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("sleep 1", 0, false);
    e.start_test().unwrap();
    let child = e.child.as_ref().expect("refresh child");
    for fd in [child.stdout.as_raw_fd(), child.stderr.as_raw_fd()] {
        // SAFETY: fcntl only reads flags from our own open descriptors.
        let status = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        assert!(status >= 0, "F_GETFL: {}", io::Error::last_os_error());
        assert_ne!(status & libc::O_NONBLOCK, 0);
        // SAFETY: same descriptor, read-only flag query.
        let descriptor = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert_ne!(descriptor & libc::FD_CLOEXEC, 0);
        assert!(fcntl_readable(fd), "pipe must be open for reading");
    }
    e.cleanup();
}

fn fcntl_readable(fd: libc::c_int) -> bool {
    // SAFETY: `poll` only reads the readiness of our own descriptor.
    let mut pollfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe { libc::poll(&mut pollfd, 1, 0) >= 0 }
}

#[test]
fn large_output_is_read_in_full() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("yes a | head -c 5000", 0, false);
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    // `yes` writes `a\n` pairs; the final newline is stripped by parse_final.
    assert_eq!(e.text.len(), 4999);
    assert!(e.text.bytes().all(|byte| byte == b'a' || byte == b'\n'));
}

#[test]
fn continuous_100k_lines_completes_quickly() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("seq 1 100000", 0, false);
    e.backend.continuous = 1;
    let started = Instant::now();
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(5));
    let elapsed = started.elapsed();
    assert_eq!(e.text, "100000");
    eprintln!("seq 100k continuous lines: {elapsed:?}");
    assert!(
        elapsed < Duration::from_secs(2),
        "100k continuous lines took {elapsed:?}"
    );
}

#[test]
fn continuous_runtime_uses_the_parser() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("printf 'one\\ntwo\\n'", 0, false);
    e.backend.continuous = 2;
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    assert_eq!(e.text, "one\ntwo");
}

#[test]
fn continuous_drains_every_complete_group() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("printf 'one\\ntwo\\nthree\\n'", 0, false);
    e.backend.continuous = 1;
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    assert_eq!(e.text, "three");
}

#[test]
fn stderr_becomes_the_tooltip() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("printf 'out\\n'; printf 'warn\\n' >&2", 0, false);
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    assert_eq!(e.text, "out");
    assert_eq!(e.tooltip_stderr, "warn");
    assert_eq!(e.tooltip(Instant::now()).as_deref(), Some("warn"));
    assert!(e.has_new_output);
}

#[test]
fn icon_line_updates_icon_path_and_text() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("printf '/tmp/i.png\\nwith icon\\n'", 0, true);
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    assert_eq!(e.icon_path.as_deref(), Some("/tmp/i.png"));
    assert_eq!(e.text, "with icon");
}

#[test]
fn child_exit_pid_finalizes_only_after_eof() {
    let _guard = test_lock();
    let mut executor = Executor::new("/tmp/test.tint2rc");
    let mut e = ExecpRuntime::new(0, config("printf 'pid-aware\\n'", 0));
    e.start_with(&mut executor).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    let (pid, status) = loop {
        e.poll(Instant::now());
        if let Some((pid, _, status)) = executor.reap().into_iter().next() {
            break (pid, status);
        }
        assert!(Instant::now() < deadline, "refresh child was not reaped");
        std::thread::sleep(Duration::from_millis(2));
    };
    // Let both pipe read ends observe EOF before delivering the exit.
    while Instant::now() < deadline {
        e.poll(Instant::now());
        if e.pipes_eof() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(e.pipes_eof(), "pipe EOF was not observed in time");
    assert!(e.child.is_some(), "completion has not been delivered yet");

    e.on_child_exit_pid(pid, status);
    for _ in 0..100 {
        e.poll(Instant::now());
        if e.child.is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(e.text, "pid-aware");
    assert!(e.child.is_none());
}

#[test]
fn user_tooltip_wins_even_when_empty() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("printf 'out\\n'", 0, false);
    e.tooltip_user = Some(String::new());
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    assert_eq!(e.tooltip(Instant::now()), None);

    e.tooltip_user = Some("custom".to_owned());
    assert_eq!(e.tooltip(Instant::now()).as_deref(), Some("custom"));
}

#[test]
fn force_update_runs_only_when_idle() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("sleep 0.3; printf done", 0, false);
    e.start_test().unwrap();
    assert!(e.child.is_some());
    e.force_update();
    assert_eq!(
        e.next_update, None,
        "a request while the command runs must be ignored"
    );
    e.drain_until_eof(Duration::from_secs(3));
    assert_eq!(e.text, "done");
    assert_eq!(e.next_update, None);
    e.force_update();
    assert!(e.next_update.is_some());
}

#[test]
fn cleanup_kills_the_process_group() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("sleep 30", 0, false);
    e.start_test().unwrap();
    let pid = e.child.as_ref().expect("refresh child").pid;
    e.cleanup();
    assert!(e.child.is_none());
    wait_dead(pid, Duration::from_secs(2));
}

#[test]
fn child_exit_through_shared_reaper_finalizes_and_schedules() {
    let _guard = test_lock();
    let mut executor = Executor::new("/tmp/test.tint2rc");
    let mut e = ExecpRuntime::new(0, config("printf 'shared\\n'", 5));
    e.start_with(&mut executor).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        e.poll(Instant::now());
        for (pid, kind, status) in executor.reap() {
            assert_eq!(kind, OnExit::Execp { index: 0 });
            e.on_child_exit_pid(pid, status);
        }
        if e.child.is_none() {
            break;
        }
        assert!(Instant::now() < deadline, "refresh did not finalize");
        std::thread::sleep(Duration::from_millis(2));
    }

    assert_eq!(e.text, "shared");
    let last = e.last_update.expect("last update recorded");
    let next = e.next_update.expect("interval schedules a next run");
    assert!(
        next.saturating_duration_since(last) >= Duration::from_secs(5),
        "next update must be one interval after completion"
    );
}

#[test]
fn click_commands_receive_geometry_and_completion_forces_refresh() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("click.txt");
    let command = format!(
        "printf '%s %s %s %s %s %s %s %s %s %s %s %s %s %s %s %s %s %s' \
         \"$EXECP_X\" \"$EXECP_Y\" \"$EXECP_W\" \"$EXECP_H\" \
         \"$TINT2_BUTTON_X\" \"$TINT2_BUTTON_Y\" \"$TINT2_BUTTON_W\" \"$TINT2_BUTTON_H\" \
         \"$TINT2_BUTTON_ALIGNED_X\" \"$TINT2_BUTTON_ALIGNED_Y\" \
         \"$TINT2_BUTTON_ALIGNED_X1\" \"$TINT2_BUTTON_ALIGNED_Y1\" \
         \"$TINT2_BUTTON_ALIGNED_X2\" \"$TINT2_BUTTON_ALIGNED_Y2\" \
         \"$TINT2_BUTTON_PANEL_X1\" \"$TINT2_BUTTON_PANEL_Y1\" \
         \"$TINT2_BUTTON_PANEL_X2\" \"$TINT2_BUTTON_PANEL_Y2\" > '{}'",
        out.display()
    );
    let mut executor = Executor::new("/tmp/test.tint2rc");
    let mut e = ExecpRuntime::new(
        0,
        ExecpConfig {
            command: Some("printf 'base\\n'".to_owned()),
            interval: 0,
            lclick_command: Some(command),
            ..Default::default()
        },
    );
    e.start_with(&mut executor).unwrap();
    pump_until_idle(&mut e, &mut executor, Duration::from_secs(3));
    assert_eq!(e.text, "base");
    let last = e.last_update;
    assert_eq!(e.next_update, None);

    let context = AreaContext {
        x: 10,
        y: 20,
        w: 30,
        h: 40,
        aligned_x: 100,
        aligned_y: 101,
        aligned_x1: 102,
        aligned_y1: 103,
        aligned_x2: 104,
        aligned_y2: 105,
        panel_x1: 106,
        panel_y1: 107,
        panel_x2: 108,
        panel_y2: 109,
    };
    assert!(
        e.click_with(&mut executor, 1, 10, 20, 30, 40, Some(&context))
            .unwrap()
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut click_exited = false;
    while !click_exited {
        for (pid, kind, status) in executor.reap() {
            assert_eq!(kind, OnExit::Execp { index: 0 });
            e.on_child_exit_pid(pid, status);
            click_exited = true;
        }
        assert!(Instant::now() < deadline, "click command did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }

    assert_eq!(
        std::fs::read_to_string(out).unwrap(),
        "10 20 30 40 10 20 30 40 100 101 102 103 104 105 106 107 108 109"
    );
    assert_eq!(e.last_update, last, "a click must not update execp output");
    assert!(
        e.next_update.is_some(),
        "a finished click command requests a refresh"
    );
}

#[test]
fn eof_pipes_are_excluded_from_the_poll_set() {
    let _guard = test_lock();
    // The child closes both captured pipes immediately but keeps running, so
    // the parent must stop polling the EOF descriptors instead of spinning on
    // POLLHUP until the reaper sees the exit.
    let mut e = ExecpRuntime::test_new("exec 1>&- 2>&-; sleep 4", 0, false);
    e.start_test().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !e.pipes_eof() {
        e.poll(Instant::now());
        assert!(Instant::now() < deadline, "pipes did not reach EOF");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(e.child.is_some(), "the child is still running");
    assert!(
        e.poll_fds().is_empty(),
        "EOF descriptors must not be polled"
    );
    assert!(!e.has_new_output);
    assert_eq!(
        poll_timeout_ms(std::slice::from_ref(&e), Instant::now()),
        tint2_app::runtime::execp::EXECP_IDLE_POLL_MS
    );
    e.cleanup();
}

#[test]
fn only_execps_referenced_by_panel_items_run() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.marker");
    let second = dir.path().join("second.marker");
    let mut config = Config::default_tint2();
    config.panel.items = "E".to_owned();
    config.execps = vec![
        ExecpConfig {
            name: "first".to_owned(),
            command: Some(format!("touch '{}'", first.display())),
            ..Default::default()
        },
        ExecpConfig {
            name: "second".to_owned(),
            command: Some(format!("touch '{}'", second.display())),
            ..Default::default()
        },
    ];

    let mut runtimes = build_runtimes(&config);
    assert_eq!(runtimes.len(), 1, "C truncates the list to the E count");
    let mut executor = Executor::new("/tmp/test.tint2rc");
    for runtime in &mut runtimes {
        runtime.start_with(&mut executor).unwrap();
    }
    pump_until_idle(&mut runtimes[0], &mut executor, Duration::from_secs(3));
    assert!(first.exists(), "the referenced executor runs");
    assert!(!second.exists(), "the unreferenced executor never runs");

    let before = runtimes[0].next_update;
    assert_eq!(
        handle_refresh_message(&mut runtimes, 8, 7, 7, b"second"),
        0,
        "refresh for a truncated executor is ignored"
    );
    assert_eq!(runtimes[0].next_update, before);
    assert_eq!(handle_refresh_message(&mut runtimes, 8, 7, 7, b"first"), 1);

    config.panel.items.clear();
    assert!(build_runtimes(&config).is_empty());
    assert_eq!(
        poll_timeout_ms(&[], Instant::now()),
        1000,
        "no executors means the 1 s idle timeout"
    );
}

#[test]
fn click_without_command_forces_update() {
    let _guard = test_lock();
    let mut executor = Executor::new("/tmp/test.tint2rc");
    let mut e = ExecpRuntime::new(0, config("printf refreshed\\n", 0));
    e.start_with(&mut executor).unwrap();
    pump_until_idle(&mut e, &mut executor, Duration::from_secs(3));
    assert_eq!(e.next_update, None);

    assert!(!e.click_with(&mut executor, 1, 0, 0, 10, 10, None).unwrap());
    assert!(e.next_update.is_some());
}

#[test]
fn click_spawn_error_is_logged_and_ignored() {
    let _guard = test_lock();
    let mut executor = Executor::new("/tmp/test.tint2rc");
    let mut e = ExecpRuntime::new(
        0,
        ExecpConfig {
            lclick_command: Some(String::new()),
            ..Default::default()
        },
    );
    assert!(!e.click_or_log(&mut executor, 1, 0, 0, 10, 10, None));
}

#[test]
fn unrelated_child_exit_pid_leaves_refresh_untouched() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("sleep 0.3; printf done", 0, false);
    e.start_test().unwrap();
    let refresh_pid = e.child.as_ref().expect("refresh child").pid;

    e.on_child_exit_pid(refresh_pid.wrapping_add(1000), ExitStatus::from_raw(0));
    assert!(
        e.child.is_some(),
        "unrelated pid must not complete the refresh"
    );
    assert_eq!(e.next_update, None);
    assert_eq!(e.text, "");

    e.drain_until_eof(Duration::from_secs(3));
    assert_eq!(e.text, "done");
}

#[test]
fn click_exit_during_refresh_does_not_finalize_it() {
    let _guard = test_lock();
    let mut executor = Executor::new("/tmp/test.tint2rc");
    let mut e = ExecpRuntime::new(
        0,
        ExecpConfig {
            command: Some("sleep 1; printf 'done\\n'".to_owned()),
            interval: 0,
            lclick_command: Some("true".to_owned()),
            ..Default::default()
        },
    );
    e.start_with(&mut executor).unwrap();
    let refresh_pid = e.child.as_ref().expect("refresh child").pid;
    assert!(e.click_with(&mut executor, 1, 0, 0, 1, 1, None).unwrap());

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut click_exited = false;
    while !click_exited {
        for (pid, kind, status) in executor.reap() {
            assert_eq!(kind, OnExit::Execp { index: 0 });
            e.on_child_exit_pid(pid, status);
            if pid != refresh_pid {
                click_exited = true;
            }
        }
        assert!(Instant::now() < deadline, "click command did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }

    assert!(
        e.child
            .as_ref()
            .is_some_and(|child| child.pid == refresh_pid),
        "click completion finalized the active refresh"
    );
    assert_eq!(
        e.next_update, None,
        "click refresh is deferred while running"
    );
    assert_eq!(e.text, "");

    pump_until_idle(&mut e, &mut executor, Duration::from_secs(4));
    assert_eq!(e.text, "done");
}
#[test]
fn exit_before_eof_finalizes_only_after_eof() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("(sleep 0.3; printf late) &", 0, false);
    e.start_test().unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut reaped = Vec::new();
    while reaped.is_empty() {
        e.poll(Instant::now());
        reaped = e.reap_local();
        assert!(Instant::now() < deadline, "direct child was not reaped");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(reaped.len(), 1);
    assert!(
        e.child.is_some(),
        "the grandchild still holds the pipes; finalize must wait for EOF"
    );
    e.poll(Instant::now());
    assert_eq!(e.text, "", "no output is applied before EOF");

    for _ in 0..250 {
        e.poll(Instant::now());
        if e.child.is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(e.text, "late");
    assert!(e.child.is_none());
}

#[test]
fn cleanup_after_reaped_child_does_not_signal_old_group() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("grandchild.pid");
    let command = format!("sleep 30 & echo $! > '{}'; exit 0", out.display());
    let mut e = ExecpRuntime::test_new(&command, 0, false);
    e.start_test().unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    while !out.exists() {
        assert!(Instant::now() < deadline, "grandchild pid was not written");
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut reaped = Vec::new();
    while reaped.is_empty() {
        e.poll(Instant::now());
        reaped = e.reap_local();
        assert!(Instant::now() < deadline, "direct child was not reaped");
        std::thread::sleep(Duration::from_millis(2));
    }
    let grandchild: u32 = std::fs::read_to_string(&out)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let started = Instant::now();
    e.cleanup();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "cleanup of a reaped child must not hang"
    );
    assert!(e.child.is_none());
    // SAFETY: signal 0 only probes the grandchild pid.
    assert_eq!(
        unsafe { libc::kill(grandchild as libc::pid_t, 0) },
        0,
        "cleanup signaled the old process group after the child was reaped"
    );
    // Let the test clean up its grandchild.
    // SAFETY: the pid names the background `sleep` we started.
    unsafe { libc::kill(grandchild as libc::pid_t, libc::SIGKILL) };
    wait_dead(grandchild, Duration::from_secs(2));
}

#[test]
fn drop_cleanup_kills_refresh_child() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("sleep 30", 0, false);
    e.start_test().unwrap();
    let pid = e.child.as_ref().expect("refresh child").pid;
    drop(e);
    wait_dead(pid, Duration::from_secs(2));
}

#[test]
fn cleanup_does_not_signal_other_process_groups() {
    let _guard = test_lock();
    let mut bystander = std::process::Command::new("sleep")
        .arg("5")
        .spawn()
        .unwrap();
    let mut e = ExecpRuntime::test_new("sleep 30", 0, false);
    e.start_test().unwrap();
    let pid = e.child.as_ref().expect("refresh child").pid;
    e.cleanup();
    wait_dead(pid, Duration::from_secs(2));
    assert!(
        bystander.try_wait().unwrap().is_none(),
        "killpg reached an unrelated process group"
    );
    let _ = bystander.kill();
    let _ = bystander.wait();
}

#[test]
fn buttons_two_through_five_receive_geometry() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let mut executor = Executor::new("/tmp/test.tint2rc");
    let mut config = ExecpConfig {
        command: Some("printf base\\n".to_owned()),
        interval: 0,
        ..Default::default()
    };
    let mut files = Vec::new();
    for (button, name) in [(2, "middle"), (3, "right"), (4, "up"), (5, "down")] {
        let path = dir.path().join(format!("{name}.txt"));
        let command = format!(
            "printf '%s %s %s %s' \"$EXECP_X\" \"$EXECP_Y\" \"$EXECP_W\" \"$EXECP_H\" > '{}'",
            path.display()
        );
        match button {
            2 => config.mclick_command = Some(command),
            3 => config.rclick_command = Some(command),
            4 => config.uwheel_command = Some(command),
            5 => config.dwheel_command = Some(command),
            _ => unreachable!(),
        }
        files.push((button, path));
    }

    let mut e = ExecpRuntime::new(0, config);
    e.start_with(&mut executor).unwrap();
    pump_until_idle(&mut e, &mut executor, Duration::from_secs(3));

    for (offset, (button, path)) in files.iter().enumerate() {
        assert!(
            e.click_with(&mut executor, *button, offset as i32, 2, 3, 4, None)
                .unwrap()
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut exited = false;
        while !exited {
            for (pid, kind, status) in executor.reap() {
                assert_eq!(kind, OnExit::Execp { index: 0 });
                e.on_child_exit_pid(pid, status);
                exited = true;
            }
            assert!(Instant::now() < deadline, "button {button} did not finish");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            format!("{offset} 2 3 4")
        );
    }
}

#[test]
fn repeated_child_exit_is_a_noop() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("printf 'once\\n'", 0, false);
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    let text = e.text.clone();
    let last = e.last_update;
    let next = e.next_update;

    let status = ExitStatus::from_raw(0);
    e.on_child_exit_pid(u32::MAX - 1, status);
    e.on_child_exit_pid(u32::MAX - 1, status);
    e.poll(Instant::now());

    assert_eq!(e.text, text);
    assert_eq!(e.last_update, last);
    assert_eq!(e.next_update, next);
    assert!(e.child.is_none());
}

#[test]
fn max_interval_schedules_without_panic() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("printf 'max\\n'", i32::MAX, false);
    e.start_test().unwrap();
    e.drain_until_eof(Duration::from_secs(3));
    assert_eq!(e.text, "max");
    let last = e.last_update.expect("last update");
    let next = e.next_update.expect("next update scheduled");
    assert!(next > last);
}

#[test]
fn spawn_failure_schedules_an_explicit_retry() {
    let _guard = test_lock();
    let mut e = ExecpRuntime::test_new("printf 'a\0b'", 0, false);
    let before = Instant::now();
    assert!(e.start_test().is_err(), "NUL command must fail to spawn");
    assert!(e.child.is_none());
    let next = e.next_update.expect("retry must be scheduled");
    assert!(
        next.saturating_duration_since(before) >= Duration::from_millis(900),
        "retry is too soon: {next:?}"
    );
}

#[test]
fn negative_continuous_is_clamped() {
    let e = ExecpRuntime::new(
        0,
        ExecpConfig {
            continuous: -3,
            ..Default::default()
        },
    );
    assert_eq!(e.backend.continuous, 0);
}

#[test]
fn user_tooltip_is_capped_on_a_char_boundary() {
    let mut e = ExecpRuntime::test_new("true", 0, false);
    let mut text = "a".repeat(4095);
    text.push('é');
    e.tooltip_user = Some(text);
    let tooltip = e.tooltip(Instant::now()).expect("user tooltip");
    assert!(tooltip.len() <= 4096);
    assert!(tooltip.is_char_boundary(tooltip.len()));
}
