//! Task 33 CLI compatibility tests: snapshot output, `--test`, hidden debug
//! dumps and `--dump-image-data`.
//!
//! X11 tests require `TINT2_TEST_DISPLAY=:N` (or a non-`:0` `$DISPLAY`). A live
//! display is always refused; when `TINT2_TEST_DISPLAY` was set explicitly an
//! unusable display is a hard failure instead of a skip.

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use image::GenericImageView;
use tint2_x11::{X11, get_monitors, is_live_display};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
use x11rb::wrapper::ConnectionExt as _;

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn binary() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_tint2"))
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/configs")
        .join(name)
}

fn theme(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/themes")
        .join(name)
}

struct DisplayChoice {
    name: String,
    explicit: bool,
}

/// Picks a display without ever accepting `:0`.
///
/// An explicitly set `TINT2_TEST_DISPLAY=:0` (or another live spelling) is a
/// hard error, not a skip: the caller asked for that display by name.
fn select_display(explicit: Option<String>, fallback: Option<String>) -> Option<DisplayChoice> {
    let explicit = explicit.filter(|value| !value.is_empty());
    let (name, explicit) = match explicit {
        Some(name) => (name, true),
        None => match fallback.filter(|value| !value.is_empty()) {
            Some(name) => (name, false),
            None => {
                eprintln!("skipping X11 CLI test: set TINT2_TEST_DISPLAY=:99 with the lab running");
                return None;
            }
        },
    };
    if is_live_display(&name) {
        if explicit {
            panic!("TINT2_TEST_DISPLAY={name} is the live display; refusing to run");
        }
        eprintln!("skipping X11 CLI test: refusing live display {name}");
        return None;
    }
    Some(DisplayChoice { name, explicit })
}

fn connect_display(choice: &DisplayChoice) -> X11 {
    match X11::connect_to_display(&choice.name) {
        Ok(x11) => x11,
        Err(error) if choice.explicit => {
            panic!("TINT2_TEST_DISPLAY={} failed: {error}", choice.name)
        }
        Err(error) => {
            panic!("display {} is unusable: {error}", choice.name);
        }
    }
}

/// A running lab display plus one assertion connection.
struct Lab {
    display: String,
    x11: X11,
    tmp: tempfile::TempDir,
    baseline_tint2: HashSet<u32>,
}

impl Lab {
    fn start_empty() -> Option<Self> {
        let choice = select_display(
            std::env::var("TINT2_TEST_DISPLAY").ok(),
            std::env::var("DISPLAY").ok(),
        )?;
        let x11 = connect_display(&choice);
        let tmp = tempfile::tempdir().expect("temporary directory");
        let mut lab = Self {
            display: choice.name,
            x11,
            tmp,
            baseline_tint2: HashSet::new(),
        };
        lab.baseline_tint2 = lab.tint2_window_set();
        Some(lab)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn run(&self, args: &[String]) -> Output {
        self.run_env(args, &[])
    }

    fn run_env(&self, args: &[String], envs: &[(&str, &str)]) -> Output {
        let xdg = self.tmp.path().join("xdg");
        std::fs::create_dir_all(&xdg).expect("xdg dir");
        let mut command = Command::new(binary());
        command
            .args(args)
            .current_dir(self.tmp.path())
            .env("DISPLAY", &self.display)
            .env("XDG_CONFIG_HOME", &xdg)
            .env("XDG_DATA_HOME", &xdg)
            .env("XDG_DATA_DIRS", "");
        for (key, value) in envs {
            command.env(key, value);
        }
        command.output().expect("run tint2")
    }

    fn tint2_window_set(&self) -> HashSet<u32> {
        let mut found = HashSet::new();
        let mut stack = vec![self.x11.root];
        while let Some(window) = stack.pop() {
            if self
                .x11
                .get_property_bytes(window, self.x11.atoms.wm_name, AtomEnum::STRING.into())
                .is_ok_and(|name| name == b"tint2")
            {
                found.insert(window);
            }
            if let Ok(cookie) = self.x11.conn.query_tree(window)
                && let Ok(reply) = cookie.reply()
            {
                stack.extend(reply.children);
            }
        }
        found
    }

    /// Tint2-named windows created after the lab baseline, scoped to this
    /// test's child instead of every tint2 running on the display.
    fn new_tint2_windows(&self) -> usize {
        self.tint2_window_set()
            .difference(&self.baseline_tint2)
            .count()
    }
}

fn run_without_display(args: &[String], cwd: &Path, envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(binary());
    command
        .args(args)
        .current_dir(cwd)
        .env_remove("DISPLAY")
        .env_remove("TINT2_TEST_DISPLAY")
        .env("XDG_CONFIG_HOME", cwd.join("xdg"))
        .env("XDG_DATA_HOME", cwd.join("xdg"))
        .env("XDG_DATA_DIRS", "");
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run tint2")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn image_rgb(path: &Path) -> (u32, u32, Vec<u8>) {
    let image =
        image::open(path).unwrap_or_else(|error| panic!("open {}: {error}", path.display()));
    let (width, height) = image.dimensions();
    (width, height, image.to_rgb8().into_raw())
}

/// Fraction of pixels whose RGB bytes differ.
fn ae_ratio(left: &[u8], right: &[u8]) -> f64 {
    assert_eq!(left.len(), right.len(), "image sizes differ");
    let differing = left
        .chunks_exact(3)
        .zip(right.chunks_exact(3))
        .filter(|(a, b)| a != b)
        .count();
    differing as f64 / (left.len() / 3) as f64
}

/// Pixels that differ from `background` in any channel by more than `tolerance`.
fn painted_pixels(pixels: &[u8], background: [u8; 3], tolerance: u8) -> usize {
    pixels
        .chunks_exact(3)
        .filter(|pixel| {
            (0..3).any(|channel| pixel[channel].abs_diff(background[channel]) > tolerance)
        })
        .count()
}

/// `C` tint2 reference binary, when the system has the frozen 17.0.2 build.
fn c_reference() -> Option<PathBuf> {
    let path = std::env::var_os("TINT2_C_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/bin/tint2"));
    if !path.is_file() {
        return None;
    }
    let output = Command::new(&path).arg("--version").output().ok()?;
    let version = String::from_utf8_lossy(&output.stdout);
    let version = version.trim();
    // The Rust binary also reports 17.0.2 but adds a "(tint2-rs 0.1.0)" suffix.
    if version == "tint2 version 17.0.2" {
        Some(path)
    } else {
        None
    }
}

fn run_c_snapshot(c_binary: &Path, display: &str, config: &Path, output: &Path) {
    let status = Command::new(c_binary)
        .arg("-s")
        .arg(output)
        .arg("-c")
        .arg(config)
        .env("DISPLAY", display)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run C tint2");
    assert!(status.success(), "C tint2 snapshot failed: {status}");
}

/// Replaces the root `RESOURCE_MANAGER` property for the Xft resource tests.
fn set_resource_manager(lab: &Lab, resources: &str) {
    let value = resources.as_bytes();
    lab.x11
        .conn
        .change_property(
            PropMode::REPLACE,
            lab.x11.root,
            AtomEnum::RESOURCE_MANAGER,
            AtomEnum::STRING,
            8,
            value.len() as u32,
            value,
        )
        .expect("change RESOURCE_MANAGER")
        .check()
        .expect("apply RESOURCE_MANAGER");
    lab.x11.sync().expect("sync after setting RESOURCE_MANAGER");
}

/// Removes the root `RESOURCE_MANAGER` property, restoring Xft's defaults.
fn remove_resource_manager(lab: &Lab) {
    let _ = lab
        .x11
        .conn
        .delete_property(lab.x11.root, AtomEnum::RESOURCE_MANAGER.into());
    let _ = lab.x11.sync();
}

/// Removes `RESOURCE_MANAGER` even when the resource matrix test panics.
struct ResourceManagerGuard<'a> {
    lab: &'a Lab,
}

impl Drop for ResourceManagerGuard<'_> {
    fn drop(&mut self) {
        remove_resource_manager(self.lab);
    }
}

/// Runs `--dump-image-data` in `cwd`, returning the process output.
fn run_dump_image_data(
    binary: &Path,
    display: &str,
    cwd: &Path,
    file: &Path,
    name: &str,
) -> Output {
    std::fs::create_dir_all(cwd).expect("dump cwd");
    Command::new(binary)
        .args([
            "--dump-image-data".to_owned(),
            file.display().to_string(),
            name.to_owned(),
        ])
        .current_dir(cwd)
        .env("DISPLAY", display)
        .output()
        .expect("run --dump-image-data")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run_snapshot_debug(
    binary: &Path,
    display: &str,
    config: &Path,
    output: &Path,
    envs: &[(&str, &str)],
) -> String {
    let mut command = Command::new(binary);
    command
        .arg("-s")
        .arg(output)
        .arg("-c")
        .arg(config)
        .env("DISPLAY", display)
        .env("DEBUG_GEOMETRY", "1")
        .current_dir(repo_root())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    let out = command.output().expect("run snapshot with DEBUG_GEOMETRY");
    assert!(
        out.status.success(),
        "snapshot failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn run_normal_debug(
    binary: &Path,
    display: &str,
    config: &Path,
    duration: Duration,
    envs: &[(&str, &str)],
) -> String {
    run_normal_debug_in(binary, display, config, duration, envs, &repo_root())
}

fn run_normal_debug_in(
    binary: &Path,
    display: &str,
    config: &Path,
    duration: Duration,
    envs: &[(&str, &str)],
    cwd: &Path,
) -> String {
    let mut command = Command::new(binary);
    command
        .arg("-c")
        .arg(config)
        .env("DISPLAY", display)
        .current_dir(cwd)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    let child = command.spawn().expect("spawn tint2 with debug env");
    std::thread::sleep(duration);
    // SAFETY: the pid is our own live child.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let out = child.wait_with_output().expect("wait for tint2");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn capture_systray_geometry(binary: &Path, display: &str, config: &Path, name: &str) -> String {
    let child = Command::new(binary)
        .arg("-c")
        .arg(config)
        .env("DISPLAY", display)
        .env("DEBUG_GEOMETRY", "1")
        .current_dir(repo_root())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tint2 for systray geometry");
    std::thread::sleep(Duration::from_millis(700));
    let _tray = TrayClient::spawn(display, name);
    std::thread::sleep(Duration::from_millis(2_000));
    // SAFETY: the pid is our own live child.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let out = child.wait_with_output().expect("wait for systray tint2");
    // Let the server process the manager's connection close before the next
    // test binary tries to own the same selection.
    if let Ok(x11) = X11::connect_to_display(display) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let free = x11
                .conn
                .get_selection_owner(x11.atoms.net_system_tray_screen)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .is_some_and(|reply| reply.owner == x11rb::NONE);
            if free {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// C `area_dump_geometry` blocks, one per rendered Panel 0.
fn geometry_trees(text: &str) -> Vec<Vec<String>> {
    let mut trees = Vec::new();
    let mut current: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with("tint2: Panel 0:") {
            if !current.is_empty() {
                trees.push(current);
            }
            current = vec![line.to_owned()];
        } else if !current.is_empty() {
            if line.starts_with("tint2:  ") {
                current.push(line.to_owned());
            } else {
                trees.push(current);
                current = Vec::new();
            }
        }
    }
    if !current.is_empty() {
        trees.push(current);
    }
    trees
}

fn frame_files(dir: &Path) -> Vec<(usize, u32, String)> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix("tint2-")?;
            let (_, rest) = rest.split_once("-panel-")?;
            let (panel, rest) = rest.split_once("-frame-")?;
            let frame = rest.strip_suffix(".png")?;
            Some((panel.parse().ok()?, frame.parse().ok()?, name))
        })
        .collect()
}

fn assert_geometry_match(c_text: &str, rust_text: &str, label: &str) {
    let c_trees = geometry_trees(c_text);
    let rust_trees = geometry_trees(rust_text);
    assert!(!c_trees.is_empty(), "{label}: C produced no geometry tree");
    assert!(
        !rust_trees.is_empty(),
        "{label}: Rust produced no geometry tree"
    );
    assert_eq!(
        c_trees.last(),
        rust_trees.last(),
        "{label}: last C/Rust geometry trees differ\nC:\n{}\nRust:\n{}",
        c_trees.last().unwrap().join("\n"),
        rust_trees.last().unwrap().join("\n"),
    );
}

struct TrayClient {
    child: Child,
}

impl TrayClient {
    fn spawn(display: &str, name: &str) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_tray_client"))
            .args(["--name", name])
            .env("DISPLAY", display)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn tray_client");
        Self { child }
    }
}

impl Drop for TrayClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// xclient fixture that keeps a task window alive until dropped.
struct TaskWindow {
    child: Child,
    window: u32,
}

impl TaskWindow {
    fn spawn(display: &str, title: &str, class: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_xclient"))
            .args(["--title", title, "--class", class])
            .env("DISPLAY", display)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn xclient");
        // The fixture prints its window id once mapped; read it so the window
        // exists before the dump starts.
        let window = child
            .stdout
            .take()
            .and_then(|stdout| {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                reader.read_line(&mut line).ok().map(|_| line)
            })
            .and_then(|line| line.trim().parse().ok())
            .expect("xclient window id");
        Self { child, window }
    }
}

impl Drop for TaskWindow {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Drops dead window ids from `_NET_CLIENT_LIST`.
///
/// Openbox in a long-lived lab can leave ids whose window is already gone; C
/// tint2 would show them as "Untitled" tasks while Rust filters them, making a
/// C/Rust task-tree comparison depend on lab history. Removing only ids that
/// fail `GetWindowAttributes` keeps the live fixtures untouched.
fn sanitize_client_list(x11: &X11) {
    let windows = x11
        .get_property_u32(x11.root, x11.atoms.net_client_list, AtomEnum::WINDOW.into())
        .unwrap_or_default();
    let live: Vec<u32> = windows
        .into_iter()
        .filter(|window| {
            x11.conn
                .get_window_attributes(*window)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .is_some()
        })
        .collect();
    if live.is_empty() {
        return;
    }
    let _ = x11.conn.change_property32(
        PropMode::REPLACE,
        x11.root,
        x11.atoms.net_client_list,
        AtomEnum::WINDOW,
        &live,
    );
    let _ = x11.flush();
}

fn wait_for_client(x11: &X11, window: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let windows = x11
            .get_property_u32(x11.root, x11.atoms.net_client_list, AtomEnum::WINDOW.into())
            .unwrap_or_default();
        if windows.contains(&window) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn explicit_live_test_display_panics() {
    let result = std::panic::catch_unwind(|| select_display(Some(":0".to_owned()), None));
    assert!(result.is_err(), "explicit :0 must not be skipped");
}

#[test]
fn explicit_unreachable_test_display_panics() {
    let result = std::panic::catch_unwind(|| {
        connect_display(&DisplayChoice {
            name: ":199".to_owned(),
            explicit: true,
        })
    });
    assert!(result.is_err(), "explicit unusable display must panic");
}

#[test]
fn implicit_live_display_is_skipped() {
    assert!(select_display(None, Some(":0".to_owned())).is_none());
}

#[test]
fn test_mode_exits_zero_without_x() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_without_display(&["--test".to_owned()], dir.path(), &[]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.starts_with("tint2: Running "),
        "missing run header: {text}"
    );
    assert!(text.contains("tests..."), "missing test count: {text}");
    assert!(text.contains("tint2: Test fixture-panel-buttons: succeeded"));
    assert!(text.contains("tint2: all "), "missing summary: {text}");
    assert!(text.contains("tests succeeded."), "missing summary: {text}");
    assert!(!text.contains("failed"), "unexpected failure: {text}");
}

#[test]
fn test_verbose_mode_exits_zero_without_x() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_without_display(&["--test-verbose".to_owned()], dir.path(), &[]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("tint2: Running 34 tests..."), "got: {text}");
    assert!(text.contains("tint2: Test theme-default: succeeded"));
    assert!(text.contains("tint2: all 34 tests succeeded."));
    // The failure-detail path is covered by an injected failing check in
    // `selftest::tests::verbose_rendering_prints_an_injected_failure_detail`;
    // there is no environment backdoor in the shipped binary.
    assert!(!text.contains("failed"));
}

#[test]
fn snapshot_writes_a_png_and_does_not_map_a_panel() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let output = lab.path("panel.png");
    let out = lab.run(&[
        "-s".to_owned(),
        output.display().to_string(),
        "-c".to_owned(),
        fixture("panel-buttons.tint2rc").display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(output.exists(), "snapshot file missing");
    let (width, height, _) = image_rgb(&output);
    assert_eq!((width, height), (600, 40));
    assert_eq!(
        lab.new_tint2_windows(),
        0,
        "snapshot mode left a panel window behind"
    );
}

#[test]
fn snapshot_reports_an_unwritable_path() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let output = lab.path("missing-dir/panel.png");
    let out = lab.run(&[
        "-s".to_owned(),
        output.display().to_string(),
        "-c".to_owned(),
        fixture("panel-buttons.tint2rc").display().to_string(),
    ]);
    assert!(!out.status.success(), "missing directory must fail");
    let text = stderr(&out);
    assert!(
        text.contains("snapshot") && text.contains("missing-dir"),
        "unclear error: {text}"
    );
    assert_eq!(lab.new_tint2_windows(), 0);
}

fn write_snapshot_config(
    lab: &Lab,
    name: &str,
    panel_size: &str,
    position: &str,
    extra: &str,
) -> PathBuf {
    let config = lab.path(name);
    std::fs::write(
        &config,
        format!(
            "rounded = 0\nbackground_color = #202020 100\n\npanel_items = P\n\
             panel_size = {panel_size}\npanel_position = {position}\n\
             panel_background_id = 1\n\nbutton = new\nbutton_text = X\n{extra}"
        ),
    )
    .unwrap();
    config
}

#[test]
fn snapshot_clamps_an_oversized_panel_like_c() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let cases = [
        (
            "wide-horizontal",
            "2000 40",
            "top center horizontal",
            u32::from(lab.x11.screen_width),
        ),
        (
            "wide-vertical",
            "2000 40",
            "top left vertical",
            u32::from(lab.x11.screen_height),
        ),
    ];
    let c_binary = c_reference();
    for (name, size, position, expected_width) in cases {
        let config = write_snapshot_config(&lab, &format!("{name}.tint2rc"), size, position, "");
        let rust_png = lab.path(&format!("rust-{name}.png"));
        let out = lab.run(&[
            "-s".to_owned(),
            rust_png.display().to_string(),
            "-c".to_owned(),
            config.display().to_string(),
        ]);
        assert!(out.status.success(), "{name}: {}", stderr(&out));
        let (width, height, _) = image_rgb(&rust_png);
        assert_eq!((width, height), (expected_width, 40), "{name}");
        assert!(width < 2000, "{name}: oversized width was not clamped");

        if let Some(c_binary) = c_binary.as_deref() {
            let c_png = lab.path(&format!("c-{name}.png"));
            run_c_snapshot(c_binary, &lab.display, &config, &c_png);
            let (c_width, c_height, _) = image_rgb(&c_png);
            assert_eq!(
                (c_width, c_height),
                (width, height),
                "{name}: C/Rust snapshot dimensions differ"
            );
        }
    }
}

#[test]
fn snapshot_empty_panel_fails_cleanly() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    // Negative raw panel tokens leave an empty area in Rust. C 17 crashes on
    // this input; the Rust CLI must report an error and exit nonzero instead.
    let config = write_snapshot_config(
        &lab,
        "empty-panel.tint2rc",
        "-100 -40",
        "top center horizontal",
        "",
    );
    let output = lab.path("empty-panel.png");
    let out = lab.run(&[
        "-s".to_owned(),
        output.display().to_string(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(!out.status.success(), "empty panel must fail");
    assert!(
        stderr(&out).contains("empty"),
        "unclear empty-panel error: {}",
        stderr(&out)
    );
    assert!(!output.exists(), "empty panel wrote a PNG");
    assert_eq!(lab.new_tint2_windows(), 0);
}

#[test]
fn snapshot_with_systray_does_not_host_a_tray() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let output = lab.path("systray-snapshot.png");
    let out = lab.run(&[
        "-s".to_owned(),
        output.display().to_string(),
        "-c".to_owned(),
        fixture("systray.tint2rc").display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(output.exists());
    assert_eq!(lab.new_tint2_windows(), 0);

    let owner = lab
        .x11
        .conn
        .get_selection_owner(lab.x11.atoms.net_system_tray_screen)
        .unwrap()
        .reply()
        .unwrap()
        .owner;
    assert_eq!(owner, x11rb::NONE, "snapshot owned the tray selection");

    let tray = Command::new(env!("CARGO_BIN_EXE_tray_client"))
        .args(["--name", "tray33-snapshot"])
        .env("DISPLAY", &lab.display)
        .output()
        .expect("run tray_client without a manager");
    assert_eq!(tray.status.code(), Some(2), "tray_client: {tray:?}");
    assert!(
        String::from_utf8_lossy(&tray.stderr).contains("no system tray manager"),
        "got: {}",
        String::from_utf8_lossy(&tray.stderr)
    );
}

/// The empty tray is visible before the first icon docks, and C computes its
/// width from `border + 2*paddingxlr - paddingx` even when no icon exists.
/// That negative internal desired size used to drift Rust's panel by 10 px;
/// the full C/Rust geometry tree and pixels must stay identical.
#[test]
fn empty_systray_layout_matches_c_negative_desired_size() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let config = fixture("systray.tint2rc");
    let rust_png = lab.path("empty-systray-rust.png");
    let rust_text = run_snapshot_debug(binary(), &lab.display, &config, &rust_png, &[]);
    let (rust_width, rust_height, rust_pixels) = image_rgb(&rust_png);
    assert_eq!(rust_width, u32::from(lab.x11.screen_width));

    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust empty-tray snapshot");
        return;
    };
    let c_png = lab.path("empty-systray-c.png");
    let c_text = run_snapshot_debug(&c_binary, &lab.display, &config, &c_png, &[]);
    let (c_width, c_height, c_pixels) = image_rgb(&c_png);
    assert_eq!((c_width, c_height), (rust_width, rust_height));
    assert_eq!(c_height, 34);

    assert_geometry_match(&c_text, &rust_text, "empty systray");
    let tree = geometry_trees(&rust_text)
        .last()
        .cloned()
        .expect("Rust geometry tree");
    assert!(
        tree.iter().any(|line| line.contains("Systray:")),
        "empty tray area missing from Rust tree:\n{}",
        tree.join("\n")
    );
    let ae = ae_ratio(&rust_pixels, &c_pixels);
    eprintln!("empty systray C/Rust AE = {:.4}%", ae * 100.0);
    assert_eq!(ae, 0.0, "empty systray pixels differ from C");
}

#[test]
fn snapshot_honors_panel_monitor_selection() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    for (name, monitor) in [
        ("primary", "primary"),
        ("all", "all"),
        ("out-of-range", "1"),
    ] {
        let config = write_snapshot_config(
            &lab,
            &format!("monitor-{name}.tint2rc"),
            "600 40",
            "top center horizontal",
            &format!("panel_monitor = {monitor}\n"),
        );
        let png = lab.path(&format!("monitor-{name}.png"));
        let out = lab.run(&[
            "-s".to_owned(),
            png.display().to_string(),
            "-c".to_owned(),
            config.display().to_string(),
        ]);
        assert!(out.status.success(), "{name}: {}", stderr(&out));
        let (width, height, _) = image_rgb(&png);
        assert_eq!((width, height), (600, 40), "monitor selection {name}");
    }
    assert_eq!(lab.new_tint2_windows(), 0);
}

const ORIENTATION_CONFIG: &str = "\
rounded = 0
border_width = 6
border_sides = L
background_color = #0000ff 100
border_color = #ff0000 100

panel_items = F
panel_size = 40 200
panel_position = center left vertical
panel_background_id = 1
";

/// C's vertical transform puts the pre-rotation left border at the output
/// bottom. This fixture has no text or icons, so C and Rust must match exactly.
#[test]
fn vertical_snapshot_orientation_matches_c() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let config = lab.path("orientation.tint2rc");
    std::fs::write(&config, ORIENTATION_CONFIG).unwrap();
    let rust_png = lab.path("rust-orientation.png");
    let out = lab.run(&[
        "-s".to_owned(),
        rust_png.display().to_string(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (width, height, pixels) = image_rgb(&rust_png);
    assert_eq!((width, height), (40, 200));
    assert_eq!(&pixels[..3], &[0, 0, 255], "top row must be the background");
    let bottom = (199 * 40 + 20) * 3;
    assert_eq!(
        &pixels[bottom..bottom + 3],
        &[255, 0, 0],
        "the left border must rotate to the bottom"
    );

    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the encoded orientation");
        return;
    };
    let c_png = lab.path("c-orientation.png");
    run_c_snapshot(&c_binary, &lab.display, &config, &c_png);
    let (c_width, c_height, c_pixels) = image_rgb(&c_png);
    assert_eq!(
        (c_width, c_height),
        (width, height),
        "C and Rust orientation dimensions differ"
    );
    assert_eq!(
        &c_pixels[..3],
        &[0, 0, 255],
        "C golden top row differs from the expected mapping"
    );
    let c_bottom = (199 * 40 + 20) * 3;
    assert_eq!(
        &c_pixels[c_bottom..c_bottom + 3],
        &[255, 0, 0],
        "C golden bottom border differs from the expected mapping"
    );
    assert_eq!(
        ae_ratio(&pixels, &c_pixels),
        0.0,
        "text-free vertical snapshot must match C exactly"
    );
}

fn flip_vertical_rgb(pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
    assert_eq!(pixels.len(), width as usize * height as usize * 3);
    let stride = width as usize * 3;
    let mut out = Vec::with_capacity(pixels.len());
    for row in pixels.chunks_exact(stride).rev() {
        out.extend_from_slice(row);
    }
    out
}

/// Full horizontal theme: dimensions, orientation and the <=0.5% pixel target
/// against C. Text and icons now use the same Xft options, Imlib2 resampler,
/// librsvg rasterizer and software icon blend as C; the remaining differences
/// are the documented rounded-corner background antialiasing.
#[test]
fn horizontal_theme_snapshot_matches_c_layout_and_orientation() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let config = theme("horizontal-dark-transparent.tint2rc");
    let rust_png = lab.path("rust-horizontal-theme.png");
    let out = lab.run(&[
        "-s".to_owned(),
        rust_png.display().to_string(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (width, height, rust_pixels) = image_rgb(&rust_png);
    assert_eq!(width, u32::from(lab.x11.screen_width));
    assert_eq!(height, 32);

    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust theme layout");
        return;
    };
    let c_png = lab.path("c-horizontal-theme.png");
    run_c_snapshot(&c_binary, &lab.display, &config, &c_png);
    let (c_width, c_height, c_pixels) = image_rgb(&c_png);
    assert_eq!(
        (c_width, c_height),
        (width, height),
        "theme dimensions differ"
    );
    let same = ae_ratio(&rust_pixels, &c_pixels);
    let flipped = ae_ratio(
        &rust_pixels,
        &flip_vertical_rgb(&c_pixels, c_width, c_height),
    );
    eprintln!("horizontal theme C/Rust AE = {:.4}%", same * 100.0);
    assert!(
        same < flipped,
        "horizontal theme orientation differs from C: same={same}, flipped={flipped}"
    );
    assert!(
        same <= 0.005,
        "horizontal full-theme parity must be <=0.5%: AE={:.3}%",
        same * 100.0
    );
}

/// Writes a clock-only 300x30 panel whose text is the literal `WWWWWWWW`.
fn text_only_config(lab: &Lab, name: &str) -> PathBuf {
    let config = lab.path(name);
    std::fs::write(
        &config,
        "rounded = 0\nbackground_color = #000000 100\n\npanel_items = C\n\
         panel_size = 300 30\npanel_position = top center horizontal\n\
         panel_background_id = 1\n\ntime1_format = WWWWWWWW\ntime1_font = Sans 12\n\
         clock_font_color = #ffffff 100\nclock_padding = 8 0\n",
    )
    .unwrap();
    config
}

/// Text-only C/Rust parity at 96 DPI with no scaling.
///
/// C draws on cairo-xlib surfaces, which report Xft's GRAY/FULL/ON font
/// options; the XCB surfaces this port uses report cairo's defaults. With the
/// same options applied, Pango's glyph rasterization must be pixel-identical.
#[test]
fn text_snapshot_matches_c_at_96_dpi() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let config = text_only_config(&lab, "text-96.tint2rc");
    let rust_png = lab.path("rust-text-96.png");
    let out = lab.run(&[
        "-s".to_owned(),
        rust_png.display().to_string(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (width, height, rust_pixels) = image_rgb(&rust_png);
    assert_eq!((width, height), (300, 30));
    assert!(
        painted_pixels(&rust_pixels, [0, 0, 0], 8) > 30,
        "text snapshot has no glyph ink"
    );

    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust text snapshot");
        return;
    };
    let c_png = lab.path("c-text-96.png");
    run_c_snapshot(&c_binary, &lab.display, &config, &c_png);
    let (c_width, c_height, c_pixels) = image_rgb(&c_png);
    assert_eq!((c_width, c_height), (width, height));
    let ae = ae_ratio(&rust_pixels, &c_pixels);
    eprintln!("text C/Rust AE at 96 DPI = {:.4}%", ae * 100.0);
    assert_eq!(ae, 0.0, "text-only snapshot must match C exactly");
}

/// Xft resource matrix: every C configuration must rasterize text exactly
/// like Rust. The root property is set per case and removed afterwards.
#[test]
fn text_snapshot_matches_c_for_xft_resource_matrix() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust resource matrix");
        return;
    };
    let config = text_only_config(&lab, "text-resources.tint2rc");
    let _restore = ResourceManagerGuard { lab: &lab };

    let cases: [(&str, Option<&str>); 8] = [
        ("default", None),
        ("hintstyle hintslight", Some("Xft.hintstyle: hintslight\n")),
        (
            "antialias 0 + hinting 0",
            Some("Xft.antialias: 0\nXft.hinting: 0\n"),
        ),
        ("rgba rgb", Some("Xft.rgba: rgb\n")),
        ("antialias on", Some("Xft.antialias: on\n")),
        ("hinting on", Some("Xft.hinting: on\n")),
        ("hintstyle unknown", Some("Xft.hintstyle: unknown\n")),
        (
            "antialias OFF (uppercase O ignored)",
            Some("Xft.antialias: OFF\n"),
        ),
    ];

    let mut c_images: Vec<Vec<u8>> = Vec::with_capacity(cases.len());
    for (index, (label, resources)) in cases.iter().enumerate() {
        match resources {
            Some(resources) => set_resource_manager(&lab, resources),
            None => remove_resource_manager(&lab),
        }
        let rust_png = lab.path(&format!("rust-xft-{index}.png"));
        let out = lab.run(&[
            "-s".to_owned(),
            rust_png.display().to_string(),
            "-c".to_owned(),
            config.display().to_string(),
        ]);
        assert!(out.status.success(), "{label}: stderr: {}", stderr(&out));
        let (width, height, rust_pixels) = image_rgb(&rust_png);
        assert_eq!((width, height), (300, 30), "{label}");
        assert!(
            painted_pixels(&rust_pixels, [0, 0, 0], 8) > 30,
            "{label}: text snapshot has no glyph ink"
        );

        let c_png = lab.path(&format!("c-xft-{index}.png"));
        run_c_snapshot(&c_binary, &lab.display, &config, &c_png);
        let (c_width, c_height, c_pixels) = image_rgb(&c_png);
        assert_eq!((c_width, c_height), (width, height), "{label}");
        let ae = ae_ratio(&rust_pixels, &c_pixels);
        eprintln!("Xft {label}: C/Rust AE = {:.4}%", ae * 100.0);
        assert_eq!(ae, 0.0, "{label}: text must match C exactly");
        c_images.push(c_pixels);
    }

    // The cases must actually exercise the resources: the C reference itself
    // has to change for the options that alter rasterization, and stay
    // identical for the ignored and default-valued spellings. The clock text
    // is the literal WWWWWWWW, so these images are time-independent.
    for index in [1usize, 2, 3, 6] {
        assert_ne!(
            c_images[index], c_images[0],
            "{}: C output did not change for this resource",
            cases[index].0
        );
    }
    for index in [4usize, 5, 7] {
        assert_eq!(
            c_images[index], c_images[0],
            "{}: C output should equal the default",
            cases[index].0
        );
    }
}

/// Text-only parity at panel scale 1.25 (96 DPI / 76.8).
///
/// Exercises `pango_cairo_context_set_resolution(96 * scale)` with the Xft
/// options and the same font at a non-integer DPI ratio.
#[test]
fn text_snapshot_matches_c_at_scale_125() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let config = lab.path("text-125.tint2rc");
    std::fs::write(
        &config,
        "rounded = 0\nbackground_color = #000000 100\n\npanel_items = C\n\
         panel_size = 400 40\npanel_position = top center horizontal\n\
         panel_background_id = 1\nscale_relative_to_dpi = 76.8\n\
         time1_format = WWWWWWWW\ntime1_font = Sans 12\n\
         clock_font_color = #ffffff 100\nclock_padding = 8 0\n",
    )
    .unwrap();
    let rust_png = lab.path("rust-text-125.png");
    let out = lab.run(&[
        "-s".to_owned(),
        rust_png.display().to_string(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (width, height, rust_pixels) = image_rgb(&rust_png);
    assert_eq!((width, height), (500, 50), "1.25 scale panel size");
    assert!(
        painted_pixels(&rust_pixels, [0, 0, 0], 8) > 30,
        "scaled text snapshot has no glyph ink"
    );

    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust text snapshot");
        return;
    };
    let c_png = lab.path("c-text-125.png");
    run_c_snapshot(&c_binary, &lab.display, &config, &c_png);
    let (c_width, c_height, c_pixels) = image_rgb(&c_png);
    assert_eq!((c_width, c_height), (width, height));
    let ae = ae_ratio(&rust_pixels, &c_pixels);
    eprintln!("text C/Rust AE at scale 1.25 = {:.4}%", ae * 100.0);
    assert_eq!(ae, 0.0, "scaled text-only snapshot must match C exactly");
}

/// PNG icon crop: C loads the file with Imlib2 and scales it with the same
/// resampler; with the software icon blend the whole crop must match.
#[test]
fn png_icon_crop_matches_c_within_half_a_percent() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let icon = lab.path("alpha-icon.png");
    let mut image = image::RgbaImage::new(24, 24);
    for y in 0..24u32 {
        for x in 0..24u32 {
            let alpha = match (x + y) % 4 {
                0 => 64,
                1 => 160,
                _ => 255,
            };
            image.put_pixel(
                x,
                y,
                image::Rgba([(x * 9) as u8, (y * 7) as u8, 0x80, alpha]),
            );
        }
    }
    image.save(&icon).unwrap();
    let config = lab.path("icon-button.tint2rc");
    std::fs::write(
        &config,
        format!(
            "rounded = 0\nbackground_color = #202020 100\n\npanel_items = P\n\
             panel_size = 200 48\npanel_position = top center horizontal\n\
             panel_background_id = 1\n\nbutton = new\nbutton_icon = {}\n\
             button_max_icon_size = 24\n",
            icon.display()
        ),
    )
    .unwrap();
    let rust_png = lab.path("rust-icon.png");
    let out = lab.run(&[
        "-s".to_owned(),
        rust_png.display().to_string(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (width, height, rust_pixels) = image_rgb(&rust_png);
    assert_eq!((width, height), (200, 48));
    assert!(
        painted_pixels(&rust_pixels, [0x20, 0x20, 0x20], 8) > 100,
        "icon snapshot has no icon pixels"
    );

    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust icon snapshot");
        return;
    };
    let c_png = lab.path("c-icon.png");
    run_c_snapshot(&c_binary, &lab.display, &config, &c_png);
    let (c_width, c_height, c_pixels) = image_rgb(&c_png);
    assert_eq!((c_width, c_height), (width, height));
    let ae = ae_ratio(&rust_pixels, &c_pixels);
    eprintln!("PNG icon C/Rust AE = {:.4}%", ae * 100.0);
    assert_eq!(ae, 0.0, "PNG icon crop must match C exactly");
}

/// Layered SVG icon: two overlapping translucent rectangles must rasterize and
/// composite (OVER, not Source) exactly like librsvg inside C's Imlib2 loader.
#[test]
fn svg_layered_icon_crop_matches_c_exactly() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let icon = repo_root().join("tests/fixtures/icons/layered.svg");
    let config = lab.path("svg-icon-button.tint2rc");
    std::fs::write(
        &config,
        format!(
            "rounded = 0\nbackground_color = #202020 100\n\npanel_items = P\n\
             panel_size = 200 48\npanel_position = top center horizontal\n\
             panel_background_id = 1\n\nbutton = new\nbutton_icon = {}\n\
             button_max_icon_size = 24\n",
            icon.display()
        ),
    )
    .unwrap();
    let rust_png = lab.path("rust-svg-icon.png");
    let out = lab.run(&[
        "-s".to_owned(),
        rust_png.display().to_string(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (width, height, rust_pixels) = image_rgb(&rust_png);
    assert_eq!((width, height), (200, 48));
    assert!(
        painted_pixels(&rust_pixels, [0x20, 0x20, 0x20], 8) > 100,
        "SVG icon snapshot has no icon pixels"
    );

    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust SVG icon snapshot");
        return;
    };
    let c_png = lab.path("c-svg-icon.png");
    run_c_snapshot(&c_binary, &lab.display, &config, &c_png);
    let (c_width, c_height, c_pixels) = image_rgb(&c_png);
    assert_eq!((c_width, c_height), (width, height));
    let ae = ae_ratio(&rust_pixels, &c_pixels);
    eprintln!("layered SVG icon C/Rust AE = {:.4}%", ae * 100.0);
    assert_eq!(ae, 0.0, "layered SVG icon crop must match C exactly");
}

/// `--dump-image-data` writes the same ARGB words as C for a layered SVG,
/// including content-sniffed files without an `.svg` extension.
#[test]
fn dump_image_data_svg_argb_matches_c_for_layered_and_sniffed_files() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust SVG dumps");
        return;
    };
    let fixture = repo_root().join("tests/fixtures/icons/layered.svg");
    let root = lab.path("svg-dump");
    for (index, file_name) in ["layered.svg", "layered", "layered.png"]
        .into_iter()
        .enumerate()
    {
        let case = root.join(format!("case-{index}"));
        let cwd_c = case.join("c");
        let cwd_rust = case.join("r");
        std::fs::create_dir_all(&case).unwrap();
        let input = case.join(file_name);
        std::fs::copy(&fixture, &input).unwrap();

        let c_out = run_dump_image_data(&c_binary, &lab.display, &cwd_c, &input, "image");
        assert!(
            c_out.status.success(),
            "{file_name}: C dump failed: {}",
            String::from_utf8_lossy(&c_out.stderr)
        );
        let rust_out = run_dump_image_data(binary(), &lab.display, &cwd_rust, &input, "image");
        assert!(
            rust_out.status.success(),
            "{file_name}: Rust dump failed: {}",
            String::from_utf8_lossy(&rust_out.stderr)
        );

        let c_source = std::fs::read_to_string(cwd_c.join("image.c")).unwrap();
        let rust_source = std::fs::read_to_string(cwd_rust.join("image.c")).unwrap();
        let c_values = source_values(&c_source);
        let rust_values = source_values(&rust_source);
        assert_eq!(
            c_values.len(),
            64,
            "{file_name}: expected the 8x8 layered SVG"
        );
        assert_eq!(
            c_values, rust_values,
            "{file_name}: ARGB words differ from C"
        );
        // The overlap pixel proves OVER compositing; a Source operator would
        // store 0x80000080 here instead of 0xC0400080.
        assert_eq!(
            rust_values[4 * 8 + 4],
            0xc040_0080,
            "{file_name}: overlapping shapes did not composite with OVER"
        );
    }
}

/// A translucent background with no border exercises the fake-transparency
/// `copy_area` wallpaper fill. The buffered black cairo base used to survive
/// that raw X copy and blend under the alpha, so alpha-60 did not match C.
#[test]
fn fake_transparency_alpha_snapshot_matches_c_exactly() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let config = lab.path("alpha60-no-border.tint2rc");
    std::fs::write(
        &config,
        "rounded = 0\n\
         border_width = 0\n\
         border_sides = TBLR\n\
         background_color = #202634 60\n\
         border_color = #000000 0\n\
         panel_items = P\n\
         panel_size = 600 40\n\
         panel_position = top center horizontal\n\
         panel_background_id = 1\n\
         button = new\n\
         button_text = one\n\
         button_font = Sans 10\n\
         button_font_color = #ffffff 100\n\
         button_background_id = 0\n\
         button_padding = 8 0\n",
    )
    .unwrap();

    let rust_png = lab.path("alpha60-rust.png");
    let out = lab.run(&[
        "-s".to_owned(),
        rust_png.display().to_string(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (width, height, rust_pixels) = image_rgb(&rust_png);
    assert_eq!(width, 600);
    assert_eq!(height, 40);

    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust alpha-60 snapshot");
        return;
    };
    let c_png = lab.path("alpha60-c.png");
    run_c_snapshot(&c_binary, &lab.display, &config, &c_png);
    let (c_width, c_height, c_pixels) = image_rgb(&c_png);
    assert_eq!((c_width, c_height), (width, height));
    let ae = ae_ratio(&rust_pixels, &c_pixels);
    eprintln!("alpha-60 no-border C/Rust AE = {:.4}%", ae * 100.0);
    assert_eq!(
        ae, 0.0,
        "alpha-60 fake-transparency background must match C exactly"
    );
}

/// Snapshot/background parity for the same theme without its text and icon
/// content: a focused background gate alongside the full-theme comparison.
#[test]
fn horizontal_theme_background_matches_c_within_half_a_percent() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let config = lab.path("horizontal-background.tint2rc");
    let mut text = std::fs::read_to_string(theme("horizontal-dark-transparent.tint2rc")).unwrap();
    // Last value wins in tint2's parser. Keeping only the (empty) systray area
    // preserves the theme's panel size, position, background, border and fake
    // transparency while removing the known-divergent glyphs and icons.
    text.push_str("\npanel_items = S\n");
    std::fs::write(&config, text).unwrap();

    let rust_png = lab.path("rust-horizontal-background.png");
    let out = lab.run(&[
        "-s".to_owned(),
        rust_png.display().to_string(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (width, height, rust_pixels) = image_rgb(&rust_png);
    assert_eq!(width, u32::from(lab.x11.screen_width));
    assert_eq!(height, 32);

    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust theme snapshot");
        return;
    };
    let c_png = lab.path("c-horizontal-background.png");
    run_c_snapshot(&c_binary, &lab.display, &config, &c_png);
    let (c_width, c_height, c_pixels) = image_rgb(&c_png);
    assert_eq!((c_width, c_height), (width, height));
    let ae = ae_ratio(&rust_pixels, &c_pixels);
    eprintln!("horizontal theme background C/Rust AE = {:.4}%", ae * 100.0);
    assert!(
        ae <= 0.005,
        "horizontal snapshot parity exceeds 0.5%: AE={:.3}%",
        ae * 100.0
    );
}

/// Vertical theme: C writes the panel rotated 90°. A wrong rotation flips the
/// clock against the launcher, so the same-orientation AE must be lower than
/// the vertically flipped AE.
#[test]
fn vertical_theme_snapshot_orientation_matches_c() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let config = theme("vertical-dark-transparent.tint2rc");
    let rust_png = lab.path("rust-vertical-theme.png");
    let out = lab.run(&[
        "-s".to_owned(),
        rust_png.display().to_string(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (width, height, rust_pixels) = image_rgb(&rust_png);
    assert_eq!(width, u32::from(lab.x11.screen_height));
    assert_eq!(height, 152);

    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; checked the Rust vertical layout");
        return;
    };
    let c_png = lab.path("c-vertical-theme.png");
    run_c_snapshot(&c_binary, &lab.display, &config, &c_png);
    let (c_width, c_height, c_pixels) = image_rgb(&c_png);
    assert_eq!(
        (c_width, c_height),
        (width, height),
        "theme dimensions differ"
    );
    let same = ae_ratio(&rust_pixels, &c_pixels);
    let flipped = ae_ratio(
        &rust_pixels,
        &flip_vertical_rgb(&c_pixels, c_width, c_height),
    );
    eprintln!("vertical theme C/Rust AE = {:.4}%", same * 100.0);
    assert!(
        same < flipped,
        "vertical theme orientation differs from C: same={same}, flipped={flipped}"
    );
    assert!(
        same <= 0.005,
        "vertical theme parity exceeds 0.5%: AE={:.3}%",
        same * 100.0
    );
}

#[test]
fn dump_config_writes_canonical_keys_without_x() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_without_display(
        &[
            "--dump-config".to_owned(),
            "-c".to_owned(),
            fixture("panel-buttons.tint2rc").display().to_string(),
        ],
        dir.path(),
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("panel_items = P:PFP"), "got: {text}");
    assert!(text.contains("panel_size = 600 40"), "got: {text}");
    assert!(
        text.lines()
            .any(|line| line.starts_with("panel_position = ")),
        "got: {text}"
    );
}

#[test]
fn dump_geometry_uses_the_c_area_format() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let out = lab.run(&[
        "--dump-geometry".to_owned(),
        "-c".to_owned(),
        fixture("panel-buttons.tint2rc").display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stderr(&out);
    for needle in [
        "tint2: Panel 0:",
        "Box: x = ",
        ", desired size = ",
        "Border: left = ",
        "Padding: left = right = ",
        "Text: x = ",
        "Children:",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in: {text}");
    }
    assert_eq!(lab.new_tint2_windows(), 0, "dump left a panel mapped");
}

#[test]
fn dump_geometry_widget_lines_match_c_for_static_configs() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; skipping geometry comparison");
        return;
    };
    for name in ["panel-buttons", "clock", "launcher", "battery", "execp"] {
        let config = if name == "clock" {
            // C and Rust run sequentially, so the live `%H:%M` fixture can
            // cross a minute boundary between the two dumps. Literal formats
            // keep the compared text stable while preserving the same clock
            // fonts, padding and panel geometry.
            let path = lab.path("clock-stable.tint2rc");
            let mut text = String::new();
            for line in std::fs::read_to_string(fixture("clock.tint2rc"))
                .unwrap()
                .lines()
            {
                if line.starts_with("time1_format") {
                    text.push_str("time1_format = CLOCKLINE1\n");
                } else if line.starts_with("time2_format") {
                    text.push_str("time2_format = CLOCKLINE2\n");
                } else {
                    text.push_str(line);
                    text.push('\n');
                }
            }
            std::fs::write(&path, text).unwrap();
            path
        } else {
            fixture(&format!("{name}.tint2rc"))
        };
        let c_text = run_snapshot_debug(
            &c_binary,
            &lab.display,
            &config,
            &lab.path(&format!("c-geometry-{name}.png")),
            &[],
        );
        let rust_text = run_snapshot_debug(
            binary(),
            &lab.display,
            &config,
            &lab.path(&format!("rust-geometry-{name}.png")),
            &[],
        );
        assert_geometry_match(&c_text, &rust_text, name);
        let expected: &[&str] = match name {
            "panel-buttons" => &["Text: x = "],
            "clock" => &["Text 1: y = ", "Text 2: y = "],
            "launcher" => &["Icon: w = h = ", "name = "],
            // C never assigns `battery_dump_geometry`; battery text lines are a
            // Rust-only addition tested separately below.
            "battery" => &["Battery:"],
            "execp" => &["Execp "],
            _ => &[],
        };
        for needle in expected {
            assert!(
                rust_text.contains(needle),
                "{name}: missing expected geometry line {needle:?}: {rust_text}"
            );
        }
    }
    assert_eq!(lab.new_tint2_windows(), 0);
}

#[test]
fn dump_geometry_battery_widget_lines_are_printed() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let prefix = repo_root()
        .join("tests/fixtures/battery-sys")
        .display()
        .to_string();
    let out = lab.run(&[
        "--dump-geometry".to_owned(),
        "-c".to_owned(),
        fixture("battery.tint2rc").display().to_string(),
        "--battery-sys-prefix".to_owned(),
        prefix,
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stderr(&out);
    for needle in ["Text 1: y = ", "Text 2: y = "] {
        assert!(text.contains(needle), "missing {needle:?}: {text}");
    }
}

#[test]
fn dump_geometry_task_lines_match_c() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; skipping task geometry comparison");
        return;
    };
    let task = TaskWindow::spawn(&lab.display, "task33-geometry", "Task33Geometry");
    assert!(
        wait_for_client(&lab.x11, task.window),
        "task geometry xclient never reached _NET_CLIENT_LIST"
    );
    sanitize_client_list(&lab.x11);
    let config = fixture("tasks.tint2rc");
    let debug = [("DEBUG_GEOMETRY", "1")];
    let c_text = run_normal_debug(
        &c_binary,
        &lab.display,
        &config,
        Duration::from_millis(1_300),
        &debug,
    );
    let rust_text = run_normal_debug(
        binary(),
        &lab.display,
        &config,
        Duration::from_millis(1_300),
        &debug,
    );
    assert_geometry_match(&c_text, &rust_text, "tasks");
    for needle in ["Task:", "Text: x = ", "Icon: x = "] {
        assert!(
            rust_text.contains(needle),
            "tasks: missing expected geometry line {needle:?}"
        );
    }
}

#[test]
fn dump_geometry_systray_lines_match_c() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let Some(c_binary) = c_reference() else {
        eprintln!("C tint2 reference not available; skipping systray geometry comparison");
        return;
    };
    let config = fixture("systray.tint2rc");
    let c_text = capture_systray_geometry(&c_binary, &lab.display, &config, "tray33");
    let rust_text = capture_systray_geometry(binary(), &lab.display, &config, "tray33");
    assert_geometry_match(&c_text, &rust_text, "systray");
    for needle in ["Icons:", "Icon: x = ", "name = tray33"] {
        assert!(
            rust_text.contains(needle),
            "systray: missing expected geometry line {needle:?}"
        );
    }
}

#[test]
fn debug_geometry_env_emits_the_c_tree() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let output = lab.path("debug-geometry.png");
    let out = lab.run_env(
        &[
            "-s".to_owned(),
            output.display().to_string(),
            "-c".to_owned(),
            fixture("panel-buttons.tint2rc").display().to_string(),
        ],
        &[("DEBUG_GEOMETRY", "1")],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stderr(&out);
    assert!(text.contains("tint2: Panel 0:"), "got: {text}");
    assert!(text.contains("Box: x = "), "got: {text}");
    assert!(text.contains("desired size = "), "got: {text}");
}

#[test]
fn debug_gradients_env_lists_every_area() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let out = lab.run_env(
        &[
            "-s".to_owned(),
            lab.path("gradients.png").display().to_string(),
            "-c".to_owned(),
            fixture("panel-buttons.tint2rc").display().to_string(),
        ],
        &[("DEBUG_GRADIENTS", "1")],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stderr(&out);
    assert!(
        text.contains("tint2: Initializing gradients for area Panel 0"),
        "got: {text}"
    );
    assert!(
        text.contains("tint2: Initializing gradients for area Button"),
        "got: {text}"
    );
}

#[test]
fn debug_icons_env_logs_theme_and_launcher_lookups() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let text = run_snapshot_debug(
        binary(),
        &lab.display,
        &fixture("launcher.tint2rc"),
        &lab.path("icons.png"),
        &[("DEBUG_ICONS", "1")],
    );
    for needle in [
        "Searching theme:",
        "Searching icon",
        "Loading launcher icon",
        "launcher icon",
        "not found in themes",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in: {text}");
    }
    assert!(
        text.contains("Found launcher icon") || text.contains("Launcher icon"),
        "missing launcher result line: {text}"
    );

    let icon = repo_root().join("tests/fixtures/icons/icon.png");
    let config = lab.path("button-icon.tint2rc");
    std::fs::write(
        &config,
        format!(
            "rounded = 0\nbackground_color = #202020 100\n\npanel_items = P\n\
             panel_size = 100 40\npanel_position = top center horizontal\n\
             panel_background_id = 1\n\nbutton = new\nbutton_icon = {}\n\
             button_text = I\n",
            icon.display()
        ),
    )
    .unwrap();
    let button_text = run_snapshot_debug(
        binary(),
        &lab.display,
        &config,
        &lab.path("button-icon.png"),
        &[("DEBUG_ICONS", "1")],
    );
    assert!(
        button_text.contains("Loading button icon"),
        "missing button load marker: {button_text}"
    );
    assert!(
        button_text.contains("Found button icon"),
        "missing button found marker: {button_text}"
    );
}

#[test]
fn debug_timer_fps_and_geometry_envs_emit_diagnostics() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let text = run_normal_debug(
        binary(),
        &lab.display,
        &fixture("clock.tint2rc"),
        Duration::from_millis(2_200),
        &[
            ("DEBUG_TIMERS", "1"),
            ("DEBUG_FPS", "1"),
            ("DEBUG_GEOMETRY", "1"),
        ],
    );
    for name in [
        "clock",
        "autohide",
        "execp",
        "battery",
        "urgency",
        "thumbnail",
        "screen",
    ] {
        assert!(
            text.contains(&format!("tint2: timers: init: {name}")),
            "missing timer init {name}: {text}"
        );
    }
    assert!(
        text.contains("tint2: timers: change: clock: on"),
        "got: {text}"
    );
    assert!(
        text.contains("tint2: timers: change: clock: off"),
        "got: {text}"
    );
    assert!(text.contains("tint2: timers: fire: clock"), "got: {text}");
    assert!(text.contains("fps = "), "missing frame stats: {text}");
    assert!(
        geometry_trees(&text).len() >= 2,
        "DEBUG_GEOMETRY did not repeat across renders: {text}"
    );
}

#[test]
fn debug_fps_static_panel_frame_count_matches_painted_passes() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let text = run_normal_debug_in(
        binary(),
        &lab.display,
        &fixture("panel-buttons.tint2rc"),
        Duration::from_millis(600),
        &[("DEBUG_FPS", "1"), ("DEBUG_GEOMETRY", "1")],
        lab.tmp.path(),
    );
    let paints = geometry_trees(&text).len() as u64;
    let last_frame = text
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("tint2: frame ")?;
            rest.split(':').next()?.parse::<u64>().ok()
        })
        .next_back()
        .unwrap_or(0);
    assert_eq!(
        last_frame, paints,
        "static panel FPS frame count must match painted passes: {text}"
    );
}

#[test]
fn debug_fps_frame_count_matches_painted_passes() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let config = seconds_clock_config(&lab, "fps-clock.tint2rc", "");
    let text = run_normal_debug_in(
        binary(),
        &lab.display,
        &config,
        Duration::from_millis(2_400),
        &[("DEBUG_FPS", "1"), ("DEBUG_GEOMETRY", "1")],
        lab.tmp.path(),
    );
    let paints = geometry_trees(&text).len() as u64;
    let last_frame = text
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("tint2: frame ")?;
            rest.split(':').next()?.parse::<u64>().ok()
        })
        .next_back()
        .unwrap_or_else(|| panic!("missing DEBUG_FPS stats: {text}"));
    assert_eq!(
        last_frame, paints,
        "FPS frame count must equal painted passes: {text}"
    );
}

#[test]
fn debug_frames_snapshot_writes_no_frames() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let out = lab.run_env(
        &[
            "-s".to_owned(),
            lab.path("frames.png").display().to_string(),
            "-c".to_owned(),
            fixture("panel-buttons.tint2rc").display().to_string(),
        ],
        &[("DEBUG_FRAMES", "1")],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(
        frame_files(lab.tmp.path()).is_empty(),
        "C save_screenshot does not write DEBUG_FRAMES captures"
    );
}

fn seconds_clock_config(lab: &Lab, name: &str, extra: &str) -> PathBuf {
    let config = lab.path(name);
    std::fs::write(
        &config,
        format!(
            "rounded = 0\nbackground_color = #000000 100\n\npanel_items = C\n\
             panel_size = 300 30\npanel_position = top center horizontal\n\
             panel_background_id = 1\n\ntime1_format = %H:%M:%S\n\
             time1_font = Sans 12\nclock_font_color = #ffffff 100\n\
             clock_padding = 8 0\n{extra}"
        ),
    )
    .unwrap();
    config
}

#[test]
fn debug_frames_static_panel_writes_only_painted_passes() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let text = run_normal_debug_in(
        binary(),
        &lab.display,
        &fixture("panel-buttons.tint2rc"),
        Duration::from_millis(600),
        &[("DEBUG_FRAMES", "1"), ("DEBUG_GEOMETRY", "1")],
        lab.tmp.path(),
    );
    let frames = frame_files(lab.tmp.path());
    let paints = geometry_trees(&text).len();
    assert_eq!(
        frames.len(),
        paints,
        "DEBUG_FRAMES must match DEBUG_GEOMETRY painted passes, not loop iterations"
    );
    if paints == 0 {
        assert!(frames.is_empty(), "static panel wrote unexpected frames");
    }
}

#[test]
fn debug_frames_event_loop_numbers_frames_per_pass() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let config = seconds_clock_config(&lab, "frames-clock.tint2rc", "");
    let _ = run_normal_debug_in(
        binary(),
        &lab.display,
        &config,
        Duration::from_millis(1_400),
        &[("DEBUG_FRAMES", "1")],
        lab.tmp.path(),
    );
    let mut frames: Vec<u32> = frame_files(lab.tmp.path())
        .into_iter()
        .map(|(_, frame, _)| frame)
        .collect();
    assert!(
        !frames.is_empty(),
        "event loop wrote no DEBUG_FRAMES capture"
    );
    frames.sort_unstable();
    frames.dedup();
    assert_eq!(frames.first().copied(), Some(0), "frames must start at 0");
    assert_eq!(
        frames,
        (0..frames.len() as u32).collect::<Vec<_>>(),
        "one-panel frames must increase by one per painted pass"
    );
}

#[test]
#[ignore = "requires two Xinerama heads"]
fn debug_frames_two_panels_share_frame_numbers() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let monitors = get_monitors(&lab.x11).unwrap_or_default();
    assert!(
        monitors.len() >= 2,
        "this ignored test requires a two-head Xinerama :99 lab"
    );
    let dir = lab.path("frames-two");
    std::fs::create_dir_all(&dir).unwrap();
    let config = seconds_clock_config(&lab, "frames-two-panel.tint2rc", "panel_monitor = all\n");
    let _ = run_normal_debug_in(
        binary(),
        &lab.display,
        &config,
        Duration::from_millis(1_600),
        &[("DEBUG_FRAMES", "1")],
        &dir,
    );
    let files = frame_files(&dir);
    assert!(!files.is_empty(), "two-panel run wrote no frames");
    let mut by_frame: std::collections::BTreeMap<u32, Vec<usize>> =
        std::collections::BTreeMap::new();
    for (panel, frame, _) in files {
        by_frame.entry(frame).or_default().push(panel);
    }
    let mut frame_numbers: Vec<u32> = by_frame.keys().copied().collect();
    frame_numbers.sort_unstable();
    assert_eq!(
        frame_numbers,
        (0..frame_numbers.len() as u32).collect::<Vec<_>>(),
        "frame counter must advance exactly once per painted pass"
    );
    let shared = by_frame
        .values_mut()
        .find_map(|panels| {
            panels.sort_unstable();
            panels.dedup();
            (panels.as_slice() == [0, 1]).then_some(())
        })
        .is_some();
    assert!(
        shared,
        "a painted pass must write both panels under the same frame number"
    );
}

#[test]
#[ignore = "requires two Xinerama heads"]
fn debug_geometry_labels_use_the_real_panel_index() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let monitors = get_monitors(&lab.x11).unwrap_or_default();
    assert!(
        monitors.len() >= 2,
        "this ignored test requires a two-head Xinerama :99 lab"
    );
    let config = lab.path("two-panel-geometry.tint2rc");
    let mut text = std::fs::read_to_string(fixture("panel-buttons.tint2rc")).unwrap();
    text.push_str("\npanel_monitor = all\n");
    std::fs::write(&config, text).unwrap();
    let text = run_normal_debug_in(
        binary(),
        &lab.display,
        &config,
        Duration::from_millis(500),
        &[("DEBUG_GEOMETRY", "1")],
        lab.tmp.path(),
    );
    let labels: Vec<usize> = panel_labels(&text);
    assert!(
        labels.len() >= 2,
        "two-panel DEBUG_GEOMETRY produced fewer than two trees: {text}"
    );
    assert!(
        labels.len().is_multiple_of(2) && labels.chunks(2).all(|pair| pair == [0, 1]),
        "each render pass must alternate the two Xinerama panels Panel 0/Panel 1: {labels:?}"
    );

    let dump = lab.run(&[
        "--dump-geometry".to_owned(),
        "-c".to_owned(),
        config.display().to_string(),
    ]);
    assert!(dump.status.success(), "stderr: {}", stderr(&dump));
    let dumped = panel_labels(&stderr(&dump));
    assert_eq!(
        &dumped[..2.min(dumped.len())],
        &[0, 1][..2.min(dumped.len())],
        "--dump-geometry must keep all panels labeled by index"
    );
}

fn panel_labels(text: &str) -> Vec<usize> {
    text.lines()
        .filter_map(|line| {
            line.strip_prefix("tint2: Panel ")?
                .split(':')
                .next()?
                .parse()
                .ok()
        })
        .collect()
}

#[test]
fn dump_tasks_prints_tab_separated_task_records() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let task = TaskWindow::spawn(&lab.display, "task33-dump", "Task33App");
    assert!(
        wait_for_client(&lab.x11, task.window),
        "xclient window never reached _NET_CLIENT_LIST"
    );
    let out = lab.run(&[
        "--dump-tasks".to_owned(),
        "-c".to_owned(),
        fixture("taskbar-multi.tint2rc").display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    let line = text
        .lines()
        .find(|line| line.contains("task33-dump"))
        .unwrap_or_else(|| panic!("task missing from dump: {text}"));
    let fields: Vec<&str> = line.split('\t').collect();
    assert_eq!(fields.len(), 7, "wrong column count in {line:?}");
    assert!(fields[0].starts_with("0x"), "window column: {line:?}");
    assert_eq!(fields[1], "task33-dump");
    assert_eq!(fields[2], "Task33App");
    assert_eq!(fields[6].split(',').count(), 4, "geometry: {line:?}");
    assert_eq!(lab.new_tint2_windows(), 0, "task dump left a panel mapped");
}

#[test]
fn dump_tooltip_shows_one_live_tooltip_then_cleans_up() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let out = lab.run(&[
        "--dump-tooltip".to_owned(),
        "-c".to_owned(),
        fixture("tooltip.tint2rc").display().to_string(),
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "expected one live tooltip: {text}");
    let line = lines[0];
    assert!(line.starts_with("tooltip text="), "got: {line}");
    assert!(line.contains("window=0x"), "missing mapped window: {line}");
    for key in [" x=", " y=", " w=", " h="] {
        assert!(line.contains(key), "missing {key:?} in {line}");
    }
    assert_eq!(
        lab.new_tint2_windows(),
        0,
        "tooltip dump left a panel mapped"
    );

    let none = lab.run(&[
        "--dump-tooltip".to_owned(),
        "-c".to_owned(),
        fixture("panel-buttons.tint2rc").display().to_string(),
    ]);
    assert!(none.status.success(), "stderr: {}", stderr(&none));
    assert_eq!(stdout(&none).trim(), "tooltip: none");
    assert_eq!(lab.new_tint2_windows(), 0);
}

#[test]
fn dump_monitors_prints_geometry_dpi_primary_and_names() {
    let _guard = lock();
    let Some(lab) = Lab::start_empty() else {
        return;
    };
    let out = lab.run(&["--dump-monitors".to_owned()]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    let line = text
        .lines()
        .next()
        .unwrap_or_else(|| panic!("missing monitor line: {text}"));
    assert!(line.starts_with("monitor 0 x="), "got: {line}");
    for key in [" y=", " w=", " h=", " dpi=", " primary=", " names="] {
        assert!(line.contains(key), "missing {key:?} in {line}");
    }
    assert_eq!(
        lab.new_tint2_windows(),
        0,
        "monitor dump left a panel mapped"
    );
}

fn source_values(source: &str) -> Vec<u32> {
    let start = source.find('{').expect("array start") + 1;
    let end = source.rfind('}').expect("array end");
    source[start..end]
        .split(',')
        .map(|value| value.trim().parse().expect("decimal ARGB value"))
        .collect()
}

#[test]
fn dump_image_data_writes_files_dimensions_and_argb_values() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("in.png");
    let pixels = vec![255, 0, 0, 255, 0, 255, 0, 128];
    image::RgbaImage::from_raw(2, 1, pixels)
        .unwrap()
        .save(&png)
        .unwrap();

    let out = run_without_display(
        &[
            "--dump-image-data".to_owned(),
            png.display().to_string(),
            "pngimage".to_owned(),
        ],
        dir.path(),
        &[],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));

    let header = std::fs::read_to_string(dir.path().join("pngimage.h")).unwrap();
    assert!(header.starts_with("#ifndef pngimage_h\n#define pngimage_h\n"));
    assert!(header.contains("#include <Imlib2.h>"));
    assert!(header.contains("extern int pngimage_width;"));
    assert!(header.contains("extern int pngimage_height;"));
    assert!(header.contains("extern DATA32 pngimage_data[];"));

    let source = std::fs::read_to_string(dir.path().join("pngimage.c")).unwrap();
    assert!(source.starts_with("#include <pngimage.h>\n"));
    assert!(source.contains("int pngimage_width = 2;"));
    assert!(source.contains("int pngimage_height = 1;"));
    assert_eq!(
        source_values(&source),
        vec![0xffff_0000, 0x8000_ff00],
        "0xAARRGGBB values differ"
    );
}

#[test]
fn dump_image_data_loads_svg_and_xpm_natural_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let svg = dir.path().join("in.svg");
    std::fs::write(
        &svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\">\
         <rect width=\"4\" height=\"4\" fill=\"#ff0000\"/></svg>",
    )
    .unwrap();
    let xpm = dir.path().join("in.xpm");
    std::fs::write(
        &xpm,
        "/* XPM */\nstatic char *x[] = {\n\"2 2 2 1\",\n\"a c #FF0000\",\n\
         \"b c #00FF00\",\n\"ab\",\n\"ba\"};\n",
    )
    .unwrap();

    for (file, name, pixels) in [
        (svg.display().to_string(), "svgimage", 16usize),
        (xpm.display().to_string(), "xpimage", 4usize),
    ] {
        let out = run_without_display(
            &[
                "--dump-image-data".to_owned(),
                file.clone(),
                name.to_owned(),
            ],
            dir.path(),
            &[],
        );
        assert!(out.status.success(), "{file}: {}", stderr(&out));
        let source = std::fs::read_to_string(dir.path().join(format!("{name}.c"))).unwrap();
        assert_eq!(
            source_values(&source).len(),
            pixels,
            "pixel count for {file}"
        );
    }

    let svg_source = std::fs::read_to_string(dir.path().join("svgimage.c")).unwrap();
    assert!(svg_source.contains("int svgimage_width = 4;"));
    assert!(svg_source.contains("int svgimage_height = 4;"));
    let xpm_source = std::fs::read_to_string(dir.path().join("xpimage.c")).unwrap();
    assert!(xpm_source.contains("int xpimage_width = 2;"));
    assert!(xpm_source.contains("int xpimage_height = 2;"));
}

#[test]
fn dump_image_data_unloadable_file_matches_c() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_without_display(
        &[
            "--dump-image-data".to_owned(),
            dir.path().join("missing.png").display().to_string(),
            "broken".to_owned(),
        ],
        dir.path(),
        &[],
    );
    assert!(
        out.status.success(),
        "C exits 0 after an unloadable image; stderr: {}",
        stderr(&out)
    );
    assert_eq!(stderr(&out).trim(), "tint2: Could not load image from file");
    assert!(!dir.path().join("broken.h").exists());
    assert!(!dir.path().join("broken.c").exists());
}

#[test]
fn dump_image_data_rejects_path_separators() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("in.png");
    image::RgbaImage::from_raw(1, 1, vec![1, 2, 3, 4])
        .unwrap()
        .save(&png)
        .unwrap();
    let out = run_without_display(
        &[
            "--dump-image-data".to_owned(),
            png.display().to_string(),
            "sub/image".to_owned(),
        ],
        dir.path(),
        &[],
    );
    assert!(!out.status.success(), "path separator name must fail");
    assert!(
        stderr(&out).contains("path separators"),
        "unclear error: {}",
        stderr(&out)
    );
    assert!(!dir.path().join("sub").exists());
}

#[test]
fn dump_image_data_removes_header_when_source_write_fails() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("in.png");
    image::RgbaImage::from_raw(1, 1, vec![9, 8, 7, 6])
        .unwrap()
        .save(&png)
        .unwrap();
    std::fs::create_dir(dir.path().join("collide.c")).unwrap();
    let out = run_without_display(
        &[
            "--dump-image-data".to_owned(),
            png.display().to_string(),
            "collide".to_owned(),
        ],
        dir.path(),
        &[],
    );
    assert!(!out.status.success(), "directory .c target must fail");
    assert!(
        !dir.path().join("collide.h").exists(),
        "header was left behind"
    );
}
