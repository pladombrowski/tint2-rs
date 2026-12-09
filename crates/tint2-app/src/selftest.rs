//! `--test` / `--test-verbose`, a port of C `util/test.c::run_all_tests`.
//!
//! C forks a child per test and writes `test_<name>.log`. An installed Rust
//! binary cannot run the cargo suite, so these are focused, X11-free checks of
//! the same primitives. The CLI contract is preserved: one summary line, one
//! line per test, failure details only under `--test-verbose`, and exit 0 even
//! when a test fails. The real regression suite remains `cargo test`.

use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::panic::{AssertUnwindSafe, catch_unwind};

use tint2_config::{Config, parse_str, write_config};
use tint2_core::color::Color;
use tint2_core::strnatcmp::strnatcmp;

use crate::desktop::{DesktopEntry, expand_exec};
use crate::runtime::battery::{
    BatteryState, BatteryTime, ChargeState, format_battery, read_battery_state,
};
use crate::runtime::xdnd::{command_argv, parse_payload};

#[derive(Clone, Copy)]
enum Check {
    Fn(fn() -> Result<(), String>),
    Config(&'static str),
}

struct TestCase {
    name: &'static str,
    check: Check,
}

struct Outcome {
    name: &'static str,
    result: Result<(), String>,
}

/// The bundled default theme plus the 11 *.tint2rc variants in assets/themes/ and the Task 10 nordic fixture: the same 13-theme fixture set the writer round-trips.
const THEMES: &[(&str, &str)] = &[
    (
        "theme-default",
        include_str!("../../../assets/themes/tint2rc"),
    ),
    (
        "theme-horizontal-dark-opaque",
        include_str!("../../../assets/themes/horizontal-dark-opaque.tint2rc"),
    ),
    (
        "theme-horizontal-dark-transparent",
        include_str!("../../../assets/themes/horizontal-dark-transparent.tint2rc"),
    ),
    (
        "theme-horizontal-icon-only",
        include_str!("../../../assets/themes/horizontal-icon-only.tint2rc"),
    ),
    (
        "theme-horizontal-light-opaque",
        include_str!("../../../assets/themes/horizontal-light-opaque.tint2rc"),
    ),
    (
        "theme-horizontal-light-transparent",
        include_str!("../../../assets/themes/horizontal-light-transparent.tint2rc"),
    ),
    (
        "theme-horizontal-text-only",
        include_str!("../../../assets/themes/horizontal-text-only.tint2rc"),
    ),
    (
        "theme-vertical-dark-opaque",
        include_str!("../../../assets/themes/vertical-dark-opaque.tint2rc"),
    ),
    (
        "theme-vertical-dark-transparent",
        include_str!("../../../assets/themes/vertical-dark-transparent.tint2rc"),
    ),
    (
        "theme-vertical-light-opaque",
        include_str!("../../../assets/themes/vertical-light-opaque.tint2rc"),
    ),
    (
        "theme-vertical-light-transparent",
        include_str!("../../../assets/themes/vertical-light-transparent.tint2rc"),
    ),
    (
        "theme-vertical-neutral-icons",
        include_str!("../../../assets/themes/vertical-neutral-icons.tint2rc"),
    ),
    (
        "theme-nordic",
        include_str!("../../../tests/fixtures/nordic.tint2rc"),
    ),
];

/// Every config under `tests/fixtures/configs/`.
const FIXTURES: &[(&str, &str)] = &[
    (
        "fixture-battery",
        include_str!("../../../tests/fixtures/configs/battery.tint2rc"),
    ),
    (
        "fixture-clock",
        include_str!("../../../tests/fixtures/configs/clock.tint2rc"),
    ),
    (
        "fixture-execp",
        include_str!("../../../tests/fixtures/configs/execp.tint2rc"),
    ),
    (
        "fixture-launcher",
        include_str!("../../../tests/fixtures/configs/launcher.tint2rc"),
    ),
    (
        "fixture-panel-buttons-shrink",
        include_str!("../../../tests/fixtures/configs/panel-buttons-shrink.tint2rc"),
    ),
    (
        "fixture-panel-buttons",
        include_str!("../../../tests/fixtures/configs/panel-buttons.tint2rc"),
    ),
    (
        "fixture-systray",
        include_str!("../../../tests/fixtures/configs/systray.tint2rc"),
    ),
    (
        "fixture-taskbar-distribute",
        include_str!("../../../tests/fixtures/configs/taskbar-distribute.tint2rc"),
    ),
    (
        "fixture-taskbar-multi",
        include_str!("../../../tests/fixtures/configs/taskbar-multi.tint2rc"),
    ),
    (
        "fixture-taskbar-scale-padding",
        include_str!("../../../tests/fixtures/configs/taskbar-scale-padding.tint2rc"),
    ),
    (
        "fixture-taskbar-scale",
        include_str!("../../../tests/fixtures/configs/taskbar-scale.tint2rc"),
    ),
    (
        "fixture-taskbar-single",
        include_str!("../../../tests/fixtures/configs/taskbar-single.tint2rc"),
    ),
    (
        "fixture-tasks",
        include_str!("../../../tests/fixtures/configs/tasks.tint2rc"),
    ),
    (
        "fixture-tooltip",
        include_str!("../../../tests/fixtures/configs/tooltip.tint2rc"),
    ),
];

/// Runs every built-in check and always returns normally.
pub fn run(verbose: bool) {
    let outcomes = evaluate(&cases());
    for line in render(&outcomes, verbose) {
        println!("{line}");
    }
}

fn evaluate(cases: &[TestCase]) -> Vec<Outcome> {
    cases
        .iter()
        .map(|test| Outcome {
            name: test.name,
            result: run_isolated(test.check),
        })
        .collect()
}

/// Runs one check in a forked child, like C `util/test.c`.
///
/// A panic or abort in a check can never escape `--test`: the parent only sees
/// the child's exit status and captured log. This also makes the contract safe
/// for release builds with `panic = "abort"`.
fn run_isolated(check: Check) -> Result<(), String> {
    let mut log = tempfile::tempfile().map_err(|error| format!("temp log: {error}"))?;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    // SAFETY: fork is called before any check; the child only runs this
    // X11-free check and exits with `_exit`, so it never returns into the
    // parent's Rust stack or test harness.
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        let fd = log.as_raw_fd();
        unsafe {
            libc::dup2(fd, libc::STDOUT_FILENO);
            libc::dup2(fd, libc::STDERR_FILENO);
        }
        let result = match check {
            Check::Fn(check) => catch_unwind(AssertUnwindSafe(check))
                .unwrap_or_else(|payload| Err(format!("panicked: {}", panic_message(&payload)))),
            Check::Config(text) => check_config(text),
        };
        match result {
            Ok(()) => unsafe { libc::_exit(0) },
            Err(detail) => {
                let mut detail = detail.into_bytes();
                detail.push(b'\n');
                // Raw write avoids any inherited stdio lock/buffer state in
                // the forked child.
                unsafe {
                    libc::write(libc::STDERR_FILENO, detail.as_ptr().cast(), detail.len());
                    libc::_exit(1)
                }
            }
        }
    }
    if pid < 0 {
        return Err(format!("fork failed: {}", std::io::Error::last_os_error()));
    }

    let mut status = 0;
    loop {
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        if waited == pid {
            break;
        }
        if waited < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return Err(format!(
                "waitpid failed: {}",
                std::io::Error::last_os_error()
            ));
        }
    }

    let mut text = String::new();
    log.seek(SeekFrom::Start(0))
        .and_then(|_| log.read_to_string(&mut text))
        .map_err(|error| format!("read test log: {error}"))?;
    let text = text.trim();
    if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0 {
        Ok(())
    } else if libc::WIFEXITED(status) {
        Err(format!(
            "child exited with status {}\n{text}",
            libc::WEXITSTATUS(status)
        ))
    } else if libc::WIFSIGNALED(status) {
        Err(format!(
            "child killed by signal {}\n{text}",
            libc::WTERMSIG(status)
        ))
    } else {
        Err(format!("child did not exit normally\n{text}"))
    }
}

/// Parses an embedded config, rejects parser warnings, and checks the
/// deterministic writer round-trip.
fn check_config(text: &str) -> Result<(), String> {
    let mut config = Config::default_tint2();
    let report = parse_str(&mut config, text).map_err(|error| error.to_string())?;
    if !report.warnings.is_empty() {
        return Err(format!("parse warnings: {:?}", report.warnings));
    }
    let written = write_config(&config);
    let mut reparsed = Config::default_tint2();
    let report = parse_str(&mut reparsed, &written).map_err(|error| error.to_string())?;
    if !report.warnings.is_empty() {
        return Err(format!(
            "parse warnings after writer round-trip: {:?}",
            report.warnings
        ));
    }
    if reparsed != config {
        return Err("config writer round-trip changed the parsed config".to_owned());
    }
    Ok(())
}

fn render(outcomes: &[Outcome], verbose: bool) -> Vec<String> {
    let mut lines = vec![format!("tint2: Running {} tests...", outcomes.len())];
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    for outcome in outcomes {
        match &outcome.result {
            Ok(()) => {
                lines.push(format!("tint2: Test {}: succeeded", outcome.name));
                succeeded += 1;
            }
            Err(detail) => {
                lines.push(format!("tint2: Test {}: failed", outcome.name));
                if verbose {
                    lines.push(detail.clone());
                }
                failed += 1;
            }
        }
    }
    let count = succeeded + failed;
    if failed == 0 {
        lines.push(format!("tint2: all {count} tests succeeded."));
    } else {
        lines.push(format!("tint2: {failed} out of {count} tests failed."));
    }
    lines
}

fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic payload".to_owned())
}

fn cases() -> Vec<TestCase> {
    let mut cases = Vec::new();
    for &(name, text) in THEMES.iter().chain(FIXTURES) {
        cases.push(TestCase {
            name,
            check: Check::Config(text),
        });
    }
    for (name, check) in [
        (
            "panel-buttons-values",
            config_panel_buttons as fn() -> Result<(), String>,
        ),
        ("colors", colors),
        ("natural-sort", natural_sort),
        ("battery-format", battery_format),
        ("battery-status", battery_status),
        ("exec-expansion", exec_expansion),
        ("uri-substitution", uri_substitution),
    ] {
        cases.push(TestCase {
            name,
            check: Check::Fn(check),
        });
    }
    cases
}

/// Parses embedded config text and returns the parsed config.
fn parse_embedded(text: &str) -> Result<Config, String> {
    let mut config = Config::default_tint2();
    parse_str(&mut config, text).map_err(|error| error.to_string())?;
    Ok(config)
}

fn config_panel_buttons() -> Result<(), String> {
    let text = include_str!("../../../tests/fixtures/configs/panel-buttons.tint2rc");
    let config = parse_embedded(text)?;
    if (config.panel.width, config.panel.height) != (600, 40) {
        return Err(format!(
            "panel_size parsed as {}x{}",
            config.panel.width, config.panel.height
        ));
    }
    if config.panel.items != "P:PFP" {
        return Err(format!("panel_items parsed as {:?}", config.panel.items));
    }
    if config.buttons.len() != 3 {
        return Err(format!(
            "parsed {} buttons, expected 3",
            config.buttons.len()
        ));
    }
    Ok(())
}

fn colors() -> Result<(), String> {
    let color = Color::parse_spec("#ff8000", Some("50"));
    if color.rgb8_tuple() != (255, 128, 0) || color.alpha != 0.5 {
        return Err(format!("#ff8000 50 parsed as {color:?}"));
    }
    let base = Color::rgb8(200, 100, 50);
    if base.adjust_asb(100, 0, 0) != base {
        return Err("ASB no-op changed the color".to_owned());
    }
    let transparent = base.adjust_asb(0, 0, 0);
    if transparent.alpha != 0.0 {
        return Err(format!("alpha 0 produced alpha {}", transparent.alpha));
    }
    Ok(())
}

fn natural_sort() -> Result<(), String> {
    use std::cmp::Ordering;
    let cases = [
        ("file2", "file10", Ordering::Less),
        ("file10", "file2", Ordering::Greater),
        ("a", "A", Ordering::Greater),
        ("abc", "abc", Ordering::Equal),
    ];
    for (left, right, expected) in cases {
        let actual = strnatcmp(left, right);
        if actual != expected {
            return Err(format!(
                "strnatcmp({left:?}, {right:?}) = {actual:?}, expected {expected:?}"
            ));
        }
    }
    Ok(())
}

fn battery_format() -> Result<(), String> {
    let state = BatteryState {
        found: true,
        percentage: 75,
        time: BatteryTime {
            hours: 1,
            minutes: 30,
            seconds: 0,
        },
        state: ChargeState::Charging,
        ac_connected: true,
    };
    let text = format_battery("%s %p %P %h:%m %t %%", &state);
    if text != "Charging 75% 75 01:30 01:30 %" {
        return Err(format!("battery format produced {text:?}"));
    }
    let full = BatteryState {
        state: ChargeState::Full,
        ..state
    };
    if format_battery("%t", &full) != "Full" {
        return Err("full battery %t did not print Full".to_owned());
    }
    Ok(())
}

fn battery_status() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let battery = dir.path().join("sys/class/power_supply/BAT0");
    std::fs::create_dir_all(&battery).map_err(|error| error.to_string())?;
    for (name, contents) in [
        ("type", "Battery\n"),
        ("present", "1\n"),
        ("status", "Discharging\n"),
        ("charge_now", "1000000\n"),
        ("charge_full", "2000000\n"),
        ("current_now", "500000\n"),
    ] {
        std::fs::write(battery.join(name), contents).map_err(|error| error.to_string())?;
    }
    let state = read_battery_state(dir.path());
    if !state.found {
        return Err("battery fixture was not found".to_owned());
    }
    if state.percentage != 50 || state.state != ChargeState::Discharging {
        return Err(format!(
            "battery fixture parsed as {}% {:?}",
            state.percentage, state.state
        ));
    }
    Ok(())
}

fn exec_expansion() -> Result<(), String> {
    let mut entry = DesktopEntry {
        exec: Some("app %i %c %f %F %k %%".to_owned()),
        icon: Some("ico".to_owned()),
        name: Some("Name".to_owned()),
        ..DesktopEntry::default()
    };
    expand_exec(&mut entry, "/tmp/app.desktop");
    if entry.exec.as_deref() != Some("app --icon 'ico' 'Name' %f %F  ") {
        return Err(format!("Exec expansion produced {:?}", entry.exec));
    }
    Ok(())
}

fn uri_substitution() -> Result<(), String> {
    let payload = b"file:///tmp/a%20b\nfile:///tmp/a%20b\nfile:///tmp/c\n";
    let urls = parse_payload(payload, true);
    if urls != ["/tmp/a b", "/tmp/c"] {
        return Err(format!("URI payload parsed as {urls:?}"));
    }
    let argv = command_argv("app %F", &urls).map_err(|error| error.to_string())?;
    if argv != ["app", "/tmp/a b", "/tmp/c"] {
        return Err(format!("command_argv produced {argv:?}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{MutexGuard, PoisonError};

    use crate::children::PROCESS_CHILD_LOCK;

    use super::*;

    /// `evaluate` forks and waits for specific pids; `children` tests reap with
    /// `waitpid(-1)`, so both must share the process-child lock.
    fn process_lock() -> MutexGuard<'static, ()> {
        PROCESS_CHILD_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn injected_failure() -> Result<(), String> {
        Err("injected failing check detail".to_owned())
    }

    #[test]
    fn all_embedded_configs_are_checked() {
        let _guard = process_lock();
        let cases = cases();
        let config_count = THEMES.len() + FIXTURES.len();
        assert_eq!(THEMES.len(), 13, "theme fixture count");
        assert_eq!(FIXTURES.len(), 14, "tests/fixtures/configs count");
        assert_eq!(
            cases
                .iter()
                .filter(|case| matches!(case.check, Check::Config(_)))
                .count(),
            config_count
        );
        let outcomes = evaluate(&cases);
        assert!(
            outcomes.iter().all(|outcome| outcome.result.is_ok()),
            "embedded config failed: {:?}",
            outcomes
                .iter()
                .filter(|outcome| outcome.result.is_err())
                .map(|outcome| (outcome.name, &outcome.result))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn checks_are_isolated_from_panics_aborts_and_bad_configs() {
        let _guard = process_lock();
        fn panics() -> Result<(), String> {
            panic!("selftest child panic");
        }
        let cases = [
            TestCase {
                name: "panicking",
                check: Check::Fn(panics),
            },
            TestCase {
                name: "bad-config",
                check: Check::Config("bogus_key = 1\n"),
            },
            TestCase {
                name: "still-runs",
                check: Check::Fn(|| Ok(())),
            },
        ];
        let outcomes = evaluate(&cases);
        assert_eq!(outcomes.len(), 3);
        assert!(outcomes[0].result.is_err(), "panic was not contained");
        assert!(
            outcomes[0]
                .result
                .as_ref()
                .unwrap_err()
                .contains("panicked"),
            "panic detail missing: {:?}",
            outcomes[0].result
        );
        assert!(outcomes[1].result.is_err(), "bad config passed");
        assert!(
            outcomes[1]
                .result
                .as_ref()
                .unwrap_err()
                .contains("parse warnings"),
            "bad config detail missing: {:?}",
            outcomes[1].result
        );
        assert!(outcomes[2].result.is_ok(), "later check did not run");
    }

    #[test]
    fn verbose_rendering_prints_an_injected_failure_detail() {
        let _guard = process_lock();
        let cases = [
            TestCase {
                name: "passing",
                check: Check::Fn(|| Ok(())),
            },
            TestCase {
                name: "injected",
                check: Check::Fn(injected_failure),
            },
        ];
        let outcomes = evaluate(&cases);
        let verbose = render(&outcomes, true).join("\n");
        assert!(verbose.contains("tint2: Test injected: failed"));
        assert!(verbose.contains("injected failing check detail"));
        assert!(verbose.contains("tint2: 1 out of 2 tests failed."));

        let quiet = render(&outcomes, false).join("\n");
        assert!(quiet.contains("tint2: Test injected: failed"));
        assert!(!quiet.contains("injected failing check detail"));
    }
}
