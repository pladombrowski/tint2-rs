//! Task 38 startup-notification integration tests.
//!
//! These need an X server but never touch the live desktop. Run them against
//! the Xephyr lab:
//!
//! ```text
//! TINT2_TEST_DISPLAY=:99 cargo test -p tint2-app --test startup
//! ```

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use tint2_app::exec::Executor;
use tint2_x11::{X11, is_live_display};

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn test_lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn test_display() -> Option<String> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping startup test: refusing display {display:?}");
        return None;
    }
    Some(display)
}

fn connect(display: &str) -> X11 {
    match X11::connect_to_display(display) {
        Ok(x11) => x11,
        Err(error) if std::env::var_os("TINT2_TEST_DISPLAY").is_some() => {
            panic!("TINT2_TEST_DISPLAY={display} is set but the connection failed: {error}")
        }
        Err(error) => panic!("cannot connect to {display}: {error}"),
    }
}

struct SnHarness {
    consumer: Child,
    out: std::path::PathBuf,
    messages: std::path::PathBuf,
    _lock: MutexGuard<'static, ()>,
}

impl SnHarness {
    fn start(display: &str, dir: &Path) -> Self {
        let lock = test_lock();
        let out = dir.join("desktop-startup-id");
        let messages = dir.join("messages");
        let consumer = Command::new(env!("CARGO_BIN_EXE_sn_consumer"))
            .arg("--out")
            .arg(&messages)
            .env("DISPLAY", display)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start sn_consumer");
        let harness = Self {
            consumer,
            out,
            messages,
            _lock: lock,
        };
        harness.wait_until(Duration::from_secs(5), |harness| harness.messages.exists());
        harness
    }

    fn out_path(&self) -> &str {
        self.out.to_str().expect("UTF-8 temp path")
    }

    fn wait_until(&self, timeout: Duration, condition: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if condition(self) {
                return;
            }
            sleep(Duration::from_millis(10));
        }
        assert!(condition(self), "condition not met within {timeout:?}");
    }

    fn messages(&self) -> Vec<String> {
        fs::read_to_string(&self.messages)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn child_env(&self) -> String {
        fs::read_to_string(&self.out).unwrap_or_default()
    }
}

impl Drop for SnHarness {
    fn drop(&mut self) {
        let _ = self.consumer.kill();
        let _ = self.consumer.wait();
    }
}

#[test]
fn launch_sends_new_and_sets_desktop_startup_id() {
    let Some(display) = test_display() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let harness = SnHarness::start(&display, dir.path());
    let x11 = Rc::new(connect(&display));
    let mut executor = Executor::new("/x");
    executor.set_startup(Rc::clone(&x11), true);

    let out = harness.out_path().to_owned();
    executor
        .spawn(
            "printf '%s' \"$DESKTOP_STARTUP_ID\" > \"$OUT\"",
            None,
            Some("My App"),
            None,
            false,
            true,
            Some(&[("OUT", out.as_str())]),
        )
        .unwrap();

    harness.wait_until(Duration::from_secs(5), |harness| {
        !harness.messages().is_empty() && !harness.child_env().is_empty()
    });
    let message = harness.messages()[0].clone();
    let id = harness.child_env();
    assert!(message.starts_with("new: "), "{message:?}");
    for expected in [
        format!("ID={id}"),
        "NAME=\"My App\"".to_owned(),
        "APPLICATION=tint2".to_owned(),
        "SCREEN=0".to_owned(),
    ] {
        assert!(
            message.contains(&expected),
            "missing {expected:?} in {message:?}"
        );
    }
    assert!(message.contains("BIN=\"printf"), "{message:?}");
    assert!(id.starts_with("tint2-"), "{id:?}");
}

#[test]
fn startup_flag_off_means_no_id_and_no_message() {
    let Some(display) = test_display() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let harness = SnHarness::start(&display, dir.path());
    let x11 = Rc::new(connect(&display));
    let mut executor = Executor::new("/x");
    executor.set_startup(Rc::clone(&x11), true);

    let out = harness.out_path().to_owned();
    executor
        .spawn(
            "printf '%s' \"$DESKTOP_STARTUP_ID\" > \"$OUT\"",
            None,
            None,
            None,
            false,
            false,
            Some(&[("OUT", out.as_str())]),
        )
        .unwrap();

    harness.wait_until(Duration::from_secs(5), |harness| harness.out.exists());
    sleep(Duration::from_millis(200));
    assert_eq!(harness.child_env(), "");
    assert!(harness.messages().is_empty(), "{:?}", harness.messages());
}

#[test]
fn startup_notifications_disabled_means_no_id_and_no_message() {
    let Some(display) = test_display() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let harness = SnHarness::start(&display, dir.path());
    let x11 = Rc::new(connect(&display));
    let mut executor = Executor::new("/x");
    executor.set_startup(Rc::clone(&x11), false);

    let out = harness.out_path().to_owned();
    executor
        .spawn(
            "printf '%s' \"$DESKTOP_STARTUP_ID\" > \"$OUT\"",
            None,
            None,
            None,
            false,
            true,
            Some(&[("OUT", out.as_str())]),
        )
        .unwrap();

    harness.wait_until(Duration::from_secs(5), |harness| harness.out.exists());
    sleep(Duration::from_millis(200));
    assert_eq!(harness.child_env(), "");
    assert!(harness.messages().is_empty(), "{:?}", harness.messages());
}
