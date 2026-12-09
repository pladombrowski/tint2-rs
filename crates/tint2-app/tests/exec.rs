//! `tint2_app::exec` contract: environment variables, shell/chdir semantics,
//! terminal fallback and child reaping.
//!
//! The executor never mutates the parent environment; the `TINT2_*` variables
//! exist only in the spawned child. Every test here holds [`TEST_LOCK`]
//! because some tests mutate the process environment and the child registry
//! reaps with `waitpid(-1)`, both process-global.

use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tint2_app::children::OnExit;
use tint2_app::exec::{AreaContext, Executor, wait_for_child};

static TEST_LOCK: Mutex<()> = Mutex::new(());

const TERMINAL_PROBE_COMMAND: &str = "printf probe > \"$OUT\"";

fn test_lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The geometry used by the exact env-contract test.
fn area() -> AreaContext {
    AreaContext {
        x: 11,
        y: 22,
        w: 33,
        h: 44,
        aligned_x: 55,
        aligned_y: 66,
        aligned_x1: 1,
        aligned_y1: 2,
        aligned_x2: 3,
        aligned_y2: 4,
        panel_x1: 5,
        panel_y1: 6,
        panel_x2: 7,
        panel_y2: 8,
    }
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("temporary paths are UTF-8")
}

/// Sets a process environment variable for one test and restores it on drop.
/// The caller must hold [`TEST_LOCK`]; edition 2024 makes env mutation
/// `unsafe`.
struct EnvGuard {
    name: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(name: &'static str, value: &str) -> Self {
        let previous = std::env::var_os(name);
        // SAFETY: the caller holds TEST_LOCK; no other thread reads or writes
        // the environment concurrently.
        unsafe { std::env::set_var(name, value) };
        Self { name, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: same as `EnvGuard::set`; the guard lives inside a
        // TEST_LOCK section.
        unsafe {
            match &self.previous {
                Some(value) => std::env::set_var(self.name, value),
                None => std::env::remove_var(self.name),
            }
        }
    }
}

#[test]
fn exports_tint2_config_and_button_geometry() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("env.txt");
    let mut executor = Executor::new("/tmp/test.tint2rc");
    let pid = executor
        .spawn(
            "printf '%s %s %s' \"$TINT2_CONFIG\" \"$TINT2_BUTTON_X\" \"$TINT2_BUTTON_W\" > \"$OUT\"",
            None,
            None,
            Some(&area()),
            false,
            false,
            Some(&[("OUT", path_str(&out))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(
        std::fs::read_to_string(out).unwrap(),
        "/tmp/test.tint2rc 11 33"
    );
}

#[test]
fn unset_vars_only_live_in_child() {
    let _guard = test_lock();
    // SAFETY: `TEST_LOCK` serializes every test in this binary; no other
    // thread reads the environment while it is mutated here.
    unsafe { std::env::remove_var("TINT2_BUTTON_X") };
    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn("true", None, None, None, false, false, None)
        .unwrap();
    wait_for_child(pid).unwrap();
    assert!(std::env::var_os("TINT2_BUTTON_X").is_none());
}

#[test]
fn parent_env_sentinel_is_not_mutated_and_not_leaked() {
    let _guard = test_lock();
    let _env = EnvGuard::set("TINT2_BUTTON_X", "parent-sentinel");
    let dir = tempfile::tempdir().unwrap();
    let with_area = dir.path().join("with_area.txt");
    let without_area = dir.path().join("without_area.txt");
    let mut executor = Executor::new("/x");

    let pid = executor
        .spawn(
            "printf '%s' \"${TINT2_BUTTON_X-unset}\" > \"$OUT\"",
            None,
            None,
            Some(&area()),
            false,
            false,
            Some(&[("OUT", path_str(&with_area))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(std::fs::read_to_string(&with_area).unwrap(), "11");
    assert_eq!(
        std::env::var("TINT2_BUTTON_X").unwrap(),
        "parent-sentinel",
        "spawn must not mutate the parent environment"
    );

    let pid = executor
        .spawn(
            "printf '%s' \"${TINT2_BUTTON_X-unset}\" > \"$OUT\"",
            None,
            None,
            None,
            false,
            false,
            Some(&[("OUT", path_str(&without_area))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(
        std::fs::read_to_string(&without_area).unwrap(),
        "unset",
        "an area-less child must not inherit TINT2_BUTTON_X"
    );
    assert_eq!(
        std::env::var("TINT2_BUTTON_X").unwrap(),
        "parent-sentinel",
        "spawn must not mutate the parent environment"
    );
}

#[test]
fn chdir_and_shell_semantics() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("cwd.txt");
    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            "pwd > \"$OUT\"",
            Some(path_str(dir.path())),
            None,
            None,
            false,
            false,
            Some(&[("OUT", path_str(&out))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(
        std::fs::read_to_string(out).unwrap().trim(),
        path_str(dir.path())
    );
}

#[test]
fn bad_cwd_returns_error_without_registering() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    let mut executor = Executor::new("/x");
    let error = executor
        .spawn(
            "true",
            Some(path_str(&missing)),
            None,
            None,
            false,
            false,
            None,
        )
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert!(
        executor.reap().is_empty(),
        "a failed spawn must not be registered"
    );
}

#[test]
fn closes_inherited_descriptors_but_keeps_stdio() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("secret.txt");
    std::fs::write(&secret, "secret").unwrap();
    let file = std::fs::File::open(&secret).unwrap();
    let fd = file.as_raw_fd();
    // Clear FD_CLOEXEC so a plain fork+exec would pass this descriptor on;
    // `close_extra_fds` in the child must remove it.
    // SAFETY: `fcntl` reads/writes flags on our own open descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert!(flags >= 0, "F_GETFD: {}", std::io::Error::last_os_error());
    // SAFETY: same descriptor and valid flags from `F_GETFD`.
    assert_eq!(
        unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) },
        0
    );

    let out = dir.path().join("fds.txt");
    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            "ls -l /proc/self/fd > \"$OUT\"",
            None,
            None,
            None,
            false,
            false,
            Some(&[("OUT", path_str(&out))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());

    let listing = std::fs::read_to_string(&out).unwrap();
    assert!(
        !listing.contains(path_str(&secret)),
        "inherited descriptor leaked into the child:\n{listing}"
    );
    for stdio in [" 0 -> ", " 1 -> ", " 2 -> "] {
        assert!(
            listing.lines().any(|line| line.contains(stdio)),
            "missing inherited stdio {stdio:?} in:\n{listing}"
        );
    }
    drop(file);
}

#[test]
fn marks_high_descriptors_cloexec() {
    let _guard = test_lock();
    // SAFETY: `getrlimit` only writes the out-parameter.
    let mut limit: libc::rlimit = unsafe { std::mem::zeroed() };
    let soft = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0 {
        limit.rlim_cur as usize
    } else {
        1024
    };
    if soft <= 1100 {
        eprintln!("skipping high-fd test: RLIMIT_NOFILE={soft}");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("secret.txt");
    std::fs::write(&secret, "secret").unwrap();
    let mut files = Vec::with_capacity(1100);
    for _ in 0..1100 {
        let file = std::fs::File::open(&secret).unwrap();
        let fd = file.as_raw_fd();
        // SAFETY: `fcntl` reads/writes flags on our own descriptor.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(flags >= 0, "F_GETFD: {}", std::io::Error::last_os_error());
        // SAFETY: same descriptor, flags from F_GETFD.
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) },
            0
        );
        files.push(file);
    }

    let out = dir.path().join("fds.txt");
    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            "ls -l /proc/self/fd > \"$OUT\"",
            None,
            None,
            None,
            false,
            false,
            Some(&[("OUT", path_str(&out))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());

    let listing = std::fs::read_to_string(&out).unwrap();
    assert!(
        !listing.contains(path_str(&secret)),
        "high descriptor leaked into the child:\n{listing}"
    );
    let count = listing.lines().count();
    assert!(
        count <= 10,
        "child retained {count} descriptors:\n{listing}"
    );
    drop(files);
}

#[test]
fn child_is_session_leader() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("sid.txt");
    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            "echo $$ $(ps -o sid= -p $$) > \"$OUT\"",
            None,
            None,
            None,
            false,
            false,
            Some(&[("OUT", path_str(&out))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    let text = std::fs::read_to_string(out).unwrap();
    let mut fields = text.split_whitespace();
    let shell_pid: u32 = fields.next().expect("shell pid").parse().unwrap();
    let session_id: u32 = fields.next().expect("session id").parse().unwrap();
    assert_eq!(shell_pid, pid);
    assert_eq!(
        session_id, pid,
        "setsid must make the child its own session leader"
    );
}

#[test]
fn exports_every_button_variable_with_area() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("vars.txt");
    let mut executor = Executor::new("/tmp/all.tint2rc");
    let pid = executor
        .spawn(
            "env > \"$OUT\"",
            None,
            None,
            Some(&area()),
            false,
            false,
            Some(&[("OUT", path_str(&out))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    let env = std::fs::read_to_string(out).unwrap();
    let expected = [
        ("TINT2_CONFIG", "/tmp/all.tint2rc"),
        ("TINT2_BUTTON_X", "11"),
        ("TINT2_BUTTON_Y", "22"),
        ("TINT2_BUTTON_W", "33"),
        ("TINT2_BUTTON_H", "44"),
        ("TINT2_BUTTON_ALIGNED_X", "55"),
        ("TINT2_BUTTON_ALIGNED_Y", "66"),
        ("TINT2_BUTTON_ALIGNED_X1", "1"),
        ("TINT2_BUTTON_ALIGNED_Y1", "2"),
        ("TINT2_BUTTON_ALIGNED_X2", "3"),
        ("TINT2_BUTTON_ALIGNED_Y2", "4"),
        ("TINT2_BUTTON_PANEL_X1", "5"),
        ("TINT2_BUTTON_PANEL_Y1", "6"),
        ("TINT2_BUTTON_PANEL_X2", "7"),
        ("TINT2_BUTTON_PANEL_Y2", "8"),
    ];
    assert_eq!(expected.len(), 15);
    for (name, value) in expected {
        let line = format!("{name}={value}");
        assert!(
            env.lines().any(|candidate| candidate == line),
            "missing {line} in:\n{env}"
        );
    }
}

#[test]
fn extra_env_is_applied_last() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("override.txt");
    let mut executor = Executor::new("/tmp/default.tint2rc");
    let pid = executor
        .spawn(
            "printf '%s|%s' \"$TINT2_CONFIG\" \"$EXTRA\" > \"$OUT\"",
            None,
            None,
            None,
            false,
            false,
            Some(&[
                ("TINT2_CONFIG", "/override.tint2rc"),
                ("EXTRA", "extra-value"),
                ("OUT", path_str(&out)),
            ]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(
        std::fs::read_to_string(out).unwrap(),
        "/override.tint2rc|extra-value"
    );
}

#[test]
fn rejects_only_the_empty_command() {
    let _guard = test_lock();
    let mut executor = Executor::new("/x");
    let err = executor
        .spawn("", None, None, None, false, false, None)
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
}

#[test]
fn nul_in_command_or_env_is_rejected() {
    let _guard = test_lock();
    let mut executor = Executor::new("/x");
    let err = executor
        .spawn("printf 'a\0b'", None, None, None, false, false, None)
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
    let err = executor
        .spawn(
            "true",
            None,
            None,
            None,
            false,
            false,
            Some(&[("OUT", "bad\0value")]),
        )
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
    assert!(executor.reap().is_empty());
}

#[test]
fn wait_for_child_rejects_pids_above_pid_t_max() {
    let err = wait_for_child(u32::MAX).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
}

#[test]
fn wait_for_child_rejects_pid_zero() {
    let err = wait_for_child(0).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
}

#[test]
fn whitespace_only_command_runs_through_shell() {
    let _guard = test_lock();
    let mut executor = Executor::new("/x");
    for command in ["   ", "\t\n "] {
        let pid = executor
            .spawn(command, None, None, None, false, false, None)
            .unwrap();
        assert!(
            wait_for_child(pid).unwrap().success(),
            "command {command:?} should spawn"
        );
    }
}

#[test]
fn runs_through_sh_with_pipeline_and_assignment() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("shell.txt");
    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            "value=abc=def; printf '%s' \"$value\" | tr a-z A-Z > \"$OUT\"",
            None,
            None,
            None,
            false,
            false,
            Some(&[("OUT", path_str(&out))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(std::fs::read_to_string(out).unwrap(), "ABC=DEF");
}

fn system_sh() -> std::path::PathBuf {
    if Path::new("/bin/sh").exists() {
        return Path::new("/bin/sh").to_path_buf();
    }
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        let candidate = dir.join("sh");
        if candidate.exists() {
            return candidate;
        }
    }
    panic!("no sh found on this system");
}

#[test]
fn terminal_uses_x_terminal_emulator_with_split_arguments() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let marker = dir.path().join("terminal.txt");
    let fake = bin.join("x-terminal-emulator");
    std::fs::write(
        &fake,
        "#!/bin/sh\nprintf '%s' \"$*\" > \"$TERMINAL_MARKER\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = dir.path().join("should-not-exist.txt");

    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            "printf executed > \"$OUT\"",
            None,
            None,
            None,
            true,
            false,
            Some(&[
                ("PATH", path_str(&bin)),
                ("TERMINAL_MARKER", path_str(&marker)),
                ("OUT", path_str(&out)),
            ]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(
        std::fs::read_to_string(marker).unwrap(),
        "-e printf executed > $OUT"
    );
    assert!(
        !out.exists(),
        "the fake terminal must receive, not run, args"
    );
}

#[test]
fn relative_path_is_resolved_against_child_cwd() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let child_cwd = dir.path().join("child");
    let bin = child_cwd.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let marker = dir.path().join("terminal.txt");
    let fake = bin.join("x-terminal-emulator");
    std::fs::write(
        &fake,
        "#!/bin/sh\nprintf from-child-cwd > \"$TERMINAL_MARKER\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = dir.path().join("must-not-exist.txt");

    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            "printf fellback > \"$OUT\"",
            Some(path_str(&child_cwd)),
            None,
            None,
            true,
            false,
            Some(&[
                ("PATH", "bin"),
                ("TERMINAL_MARKER", path_str(&marker)),
                ("OUT", path_str(&out)),
            ]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "from-child-cwd");
    assert!(
        !out.exists(),
        "a relative PATH entry must be resolved against the child cwd"
    );
}

#[test]
fn terminal_falls_back_to_shell_when_x_terminal_emulator_is_missing() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(system_sh(), bin.join("sh")).unwrap();
    let out = dir.path().join("fallback.txt");

    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            "printf fallback > \"$OUT\"",
            None,
            None,
            None,
            true,
            false,
            Some(&[("PATH", path_str(&bin)), ("OUT", path_str(&out))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(std::fs::read_to_string(out).unwrap(), "fallback");
}

#[test]
fn broken_terminal_exec_falls_back_to_shell() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let fake = bin.join("x-terminal-emulator");
    std::fs::write(&fake, "#!/nonexistent/interpreter\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(system_sh(), bin.join("sh")).unwrap();
    let out = dir.path().join("fallback.txt");

    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            "printf fellback > \"$OUT\"",
            None,
            None,
            None,
            true,
            false,
            Some(&[("PATH", path_str(&bin)), ("OUT", path_str(&out))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(
        std::fs::read_to_string(out).unwrap(),
        "fellback",
        "exec failure must be reported and trigger the shell fallback"
    );
}

#[test]
fn broken_shell_exec_is_reported() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let sh = bin.join("sh");
    std::fs::write(&sh, "#!/nonexistent/interpreter\n").unwrap();
    std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut executor = Executor::new("/x");
    let error = executor
        .spawn(
            "true",
            None,
            None,
            None,
            false,
            false,
            Some(&[("PATH", path_str(&bin))]),
        )
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert!(executor.reap().is_empty());
}

/// Runs in a subprocess started by [`terminal_fallback_logs_c_text`] so the
/// library's stderr lines can be captured.
#[test]
#[ignore = "run as a subprocess by terminal_fallback_logs_c_text"]
fn terminal_log_probe() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(system_sh(), bin.join("sh")).unwrap();
    let out = dir.path().join("probe.txt");

    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            TERMINAL_PROBE_COMMAND,
            None,
            None,
            None,
            true,
            false,
            Some(&[("PATH", path_str(&bin)), ("OUT", path_str(&out))]),
        )
        .unwrap();
    assert!(wait_for_child(pid).unwrap().success());
    assert_eq!(std::fs::read_to_string(out).unwrap(), "probe");
}

#[test]
fn terminal_fallback_logs_c_text() {
    let _guard = test_lock();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "terminal_log_probe",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "probe failed: {}\nstderr:\n{stderr}",
        output.status
    );
    assert!(
        stderr.contains(&format!(
            "tint2: executing in x-terminal-emulator: {TERMINAL_PROBE_COMMAND}"
        )),
        "missing executing line; stderr:\n{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "tint2: could not execute command in x-terminal-emulator: {TERMINAL_PROBE_COMMAND}, executting in shell"
        )),
        "missing fallback line; stderr:\n{stderr}"
    );
}

#[test]
fn failing_terminal_does_not_fall_back() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let fake = bin.join("x-terminal-emulator");
    std::fs::write(&fake, "#!/bin/sh\nexit 7\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Present so a fallback would succeed and write OUT; its absence proves
    // the terminal path was taken.
    std::os::unix::fs::symlink(system_sh(), bin.join("sh")).unwrap();
    let out = dir.path().join("must-not-exist.txt");

    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn(
            "printf fellback > \"$OUT\"",
            None,
            None,
            None,
            true,
            false,
            Some(&[("PATH", path_str(&bin)), ("OUT", path_str(&out))]),
        )
        .unwrap();
    let reaped = poll_executor_reap(&mut executor, 1);
    assert_eq!(reaped.len(), 1);
    assert_eq!(reaped[0].0, pid);
    assert_eq!(reaped[0].1, OnExit::None);
    assert_eq!(reaped[0].2.code(), Some(7));
    assert!(
        !out.exists(),
        "a terminal that started must not trigger the sh fallback"
    );
}

fn poll_executor_reap(
    executor: &mut Executor,
    want: usize,
) -> Vec<(u32, OnExit, std::process::ExitStatus)> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut reaped = Vec::new();
    while reaped.len() < want {
        reaped.extend(executor.reap());
        if reaped.len() >= want {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "executor did not reap {want} child(ren)"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    reaped
}

#[test]
fn executor_registers_spawned_pid_as_none() {
    let _guard = test_lock();
    let mut executor = Executor::new("/x");
    let pid = executor
        .spawn("true", None, None, None, false, false, None)
        .unwrap();
    let reaped = poll_executor_reap(&mut executor, 1);
    assert_eq!(reaped.len(), 1);
    assert_eq!(reaped[0].0, pid);
    assert_eq!(reaped[0].1, OnExit::None);
    assert!(reaped[0].2.success());
}

#[test]
fn spawn_with_on_exit_registers_execp_and_startup() {
    let _guard = test_lock();
    let mut executor = Executor::new("/x");
    let execp_pid = executor
        .spawn_with_on_exit(
            "exit 3",
            None,
            None,
            None,
            false,
            false,
            None,
            OnExit::Execp { index: 7 },
        )
        .unwrap();
    let startup_pid = executor
        .spawn_with_on_exit(
            "exit 4",
            None,
            None,
            None,
            false,
            false,
            None,
            OnExit::Startup {
                id: "startup-7".to_string(),
            },
        )
        .unwrap();
    let reaped = poll_executor_reap(&mut executor, 2);
    assert_eq!(reaped.len(), 2);
    let execp = reaped
        .iter()
        .find(|(pid, _, _)| *pid == execp_pid)
        .expect("execp child reaped");
    assert_eq!(execp.1, OnExit::Execp { index: 7 });
    assert_eq!(execp.2.code(), Some(3));
    let startup = reaped
        .iter()
        .find(|(pid, _, _)| *pid == startup_pid)
        .expect("startup child reaped");
    assert_eq!(
        startup.1,
        OnExit::Startup {
            id: "startup-7".to_string()
        }
    );
    assert_eq!(startup.2.code(), Some(4));
}

#[test]
fn spawn_argv_terminal_uses_dash_e_and_registers_the_child() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let marker = dir.path().join("terminal-argv.txt");
    let fake = bin.join("x-terminal-emulator");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut executor = Executor::new("/x");
    let argv = vec!["program with space".to_owned(), "$HOME".to_owned()];
    let pid = executor
        .spawn_argv(&argv, None, true, false, Some(&[("PATH", path_str(&bin))]))
        .expect("terminal spawn_argv");
    let reaped = poll_executor_reap(&mut executor, 1);
    assert!(
        reaped.iter().any(|(reaped_pid, _, _)| *reaped_pid == pid),
        "spawn_argv must register its child"
    );
    assert_eq!(
        std::fs::read_to_string(&marker)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        vec!["-e", "program with space", "$HOME"]
    );
}

#[test]
fn spawn_argv_keeps_literal_arguments_cwd_and_environment() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let child_cwd = dir.path().join("cwd");
    std::fs::create_dir(&child_cwd).unwrap();
    let script = dir.path().join("argv-env.sh");
    let marker = dir.path().join("argv-env.txt");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$PWD\" \"$TINT2_ARGV_TEST\" \"$@\" > \"{}\"\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut executor = Executor::new("/x");
    let argv = vec![
        script.display().to_string(),
        "a b".to_owned(),
        "$HOME".to_owned(),
        "`id`".to_owned(),
    ];
    let pid = executor
        .spawn_argv(
            &argv,
            Some(path_str(&child_cwd)),
            false,
            false,
            Some(&[("TINT2_ARGV_TEST", "value")]),
        )
        .expect("direct spawn_argv");
    let reaped = poll_executor_reap(&mut executor, 1);
    assert!(reaped.iter().any(|(reaped_pid, _, _)| *reaped_pid == pid));
    let lines: Vec<String> = std::fs::read_to_string(&marker)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        lines,
        vec![
            std::fs::canonicalize(&child_cwd)
                .unwrap()
                .display()
                .to_string(),
            "value".to_owned(),
            "a b".to_owned(),
            "$HOME".to_owned(),
            "`id`".to_owned(),
        ]
    );
}

#[test]
fn spawn_argv_terminal_missing_emulator_fails() {
    let _guard = test_lock();
    let dir = tempfile::tempdir().unwrap();
    let mut executor = Executor::new("/x");
    let error = executor
        .spawn_argv(
            &["/bin/true".to_owned()],
            None,
            true,
            false,
            Some(&[("PATH", path_str(dir.path()))]),
        )
        .expect_err("missing x-terminal-emulator must fail");
    assert_eq!(error.kind(), ErrorKind::NotFound);
}
