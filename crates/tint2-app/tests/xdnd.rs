//! External XDND tests: pure type/payload/command helpers plus X11-gated drops
//! against a real tint2 panel in the Xephyr lab.
//!
//! The live tests need `TINT2_TEST_DISPLAY=:99` and never touch display `:0`.
//! They spawn the real `tint2` binary, a temporary launcher-writing helper and
//! the `xdnd_source` fixture.

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tint2_app::exec::Executor;
use tint2_app::runtime::xdnd::{best_type_name, command_argv, parse_payload};
use tint2_x11::{X11, is_live_display};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn test_display() -> Option<String> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping xdnd test: refusing display {display:?}");
        return None;
    }
    Some(display)
}

fn test_lock(display: &str) -> MutexGuard<'static, ()> {
    let _ = display;
    TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[test]
fn string_is_preferred_over_text_uri_list() {
    assert_eq!(best_type_name(["text/uri-list", "STRING"]), Some("STRING"));
    assert_eq!(
        best_type_name(["text/uri-list", "UTF8_STRING"]),
        Some("text/uri-list")
    );
    assert_eq!(best_type_name(["application/x-foo"]), None);
    // C accepts case-insensitive atom names.
    assert_eq!(best_type_name(["string"]), Some("string"));
}

#[test]
fn uri_list_is_percent_decoded_stripped_and_deduplicated() {
    let payload =
        b"file:///tmp/a%20b.txt\nfile:///tmp/a%20b.txt\nfile:///tmp/c.txt\nfile:///tmp/d%2Etxt\n";
    assert_eq!(
        parse_payload(payload, true),
        vec!["/tmp/a b.txt", "/tmp/c.txt", "/tmp/d.txt"]
    );
    // STRING is not percent-decoded, but `file://` and consecutive duplicates
    // are still handled.
    assert_eq!(
        parse_payload(b"file:///tmp/a%20b.txt\nfile:///tmp/a%20b.txt\n", false),
        vec!["/tmp/a%20b.txt"]
    );
    // A malformed percent sequence stays literal.
    assert_eq!(
        parse_payload(b"file:///tmp/100%.txt\n", true),
        vec!["/tmp/100%.txt"]
    );
    // CRLF and an unterminated last line.
    assert_eq!(
        parse_payload(b"file:///tmp/a.txt\r\nfile:///tmp/b.txt", true),
        vec!["/tmp/a.txt", "/tmp/b.txt"]
    );
}

struct ArgvHelper {
    _dir: tempfile::TempDir,
    script: std::path::PathBuf,
    output: std::path::PathBuf,
}

impl ArgvHelper {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let script = dir.path().join("argv-helper.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\nout=$1\nshift\nprintf '%s\\n' \"$@\" > \"$out\"\n",
        )
        .expect("write helper");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("chmod helper");
        let output = dir.path().join("argv.txt");
        Self {
            _dir: dir,
            script,
            output,
        }
    }

    fn run_argv_file(&self, argv: &[String]) -> Vec<String> {
        let _ = std::fs::remove_file(&self.output);
        let mut executor = Executor::new("");
        executor
            .spawn_argv(argv, None, false, false, None)
            .expect("spawn helper");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(&self.output) {
                return text.lines().map(str::to_owned).collect();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("helper argv file never appeared");
    }

    fn helper_command(&self, suffix: &str) -> String {
        format!(
            "{} {} {}",
            self.script.display(),
            self.output.display(),
            suffix
        )
    }
}

#[test]
fn command_argv_expands_exact_field_codes_only() {
    let helper = ArgvHelper::new();
    let urls = vec!["/tmp/a b".to_owned(), "/tmp/c".to_owned()];
    let argv = command_argv(&helper.helper_command("%F"), &urls).expect("%F");
    assert_eq!(helper.run_argv_file(&argv), urls);
    let argv = command_argv(&helper.helper_command("%f --flag"), &urls).expect("%f");
    assert_eq!(helper.run_argv_file(&argv), vec!["/tmp/a b", "--flag"]);
    // No placeholder: URLs are appended as literal arguments.
    let argv = command_argv(
        &format!(
            "{} {} --flag",
            helper.script.display(),
            helper.output.display()
        ),
        &urls,
    )
    .expect("append");
    assert_eq!(
        helper.run_argv_file(&argv),
        vec!["--flag", "/tmp/a b", "/tmp/c"]
    );
    // Field codes inside an already-tokenized script argument are rejected.
    for command in [
        format!("sh -c '{} marker; echo %F'", helper.script.display()),
        format!("sh -c \"{} marker; echo %F\"", helper.script.display()),
        "app \"$(echo %F)\"".to_owned(),
        "app --file=%F".to_owned(),
        "%F".to_owned(),
    ] {
        assert!(
            command_argv(&command, &urls).is_err(),
            "embedded/unsafe field code accepted: {command}"
        );
    }
}

#[test]
fn nested_sh_argv_receives_uris_literally() {
    let helper = ArgvHelper::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let pwned = dir.path().join("pwned");
    let urls = vec![
        "/tmp/a b'\"c$d`e;f\\g h".to_owned(),
        format!("/tmp/'; touch {}; #", pwned.display()),
        "/tmp/%F-not-rescanned".to_owned(),
    ];
    let command = format!(
        "sh -c '{} \"$@\"' sh {} %F",
        helper.script.display(),
        helper.output.display()
    );
    let argv = command_argv(&command, &urls).expect("nested sh argv");
    assert_eq!(helper.run_argv_file(&argv), urls);
    assert!(!pwned.exists(), "URI content executed shell syntax");
    // `%F` in a URL is data, never a second substitution.
    let nested = vec!["/tmp/%F/%f/literal".to_owned()];
    let argv = command_argv(&helper.helper_command("%F"), &nested).expect("%F data");
    assert_eq!(helper.run_argv_file(&argv), nested);
}

#[test]
fn external_xdnd_drop_runs_launcher_with_uri_list_and_finishes() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("tint2 panel with XdndAware");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    let output = run_source(
        &display,
        panel,
        panel_x + 20,
        panel_y + 24,
        "text/uri-list",
        None,
        false,
        &[],
        &argv_file,
    );
    assert!(
        output.status.success(),
        "xdnd_source failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("xdnd_status accept=1"), "{stdout}");
    assert!(
        stdout.contains("xdnd_finished success=1 action=copy"),
        "{stdout}"
    );

    let argv = wait_file(&argv_file, Duration::from_secs(5)).expect("launcher argv file");
    let lines: Vec<&str> = argv.lines().collect();
    assert_eq!(lines, vec!["/tmp/a.txt", "/tmp/b.txt"], "argv={argv:?}");
}

#[test]
fn non_launcher_position_is_rejected_and_finished_fails() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("tint2 panel with XdndAware");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    // Far to the right of the 120 px panel: no launcher area is under the
    // pointer, so C rejects the drop and answers XdndFinished with success=0.
    let output = run_source(
        &display,
        panel,
        panel_x + 400,
        panel_y + 20,
        "text/uri-list",
        None,
        true,
        &[],
        &argv_file,
    );
    assert!(
        output.status.success(),
        "expected rejection: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("xdnd_status accept=0"), "{stdout}");
    assert!(stdout.contains("xdnd_finished success=0"), "{stdout}");
    assert!(
        !argv_file.exists(),
        "a rejected drop must not run the command"
    );
}

#[test]
fn xdnd_type_list_selects_string_and_runs_the_command() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("tint2 panel with XdndAware");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    // More than three types force the XdndTypeList property; STRING must win.
    let output = run_source(
        &display,
        panel,
        panel_x + 20,
        panel_y + 24,
        "text/plain,application/x-foo,text/uri-list,STRING",
        Some("file:///tmp/one.txt\n"),
        false,
        &[],
        &argv_file,
    );
    assert!(
        output.status.success(),
        "type-list drop failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let argv = wait_file(&argv_file, Duration::from_secs(5)).expect("launcher argv file");
    assert_eq!(argv.lines().collect::<Vec<_>>(), vec!["/tmp/one.txt"]);
}

#[test]
fn targets_requery_runs_the_drop() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("panel");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    let output = run_source(
        &display,
        panel,
        panel_x + 20,
        panel_y + 24,
        "text/uri-list",
        None,
        false,
        &["--targets-first"],
        &argv_file,
    );
    assert!(
        output.status.success(),
        "TARGETS drop failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let argv = wait_file(&argv_file, Duration::from_secs(5)).expect("argv file");
    assert_eq!(
        argv.lines().collect::<Vec<_>>(),
        vec!["/tmp/a.txt", "/tmp/b.txt"]
    );
}

#[test]
fn targets_then_silence_fails_through_the_selection_timeout() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("panel");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    let output = run_source(
        &display,
        panel,
        panel_x + 20,
        panel_y + 24,
        "text/uri-list",
        None,
        false,
        &[
            "--targets-first",
            "--targets-then-silent",
            "--expect-failure",
            "--timeout",
            "8000",
        ],
        &argv_file,
    );
    assert!(
        output.status.success(),
        "TARGETS silence did not fail closed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("xdnd_finished success=0"), "{stdout}");
    assert!(
        !argv_file.exists(),
        "silent TARGETS conversion ran the command"
    );
}

#[test]
fn terminal_launcher_without_emulator_finishes_failed() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start_terminal(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("panel");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    let output = run_source(
        &display,
        panel,
        panel_x + 20,
        panel_y + 24,
        "text/uri-list",
        None,
        false,
        &["--expect-failure"],
        &argv_file,
    );
    assert!(
        output.status.success(),
        "terminal spawn failure did not fail Finished: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("xdnd_status accept=1"), "{stdout}");
    assert!(stdout.contains("xdnd_finished success=0"), "{stdout}");
    assert!(!argv_file.exists());
}

#[test]
fn huge_payload_is_rejected_without_running_the_command() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("panel");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    let output = run_source(
        &display,
        panel,
        panel_x + 20,
        panel_y + 24,
        "text/uri-list",
        None,
        false,
        &["--payload-size", "2097152", "--expect-failure"],
        &argv_file,
    );
    assert!(
        output.status.success(),
        "huge payload was not rejected: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("xdnd_status accept=1"), "{stdout}");
    assert!(stdout.contains("xdnd_finished success=0"), "{stdout}");
    assert!(!argv_file.exists(), "oversized payload ran the launcher");
}

#[test]
fn huge_type_list_is_capped_and_still_drops() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("panel");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    let mut types = vec!["text/uri-list".to_owned()];
    for index in 0..120 {
        types.push(format!("application/x-cap-{index}"));
    }
    let output = run_source(
        &display,
        panel,
        panel_x + 20,
        panel_y + 24,
        &types.join(","),
        Some("file:///tmp/capped.txt\n"),
        false,
        &[],
        &argv_file,
    );
    assert!(
        output.status.success(),
        "capped type-list drop failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let argv = wait_file(&argv_file, Duration::from_secs(5)).expect("argv file");
    assert_eq!(argv.lines().collect::<Vec<_>>(), vec!["/tmp/capped.txt"]);
}

#[test]
fn repeated_drops_use_the_new_payload() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("panel");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    for (payload, expected) in [
        ("file:///tmp/first\n", "first"),
        ("file:///tmp/second\n", "second"),
    ] {
        let _ = std::fs::remove_file(&argv_file);
        let output = run_source(
            &display,
            panel,
            panel_x + 20,
            panel_y + 24,
            "text/uri-list",
            Some(payload),
            false,
            &[],
            &argv_file,
        );
        assert!(output.status.success(), "{expected} drop failed");
        let argv = wait_file(&argv_file, Duration::from_secs(5)).expect("argv file");
        assert_eq!(
            argv.lines().collect::<Vec<_>>(),
            vec![format!("/tmp/{expected}")]
        );
    }
}

#[test]
fn special_character_uris_reach_argv_literally() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("panel");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    let payload = "file:///tmp/a%20b%27%22%24%60%3B.txt\n";
    let output = run_source(
        &display,
        panel,
        panel_x + 20,
        panel_y + 24,
        "text/uri-list",
        Some(payload),
        false,
        &[],
        &argv_file,
    );
    assert!(output.status.success(), "special-character drop failed");
    let argv = wait_file(&argv_file, Duration::from_secs(5)).expect("argv file");
    assert_eq!(argv.lines().collect::<Vec<_>>(), vec!["/tmp/a b'\"$`;.txt"]);
}

#[test]
fn destroyed_source_times_out_and_the_panel_survives() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let lab = Lab::start(&display, "%F");
    let panel = wait_panel(&x11, Duration::from_secs(5)).expect("panel");
    let (panel_x, panel_y) = panel_origin(&x11, panel);
    let argv_file = lab.argv_file();
    let output = run_source(
        &display,
        panel,
        panel_x + 20,
        panel_y + 24,
        "text/uri-list",
        None,
        false,
        &["--drop-and-exit"],
        &argv_file,
    );
    assert!(output.status.success(), "drop-and-exit fixture failed");
    // The source destroyed its selection owner and window immediately. The
    // panel must fail closed (5 s selection timeout) and remain usable for the
    // next drag.
    std::thread::sleep(Duration::from_millis(5200));
    assert!(
        !argv_file.exists(),
        "an abandoned drop executed the command"
    );
    assert!(
        panel_window_alive(&x11, panel),
        "panel window disappeared after the abandoned drop"
    );
    let output = run_source(
        &display,
        panel,
        panel_x + 20,
        panel_y + 24,
        "text/uri-list",
        Some("file:///tmp/after-timeout\n"),
        false,
        &[],
        &argv_file,
    );
    assert!(
        output.status.success(),
        "drop after abandoned selection failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let argv = wait_file(&argv_file, Duration::from_secs(5)).expect("argv file");
    assert_eq!(argv.lines().collect::<Vec<_>>(), vec!["/tmp/after-timeout"]);
}

fn panel_window_alive(x11: &X11, panel: u32) -> bool {
    x11.conn
        .get_window_attributes(panel)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .is_some()
}

/// If the guard ever regresses, the direct argv would execute the URI as
/// interpreter code. Run it and report whether the marker appeared.
fn marker_if_launched(command: &str, urls: &[String], marker: &Path) -> bool {
    marker_if_launched_env(command, urls, marker, None)
}

fn marker_if_launched_env(
    command: &str,
    urls: &[String],
    marker: &Path,
    extra_env: Option<&[(&str, &str)]>,
) -> bool {
    match command_argv(command, urls) {
        Err(_) => false,
        Ok(argv) => {
            let mut executor = Executor::new("");
            let cwd = marker.parent().and_then(Path::to_str);
            if executor
                .spawn_argv(&argv, cwd, false, false, extra_env)
                .is_ok()
            {
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    if marker.exists() {
                        return true;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            false
        }
    }
}

#[test]
fn real_sh_and_python_code_positions_execute_nothing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let sh_marker = dir.path().join("sh-pwned");
    let python_marker = dir.path().join("python-pwned");
    let env_marker = dir.path().join("env-pwned");
    let sh_command = format!("touch {}", sh_marker.display());
    let python_command = format!(
        "import pathlib; pathlib.Path({:?}).touch()",
        python_marker.display().to_string()
    );
    let env_command = format!("touch {}", env_marker.display());
    let node_command = format!(
        "require('fs').writeFileSync({:?}, '')",
        sh_marker.display().to_string()
    );
    let php_command = format!(
        "file_put_contents({:?}, '');",
        sh_marker.display().to_string()
    );
    for (command, code, marker) in [
        ("sh -x -c %F", sh_command.clone(), &sh_marker),
        ("sh -ce %F", sh_command.clone(), &sh_marker),
        ("env -S 'sh -ce' %F", env_command.clone(), &env_marker),
        ("timeout 5 sh -ce %F", sh_command, &sh_marker),
        ("find . -exec sh -c %F \\;", env_command, &env_marker),
        ("python3 -u -c %F", python_command, &python_marker),
        ("node --input-type module -e %F", node_command, &sh_marker),
        ("php -r %F", php_command, &sh_marker),
    ] {
        assert!(
            !marker_if_launched(command, &[code], marker),
            "interpreter code position executed the URI: {command}"
        );
        assert!(!marker.exists(), "marker created for {command}");
    }
}

#[test]
fn stub_php_code_positions_do_not_execute() {
    let dir = tempfile::tempdir().expect("temp dir");
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).expect("bin");
    let marker = dir.path().join("php-pwned");
    let stub = bin.join("php");
    std::fs::write(
        &stub,
        format!("#!/bin/sh\ntouch \"{}\"\n", marker.display()),
    )
    .expect("php stub");
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod php");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let extra_env = [("PATH", path.as_str())];
    let urls = vec!["touch should-not-run".to_owned()];
    for command in [
        "php --run %F",
        "php -B %F",
        "php -E %F",
        "php -r %F",
        "find . -exec php --run %F \\;",
    ] {
        assert!(
            command_argv(command, &urls).is_err(),
            "PHP code position accepted: {command}"
        );
        assert!(
            !marker_if_launched_env(command, &urls, &marker, Some(&extra_env)),
            "PHP stub executed for: {command}"
        );
        assert!(!marker.exists(), "PHP marker created for: {command}");
    }
}

#[test]
fn embedded_field_codes_are_rejected_end_to_end() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock(&display);
    let Some(x11) = connect(&display) else {
        return;
    };
    let dir = tempfile::tempdir().expect("temp dir");
    let pwned = dir.path().join("pwned");
    for exec in [
        "sh -c 'echo %F'".to_owned(),
        "sh -c \"echo %F\"".to_owned(),
        "app \"$(echo %F)\"".to_owned(),
        "app --file=%F".to_owned(),
        "sh -c %F".to_owned(),
        "sh -x -c %F".to_owned(),
        "bash --norc -c %F".to_owned(),
        "python3 -u -c %F".to_owned(),
        "node --inspect -e %F".to_owned(),
        "env -S 'sh -c' %F".to_owned(),
        "sh -ce %F".to_owned(),
        "bash -ce %F".to_owned(),
        "env -S 'sh -ce' %F".to_owned(),
        "timeout 5 sh -ce %F".to_owned(),
        "node --input-type module -e %F".to_owned(),
        "busybox -- sh -c %F".to_owned(),
        "busybox -q sh -c %F".to_owned(),
        "find . -exec sh -c %F \\;".to_owned(),
        "php -r %F".to_owned(),
    ] {
        let lab = Lab::start_with(&display, |_| exec.clone());
        let panel = wait_panel(&x11, Duration::from_secs(5)).expect("panel");
        let (panel_x, panel_y) = panel_origin(&x11, panel);
        let argv_file = lab.argv_file();
        let payload = format!(
            "file:///tmp/a%3B%20touch%20{}%3B%20true\n",
            pwned.display().to_string().replace('/', "%2F")
        );
        let output = run_source(
            &display,
            panel,
            panel_x + 20,
            panel_y + 24,
            "text/uri-list",
            Some(&payload),
            false,
            &["--expect-failure"],
            &argv_file,
        );
        assert!(
            output.status.success(),
            "embedded Exec was not rejected: {exec}: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!argv_file.exists(), "rejected Exec launched a helper");
        assert!(!pwned.exists(), "rejected Exec reached a shell: {exec}");
    }
}

fn connect(display: &str) -> Option<X11> {
    let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
    match X11::connect_to_display(display) {
        Ok(x11) => Some(x11),
        Err(error) if explicit => panic!("TINT2_TEST_DISPLAY={display} failed: {error}"),
        Err(error) => {
            eprintln!("skipping xdnd test on {display}: {error}");
            None
        }
    }
}

struct Lab {
    dir: tempfile::TempDir,
    child: Option<Child>,
}

impl Lab {
    fn start(display: &str, exec: &str) -> Self {
        Self::start_with(display, |helper| format!("{} {exec}", helper.display()))
    }

    fn start_with(display: &str, build_exec: impl FnOnce(&Path) -> String) -> Self {
        Self::start_with_terminal(display, false, build_exec)
    }

    fn start_terminal(display: &str, exec: &str) -> Self {
        Self::start_with_terminal(display, true, |helper| {
            format!("{} {exec}", helper.display())
        })
    }

    fn start_with_terminal(
        display: &str,
        terminal: bool,
        build_exec: impl FnOnce(&Path) -> String,
    ) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let helper = dir.path().join("xdnd-helper.sh");
        std::fs::write(
            &helper,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$TINT2_XDND_ARGV_FILE\"\n",
        )
        .expect("write helper");
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755))
            .expect("chmod helper");
        let desktop = dir.path().join("drop.desktop");
        let exec = build_exec(&helper);
        std::fs::write(
            &desktop,
            format!(
                "[Desktop Entry]\nType=Application\nName=XDND Drop\nExec={exec}\nIcon=fixture-icon\nTerminal={terminal}\nStartupNotify=false\n"
            ),
        )
        .expect("write desktop file");
        let config = dir.path().join("xdnd.tint2rc");
        std::fs::write(
            &config,
            format!(
                "rounded = 0\nbackground_color = #000000 100\npanel_items = L\npanel_size = 120 48\npanel_position = top left horizontal\npanel_background_id = 1\nlauncher_padding = 0 0 4\nlauncher_icon_size = 40\nlauncher_tooltip = 0\nlauncher_item_app = {}\n",
                desktop.display()
            ),
        )
        .expect("write config");
        let xdg = dir.path().join("xdg");
        std::fs::create_dir_all(&xdg).expect("xdg dir");
        let mut command = Command::new(env!("CARGO_BIN_EXE_tint2"));
        command
            .args(["-c", config.to_str().expect("utf-8 config")])
            .env("DISPLAY", display)
            .env("XDG_DATA_HOME", &xdg)
            .env("XDG_DATA_DIRS", "")
            .env("TINT2_XDND_ARGV_FILE", dir.path().join("argv.txt"));
        if terminal {
            // Deterministic failure: no x-terminal-emulator on this PATH.
            let empty_bin = dir.path().join("empty-bin");
            std::fs::create_dir_all(&empty_bin).expect("empty bin");
            command.env("PATH", &empty_bin);
        }
        let child = command
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start tint2");
        Self {
            dir,
            child: Some(child),
        }
    }
}

impl Lab {
    fn argv_file(&self) -> std::path::PathBuf {
        self.dir.path().join("argv.txt")
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_panel(x11: &X11, timeout: Duration) -> Option<u32> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(window) = find_aware(x11, x11.root, 0) {
            let class = x11
                .get_property_bytes(window, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into())
                .unwrap_or_default();
            if String::from_utf8_lossy(&class)
                .to_ascii_lowercase()
                .contains("tint2")
            {
                return Some(window);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// Openbox may reparent a dock, so search the window tree instead of only the
/// root's direct children.
fn find_aware(x11: &X11, parent: u32, depth: u32) -> Option<u32> {
    if depth > 4 {
        return None;
    }
    let tree = x11.conn.query_tree(parent).ok()?.reply().ok()?;
    for window in tree.children {
        let Ok(cookie) =
            x11.conn
                .get_property(false, window, x11.atoms.xdnd_aware, AtomEnum::ATOM, 0, 1)
        else {
            continue;
        };
        let Ok(property) = cookie.reply() else {
            continue;
        };
        if property.format == 32 && !property.value.is_empty() {
            return Some(window);
        }
        if let Some(found) = find_aware(x11, window, depth + 1) {
            return Some(found);
        }
    }
    None
}

fn panel_origin(x11: &X11, panel: u32) -> (i32, i32) {
    let reply = x11
        .conn
        .translate_coordinates(panel, x11.root, 0, 0)
        .expect("translate request")
        .reply()
        .expect("translate reply");
    (i32::from(reply.dst_x), i32::from(reply.dst_y))
}

#[allow(clippy::too_many_arguments)]
fn run_source(
    display: &str,
    panel: u32,
    root_x: i32,
    root_y: i32,
    types: &str,
    payload: Option<&str>,
    expect_reject: bool,
    extra: &[&str],
    argv_file: &Path,
) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xdnd_source"));
    command
        .env("DISPLAY", display)
        .env("TINT2_XDND_ARGV_FILE", argv_file)
        .args([
            "--target",
            &format!("0x{panel:x}"),
            "--root-x",
            &root_x.to_string(),
            "--root-y",
            &root_y.to_string(),
            "--types",
            types,
            "--timeout",
            "5000",
        ]);
    if let Some(payload) = payload {
        command.args(["--payload", payload]);
    }
    if expect_reject {
        command.arg("--expect-reject");
    }
    command.args(extra);
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start xdnd_source");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    child
        .stdout
        .take()
        .expect("source stdout")
        .read_to_end(&mut stdout)
        .expect("read source stdout");
    child
        .stderr
        .take()
        .expect("source stderr")
        .read_to_end(&mut stderr)
        .expect("read source stderr");
    let status = child.wait().expect("wait source");
    std::process::Output {
        status,
        stdout,
        stderr,
    }
}

fn wait_file(path: &Path, timeout: Duration) -> Option<String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(path) {
            return Some(text);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}
