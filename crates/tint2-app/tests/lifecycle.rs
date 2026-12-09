//! X11-gated lifecycle tests for Task 31: signals, reload/re-exec and
//! autohide.
//!
//! The C code is the authority for signal semantics: `SIGUSR1` tears down and
//! reinitializes in-process (same PID, windows recreated), `SIGUSR2` cleans up
//! and `execvp`s the original argv (same PID because `exec` replaces the
//! image, windows recreated), and `SIGINT`/`SIGTERM`/`SIGHUP` exit cleanly.
//! The plan's sketch expected a PID change on SIGUSR2; that is wrong and this
//! test asserts the C behavior instead (recorded in docs/specs/divergences.md).
//!
//! Run with:
//! `TINT2_TEST_DISPLAY=:99 cargo test -p tint2-app --test lifecycle`

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tint2_app::runtime::autohide;
use tint2_x11::{X11, is_live_display};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, EnterNotifyEvent, EventMask, KeyButMask,
    LeaveNotifyEvent, NotifyDetail, NotifyMode, Window, WindowClass,
};

static TEST_LOCK: Mutex<()> = Mutex::new(());
static NEXT_NAME: AtomicU32 = AtomicU32::new(1);

const PANEL_BUTTONS: &str = include_str!("../../../tests/fixtures/configs/panel-buttons.tint2rc");

/// Tray plus taskbar, ascending name sort so a `WM_NAME` change is observable
/// by the icon positions. No taskbar background config is needed.
const TRAY_ROUTE_CONFIG: &str = "\
rounded = 0
background_color = #101010 100

rounded = 0
background_color = #303030 100

panel_items = TS
panel_size = 320 48
panel_position = top center horizontal
panel_background_id = 1
systray_sort = ascending
systray_padding = 4 4 4
systray_background_id = 2
systray_icon_size = 24
";

fn test_display() -> Option<String> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping lifecycle test: refusing display {display:?}");
        return None;
    }
    Some(display)
}

fn lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn unique_panel_name(prefix: &str) -> String {
    format!(
        "tint2-test-{prefix}-{}-{}",
        std::process::id(),
        NEXT_NAME.fetch_add(1, Ordering::Relaxed)
    )
}

/// A panel process plus its own X connection for assertions.
struct Lab {
    display: String,
    name: String,
    dir: tempfile::TempDir,
    child: Child,
    x11: X11,
}

impl Lab {
    /// Starts the binary with a copy of `panel-buttons` plus `extra` lines and
    /// a unique `panel_window_name`.
    fn start(prefix: &str, extra: &str) -> Option<Self> {
        Self::start_with(
            prefix,
            Path::new(env!("CARGO_BIN_EXE_tint2")),
            PANEL_BUTTONS,
            extra,
            &[],
        )
    }

    /// Starts `binary` with `base` plus `extra`, a unique window name, and an
    /// isolated XDG tree. Used for the C-vs-Rust tray routing probe.
    fn start_with(
        prefix: &str,
        binary: &Path,
        base: &str,
        extra: &str,
        envs: &[(&str, &str)],
    ) -> Option<Self> {
        let display = test_display()?;
        let name = unique_panel_name(prefix);
        let dir = tempfile::tempdir().ok()?;
        let config_path = dir.path().join("tint2rc");
        let mut config = base.to_owned();
        config.push_str(&format!("\npanel_window_name = {name}\n"));
        config.push_str(extra);
        std::fs::write(&config_path, config).ok()?;
        let xdg = dir.path().join("xdg");
        std::fs::create_dir_all(&xdg).ok()?;
        let log_path = dir.path().join("panel.log");
        let log = std::fs::File::create(&log_path).ok()?;
        let mut command = Command::new(binary);
        command
            .arg("-c")
            .arg(&config_path)
            .env("DISPLAY", &display)
            .env("XDG_CONFIG_HOME", &xdg)
            .env("XDG_DATA_HOME", &xdg)
            .env("XDG_DATA_DIRS", "")
            .stdout(Stdio::null())
            .stderr(Stdio::from(log));
        for (key, value) in envs {
            command.env(key, value);
        }
        let child = command.spawn().ok()?;
        let x11 = X11::connect_to_display(&display).ok()?;
        // Park the pointer away from the top-center panel: a pointer resting
        // inside an autohide panel would immediately cancel the initial hide.
        let _ = x11.conn.warp_pointer(
            x11rb::NONE,
            x11.root,
            0,
            0,
            0,
            0,
            20,
            i16::try_from(x11.screen_height / 2).unwrap_or(200),
        );
        let _ = x11.flush();
        let lab = Self {
            display,
            name,
            dir,
            child,
            x11,
        };
        // The panel has mapped before tests assert geometry.
        if !lab.wait_any_panel(Duration::from_secs(5)) {
            panic!("panel window did not appear; log:\n{}", lab.log());
        }
        Some(lab)
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn config_path(&mut self) -> PathBuf {
        self.dir.path().join("tint2rc")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("panel.log")).unwrap_or_default()
    }

    /// Replaces `prefix = ...` in the config or appends it when absent.
    fn edit_config(&mut self, key: &str, value: &str) {
        let path = self.config_path();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut wrote = false;
        let mut lines: Vec<String> = text
            .lines()
            .map(|line| {
                if line.trim_start().starts_with(&format!("{key} ="))
                    || line.trim_start().starts_with(&format!("{key}="))
                {
                    wrote = true;
                    format!("{key} = {value}")
                } else {
                    line.to_owned()
                }
            })
            .collect();
        if !wrote {
            lines.push(format!("{key} = {value}"));
        }
        let mut file = std::fs::File::create(&path).expect("rewrite config");
        file.write_all(lines.join("\n").as_bytes())
            .expect("rewrite config");
        file.write_all(b"\n").expect("rewrite config");
    }

    fn signal(&self, signal: i32) {
        // SAFETY: the pid is our own live child; these signals have installed
        // handlers in the panel process.
        assert_eq!(unsafe { libc::kill(self.pid() as i32, signal) }, 0);
    }

    fn wm_name(&self, window: Window) -> Option<String> {
        self.x11
            .get_property_bytes(window, self.x11.atoms.wm_name, AtomEnum::STRING.into())
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Every window named exactly `name`, recursively like C `tint2-send`.
    /// Window managers may reparent a non-dock panel into a frame, so the
    /// panel is not necessarily a direct root child.
    fn named_windows(&self, name: &str) -> Vec<Window> {
        let mut found = Vec::new();
        let mut stack = vec![self.x11.root];
        while let Some(window) = stack.pop() {
            if self.wm_name(window).as_deref() == Some(name) {
                found.push(window);
            }
            if let Some(tree) = self
                .x11
                .conn
                .query_tree(window)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            {
                stack.extend(tree.children);
            }
        }
        found
    }

    fn panel_window(&self) -> Option<Window> {
        self.named_windows(&self.name).first().copied()
    }

    fn window_alive(&self, window: Window) -> bool {
        self.x11
            .conn
            .get_window_attributes(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some()
    }

    fn geometry(&self, window: Window) -> Option<(u16, u16)> {
        self.x11
            .conn
            .get_geometry(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| (reply.width, reply.height))
    }

    fn wait_any_panel(&self, timeout: Duration) -> bool {
        wait_until(timeout, || self.panel_window().is_some())
    }

    /// Waits for a named panel window with the requested size.
    fn wait_geometry(&self, name: &str, width: u16, height: u16, timeout: Duration) -> Window {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(window) = self.named_windows(name).first().copied()
                && self.geometry(window) == Some((width, height))
            {
                return window;
            }
            assert!(
                Instant::now() < deadline,
                "panel {name:?} did not reach {width}x{height}; log:\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_window_change(&self, old: Window, timeout: Duration) -> Window {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(window) = self.panel_window()
                && window != old
            {
                return window;
            }
            assert!(
                Instant::now() < deadline,
                "panel window was not recreated; log:\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn count_log(&self, needle: &str) -> usize {
        self.log().matches(needle).count()
    }

    /// Sends one synthetic root ConfigureNotify (the screen-layout restart).
    fn send_root_configure(&self) {
        let event = x11rb::protocol::xproto::ConfigureNotifyEvent {
            response_type: x11rb::protocol::xproto::CONFIGURE_NOTIFY_EVENT,
            sequence: 0,
            event: self.x11.root,
            window: self.x11.root,
            above_sibling: x11rb::NONE,
            x: 0,
            y: 0,
            width: self.x11.screen_width,
            height: self.x11.screen_height,
            border_width: 0,
            override_redirect: false,
        };
        self.x11
            .conn
            .send_event(false, self.x11.root, EventMask::STRUCTURE_NOTIFY, event)
            .expect("send root ConfigureNotify")
            .check()
            .expect("deliver root ConfigureNotify");
        self.x11.flush().expect("flush root ConfigureNotify");
    }

    fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(None) => return None,
                Err(_) => return None,
            }
        }
    }

    fn send_enter(&self, window: Window) {
        let event = EnterNotifyEvent {
            response_type: x11rb::protocol::xproto::ENTER_NOTIFY_EVENT,
            detail: NotifyDetail::VIRTUAL,
            sequence: 0,
            time: 0,
            root: self.x11.root,
            event: window,
            child: 0,
            root_x: 0,
            root_y: 0,
            event_x: 1,
            event_y: 1,
            state: KeyButMask::default(),
            mode: NotifyMode::NORMAL,
            same_screen_focus: 1,
        };
        self.x11
            .conn
            .send_event(false, window, EventMask::NO_EVENT, event)
            .expect("send EnterNotify")
            .check()
            .expect("deliver EnterNotify");
        self.x11.flush().expect("flush");
    }

    fn send_leave(&self, window: Window) {
        let event = LeaveNotifyEvent {
            response_type: x11rb::protocol::xproto::LEAVE_NOTIFY_EVENT,
            detail: NotifyDetail::VIRTUAL,
            sequence: 0,
            time: 0,
            root: self.x11.root,
            event: window,
            child: 0,
            root_x: 0,
            root_y: 0,
            event_x: 1,
            event_y: 1,
            state: KeyButMask::default(),
            mode: NotifyMode::NORMAL,
            same_screen_focus: 1,
        };
        self.x11
            .conn
            .send_event(false, window, EventMask::NO_EVENT, event)
            .expect("send LeaveNotify")
            .check()
            .expect("deliver LeaveNotify");
        self.x11.flush().expect("flush");
    }

    fn wait_geometry_named(&self, width: u16, height: u16, timeout: Duration) -> Window {
        self.wait_geometry(&self.name, width, height, timeout)
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            // SAFETY: our own child.
            unsafe {
                libc::kill(self.pid() as i32, libc::SIGKILL);
            }
            let _ = self.child.wait();
        }
    }
}

/// One `tray_client` process and the icon window it printed on stdout.
struct TrayClient {
    child: Child,
    icon: Window,
}

impl TrayClient {
    fn spawn(display: &str, name: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tray_client"))
            .args(["--name", name])
            .env("DISPLAY", display)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn tray_client");
        let stdout = child.stdout.take().expect("tray_client stdout");
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .expect("read tray_client icon id");
        let icon: u32 = line
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("bad tray_client icon id {line:?}"));
        Self { child, icon }
    }

    fn is_embedded(&self, x11: &X11) -> bool {
        let parent = x11
            .conn
            .query_tree(self.icon)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.parent);
        let viewable = x11
            .conn
            .get_window_attributes(self.icon)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|reply| reply.map_state == x11rb::protocol::xproto::MapState::VIEWABLE);
        parent.is_some_and(|parent| parent != x11.root) && viewable
    }

    fn root_x(&self, x11: &X11) -> Option<i16> {
        x11.conn
            .translate_coordinates(self.icon, x11.root, 0, 0)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.dst_x)
    }
}

impl Drop for TrayClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs the tray routing probe for one panel binary. `None` means no lab
/// display was available; assertion failures propagate.
fn tray_property_probe(prefix: &str, binary: &Path) -> Option<()> {
    let lab = Lab::start_with(prefix, binary, TRAY_ROUTE_CONFIG, "", &[])?;
    if !wait_until(Duration::from_secs(3), || {
        lab.x11
            .selection_owner(lab.x11.atoms.net_system_tray_screen)
            .is_ok_and(|owner| owner != 0)
    }) {
        panic!("{prefix}: the panel did not own the tray selection");
    }
    let alpha = TrayClient::spawn(&lab.display, &format!("{prefix}-alpha"));
    let beta = TrayClient::spawn(&lab.display, &format!("{prefix}-beta"));
    assert!(
        wait_until(Duration::from_secs(3), || {
            alpha.is_embedded(&lab.x11) && beta.is_embedded(&lab.x11)
        }),
        "{prefix}: tray icons did not embed; log:\n{}",
        lab.log()
    );
    let alpha_x = alpha.root_x(&lab.x11).expect("alpha x");
    let beta_x = beta.root_x(&lab.x11).expect("beta x");
    assert!(
        alpha_x < beta_x,
        "{prefix}: ascending sort initial order was alpha={alpha_x} beta={beta_x}"
    );

    // A known tray icon's WM_NAME must still reach the tray manager. C only
    // re-lays out the sorted list when the icon set changes, so dock a third
    // icon after the rename to make the new ascending order observable.
    lab.x11
        .set_property_bytes(
            alpha.icon,
            lab.x11.atoms.wm_name,
            AtomEnum::STRING.into(),
            b"zzz-tray-probe",
        )
        .expect("rename tray icon");
    lab.x11.flush().expect("flush rename");
    let gamma = TrayClient::spawn(&lab.display, &format!("{prefix}-gamma"));
    assert!(
        wait_until(Duration::from_secs(3), || gamma.is_embedded(&lab.x11)),
        "{prefix}: third tray icon did not embed; log:\n{}",
        lab.log()
    );
    assert!(
        wait_until(Duration::from_secs(3), || {
            let ax = alpha.root_x(&lab.x11).unwrap_or(i16::MIN);
            let bx = beta.root_x(&lab.x11).unwrap_or(i16::MAX);
            ax > bx
        }),
        "{prefix}: tray did not apply the renamed WM_NAME sort order; log:\n{}",
        lab.log()
    );

    // C's systray_find_icon branch returns before the taskbar sees this
    // property. An untracked viewable window with _NET_WM_STATE would
    // otherwise be added as a task and get _NET_WM_ICON_GEOMETRY.
    lab.x11
        .set_property_u32(
            alpha.icon,
            lab.x11.atoms.net_wm_state,
            AtomEnum::ATOM.into(),
            &[lab.x11.atoms.net_wm_state_above],
        )
        .expect("set tray _NET_WM_STATE");
    lab.x11.flush().expect("flush state");
    std::thread::sleep(Duration::from_millis(300));
    let geometry = lab
        .x11
        .get_property_u32_optional(
            alpha.icon,
            lab.x11.atoms.net_wm_icon_geometry,
            AtomEnum::NONE.into(),
        )
        .expect("read _NET_WM_ICON_GEOMETRY");
    assert!(
        geometry.is_none(),
        "{prefix}: tray icon received _NET_WM_ICON_GEOMETRY {geometry:?}; log:\n{}",
        lab.log()
    );
    assert!(
        alpha.is_embedded(&lab.x11),
        "{prefix}: tray icon disappeared after _NET_WM_STATE"
    );
    Some(())
}

/// A minimal live XSETTINGS manager for the font-change test.
struct XSettingsManager {
    x11: X11,
    window: Window,
    previous: Window,
}

impl XSettingsManager {
    fn start(display: &str, font: &str) -> Option<Self> {
        let x11 = X11::connect_to_display(display).ok()?;
        let selection = x11.atoms.xsettings_screen;
        let previous = x11.selection_owner(selection).ok()?;
        let window = x11.conn.generate_id().ok()?;
        x11.conn
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                x11.root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .ok()?
            .check()
            .ok()?;
        let manager = Self {
            x11,
            window,
            previous,
        };
        manager.publish(font)?;
        manager
            .x11
            .conn
            .set_selection_owner(manager.window, selection, x11rb::CURRENT_TIME)
            .ok()?
            .check()
            .ok()?;
        manager.x11.flush().ok()?;
        Some(manager)
    }

    fn publish(&self, font: &str) -> Option<()> {
        self.x11
            .set_property_bytes(
                self.window,
                self.x11.atoms.xsettings_settings,
                self.x11.atoms.xsettings_settings,
                &serialize_font(font),
            )
            .ok()?;
        self.x11.flush().ok()?;
        Some(())
    }
}

impl Drop for XSettingsManager {
    fn drop(&mut self) {
        let _ = self.x11.conn.set_selection_owner(
            self.previous,
            self.x11.atoms.xsettings_screen,
            x11rb::CURRENT_TIME,
        );
        let _ = self.x11.conn.destroy_window(self.window);
        let _ = self.x11.flush();
    }
}

/// `_XSETTINGS_SETTINGS` with one `Gtk/FontName` string entry.
fn serialize_font(font: &str) -> Vec<u8> {
    fn push_padded(buffer: &mut Vec<u8>, bytes: &[u8]) {
        buffer.extend_from_slice(bytes);
        while !buffer.len().is_multiple_of(4) {
            buffer.push(0);
        }
    }
    let name = b"Gtk/FontName";
    let value = font.as_bytes();
    let mut data = Vec::new();
    data.extend_from_slice(&[0, 0, 0, 0]); // little endian + padding
    data.extend_from_slice(&1u32.to_ne_bytes()); // serial
    data.extend_from_slice(&1u32.to_ne_bytes()); // one entry
    data.push(1); // string
    data.push(0);
    data.extend_from_slice(&(name.len() as u16).to_ne_bytes());
    push_padded(&mut data, name);
    data.extend_from_slice(&1u32.to_ne_bytes()); // entry serial
    data.extend_from_slice(&(value.len() as u32).to_ne_bytes());
    push_padded(&mut data, value);
    data
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if predicate() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn zombie_children(pid: u32) -> Vec<u32> {
    let path = format!("/proc/{pid}/task/{pid}/children");
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.split_whitespace()
        .filter_map(|value| value.parse::<u32>().ok())
        .filter(|child| {
            std::fs::read_to_string(format!("/proc/{child}/stat"))
                .ok()
                .and_then(|stat| stat.rsplit_once(") ").map(|(_, rest)| rest.to_owned()))
                .and_then(|rest| rest.chars().next())
                .is_some_and(|state| state == 'Z')
        })
        .collect()
}

#[test]
fn tray_properties_are_routed_to_the_tray_and_c_agrees() {
    let _guard = lock();
    let Some(()) = tray_property_probe("tray-rust", Path::new(env!("CARGO_BIN_EXE_tint2"))) else {
        return;
    };
    let c_binary = Path::new("/usr/bin/tint2");
    if c_binary.is_file() {
        tray_property_probe("tray-c", c_binary).expect("C tray probe needs the lab");
    } else {
        eprintln!("skipping C tray comparison: /usr/bin/tint2 is missing");
    }
}

#[test]
fn live_xsettings_font_change_restarts_exactly_once() {
    let _guard = lock();
    let Some(display) = test_display() else {
        return;
    };
    let Some(manager) = XSettingsManager::start(&display, "Sans 11") else {
        return;
    };
    let Some(lab) = Lab::start("xsettings", "") else {
        return;
    };
    assert!(
        wait_until(Duration::from_secs(3), || {
            lab.count_log("XSETTINGS font Sans 11") >= 1
        }),
        "panel did not read the initial XSETTINGS font; log:\n{}",
        lab.log()
    );
    let pid = lab.pid();
    let old_window = lab.panel_window().unwrap();

    manager.publish("Sans 16").expect("publish new font");
    let new_window = lab.wait_window_change(old_window, Duration::from_secs(3));
    assert!(wait_until(Duration::from_secs(3), || {
        lab.count_log("XSETTINGS font changed to Sans 16") >= 1
            && lab.count_log("restarting tint2") >= 1
    }));
    assert_eq!(lab.pid(), pid, "font change must not change the PID");
    assert!(lab.window_alive(new_window));

    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(
        lab.count_log("restarting tint2"),
        1,
        "XSETTINGS font change looped; log:\n{}",
        lab.log()
    );
    assert_eq!(lab.named_windows(&lab.name).len(), 1);
}

#[test]
fn batched_root_configure_restarts_exactly_once() {
    let _guard = lock();
    // The second event can land before or after the reconnect drain; either
    // way one layout burst must produce exactly one restart. The post-drain
    // ordering is pinned down by `in_flight_root_configure_restart_is_coalesced`.
    for run in 1..=5 {
        let Some(lab) = Lab::start("burst", "") else {
            return;
        };
        let pid = lab.pid();
        let old_window = lab.panel_window().unwrap();
        // Both events are queued before the first one is handled. C discards
        // the duplicate when it reopens the Display; Rust keeps the connection
        // and coalesces the in-flight duplicate over 250 ms.
        lab.send_root_configure();
        lab.send_root_configure();
        let new_window = lab.wait_window_change(old_window, Duration::from_secs(3));
        assert!(wait_until(Duration::from_secs(2), || {
            lab.count_log("configuration change in the root window") >= 1
        }));
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(
            lab.count_log("configuration change in the root window"),
            1,
            "run {run}: batched root ConfigureNotify replayed a second restart; log:\n{}",
            lab.log()
        );
        assert_eq!(lab.pid(), pid);
        assert_eq!(lab.named_windows(&lab.name).len(), 1);
        assert!(lab.window_alive(new_window));
    }
}

#[test]
fn in_flight_root_configure_restart_is_coalesced() {
    let _guard = lock();
    // A duplicate can arrive after the new session drained the old queue: wait
    // for the first restart to be logged (the drain has run at that point),
    // then send the duplicate into the rebuilt session within the window.
    for run in 1..=5 {
        let Some(lab) = Lab::start("in-flight", "") else {
            return;
        };
        let pid = lab.pid();
        let old_window = lab.panel_window().unwrap();
        lab.send_root_configure();
        assert!(wait_until(Duration::from_secs(2), || {
            lab.count_log("configuration change in the root window") >= 1
        }));
        lab.send_root_configure();
        let new_window = lab.wait_window_change(old_window, Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(
            lab.count_log("configuration change in the root window"),
            1,
            "run {run}: in-flight root ConfigureNotify replayed a second restart; log:\n{}",
            lab.log()
        );
        assert_eq!(lab.pid(), pid);
        assert_eq!(lab.named_windows(&lab.name).len(), 1);
        assert!(lab.window_alive(new_window));
    }
}

#[test]
fn separate_root_configure_events_restart_after_the_coalescing_window() {
    let _guard = lock();
    let Some(lab) = Lab::start("configure-gap", "") else {
        return;
    };
    let pid = lab.pid();
    let first = lab.panel_window().unwrap();
    lab.send_root_configure();
    let second = lab.wait_window_change(first, Duration::from_secs(3));
    assert!(wait_until(Duration::from_secs(2), || {
        lab.count_log("configuration change in the root window") >= 1
    }));
    // Outside the 250 ms window only a real burst is coalesced; a later layout
    // change must restart again.
    std::thread::sleep(Duration::from_millis(350));
    lab.send_root_configure();
    let third = lab.wait_window_change(second, Duration::from_secs(3));
    assert!(wait_until(Duration::from_secs(2), || {
        lab.count_log("configuration change in the root window") >= 2
    }));
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        lab.count_log("configuration change in the root window"),
        2,
        "separate root ConfigureNotify events must each restart; log:\n{}",
        lab.log()
    );
    assert_eq!(lab.pid(), pid);
    assert_eq!(lab.named_windows(&lab.name).len(), 1);
    assert!(lab.window_alive(third));
}

#[test]
fn sigusr1_then_sigterm_during_restart_exits_cleanly() {
    let _guard = lock();
    let Some(mut lab) = Lab::start("usr1-term", "") else {
        return;
    };
    let pid = lab.pid();
    lab.signal(libc::SIGUSR1);
    // Give the restart path a chance to start tearing down/building while the
    // termination signal is already in flight.
    std::thread::sleep(Duration::from_millis(2));
    lab.signal(libc::SIGTERM);
    let status = lab
        .wait_exit(Duration::from_secs(3))
        .expect("SIGUSR1 followed by SIGTERM must not get stuck");
    assert!(status.success(), "combined signal exit status: {status:?}");
    assert_eq!(lab.pid(), pid);
}

#[test]
fn sigusr1_reloads_config_in_place_without_changing_pid() {
    let _guard = lock();
    let Some(mut lab) = Lab::start("usr1", "") else {
        return;
    };
    let pid = lab.pid();
    let old_window = lab.panel_window().unwrap();
    lab.edit_config("panel_size", "600 60");
    lab.signal(libc::SIGUSR1);
    let new_window = lab.wait_window_change(old_window, Duration::from_secs(5));
    assert_eq!(lab.geometry(new_window), Some((600, 60)));
    assert_eq!(lab.pid(), pid, "SIGUSR1 must not change the PID");
    assert!(!lab.window_alive(old_window));
    assert_eq!(lab.named_windows(&lab.name).len(), 1);
    assert!(lab.log().contains("restarting tint2"));
}

#[test]
fn sigusr2_reexecs_without_changing_pid_and_recreates_windows() {
    let _guard = lock();
    let Some(mut lab) = Lab::start("usr2", "") else {
        return;
    };
    let pid = lab.pid();
    let new_name = unique_panel_name("usr2-new");
    lab.edit_config("panel_size", "620 44");
    lab.edit_config("panel_window_name", &new_name);
    lab.signal(libc::SIGUSR2);
    // A new window name proves the config was re-read and the panels rebuilt;
    // the PID is preserved because C `execvp`s the same process image.
    let new_window = lab.wait_geometry(&new_name, 620, 44, Duration::from_secs(5));
    assert_eq!(lab.pid(), pid, "SIGUSR2 uses execvp and keeps the PID");
    // X may reuse the old resource ids after the connection closes, so the
    // old *name* must be gone rather than the numeric id.
    assert_eq!(lab.named_windows(&lab.name).len(), 0);
    assert_eq!(lab.geometry(new_window), Some((620, 44)));
    assert!(lab.log().contains("reexecuting tint2"));
    lab.name = new_name;
}

#[test]
fn sigterm_exits_cleanly() {
    let _guard = lock();
    let Some(mut lab) = Lab::start("term", "") else {
        return;
    };
    lab.signal(libc::SIGTERM);
    let status = lab.wait_exit(Duration::from_secs(2)).expect("panel exited");
    assert!(status.success(), "SIGTERM exit status: {status:?}");
    assert_eq!(lab.named_windows(&lab.name).len(), 0);
}

#[test]
fn sighup_exits_without_reloading() {
    let _guard = lock();
    let Some(mut lab) = Lab::start("hup", "") else {
        return;
    };
    let old_window = lab.panel_window().unwrap();
    lab.edit_config("panel_size", "640 64");
    lab.signal(libc::SIGHUP);
    let status = lab.wait_exit(Duration::from_secs(2)).expect("panel exited");
    assert!(status.success(), "SIGHUP exit status: {status:?}");
    assert!(!lab.window_alive(old_window));
    assert_eq!(lab.named_windows(&lab.name).len(), 0);
}

#[test]
fn sigchld_reaps_execp_children() {
    let _guard = lock();
    let Some(lab) = Lab::start(
        "chld",
        "\npanel_items = E\nexecp = new\nexecp_name = short\nexecp_command = exit 0\nexecp_interval = 1\nexecp_font = Sans 10\n",
    ) else {
        return;
    };
    // Several refresh cycles: with SIGCHLD wired through the self-pipe the
    // shared reaper collects every child, so none may remain a zombie.
    std::thread::sleep(Duration::from_millis(2500));
    let zombies = zombie_children(lab.pid());
    assert!(
        zombies.is_empty(),
        "execp children were not reaped: {zombies:?}; log:\n{}",
        lab.log()
    );
}

#[test]
fn autohide_forced_synthetic_events_ignore_five_second_timeouts() {
    let _guard = lock();
    // 5 s configured timeouts make a non-forced implementation fail outright;
    // forced synthetic events must react well under 100 ms.
    let Some(lab) = Lab::start(
        "autohide",
        "\nautohide = 1\nautohide_height = 5\nautohide_show_timeout = 5\nautohide_hide_timeout = 5\npanel_position = top center horizontal\n",
    ) else {
        return;
    };
    let visible = lab.wait_geometry_named(600, 40, Duration::from_secs(2));
    let started = Instant::now();
    lab.send_leave(visible);
    let hidden = lab.wait_geometry_named(600, 5, Duration::from_millis(500));
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "forced hide waited {}ms with a 5 s timeout",
        started.elapsed().as_millis()
    );

    let started = Instant::now();
    lab.send_enter(hidden);
    let visible = lab.wait_geometry_named(600, 40, Duration::from_millis(500));
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "forced show waited {}ms with a 5 s timeout",
        started.elapsed().as_millis()
    );

    let started = Instant::now();
    lab.send_leave(visible);
    lab.wait_geometry_named(600, 5, Duration::from_millis(500));
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "second forced hide waited {}ms with a 5 s timeout",
        started.elapsed().as_millis()
    );
}

/// The hide abort helper: `XQueryPointer(panel)` must report the child window.
/// `scripts/smoke-lifecycle.sh` drives the real crossing (background -> tray
/// icon) and asserts the panel stays visible; this test covers the exact C
/// `XQueryPointer` predicate without depending on pointer motion.
#[test]
fn pointer_over_a_tray_child_blocks_a_real_hide() {
    let _guard = lock();
    let Some(lab) = Lab::start(
        "child",
        "\nautohide = 1\nautohide_height = 5\nautohide_show_timeout = 0\nautohide_hide_timeout = 0\npanel_position = top center horizontal\n",
    ) else {
        return;
    };
    let hidden = lab.wait_geometry_named(600, 5, Duration::from_secs(2));
    lab.send_enter(hidden);
    let panel = lab.wait_geometry_named(600, 40, Duration::from_millis(300));
    let child = lab.x11.conn.generate_id().expect("window id");
    lab.x11
        .conn
        .create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            child,
            panel,
            0,
            0,
            10,
            10,
            0,
            x11rb::protocol::xproto::WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &x11rb::protocol::xproto::CreateWindowAux::new()
                .background_pixel(0x00ff00)
                .override_redirect(1),
        )
        .expect("create child");
    lab.x11.conn.map_window(child).expect("map child");
    lab.x11.flush().expect("flush");
    let origin = lab
        .x11
        .conn
        .translate_coordinates(panel, lab.x11.root, 0, 0)
        .expect("translate")
        .reply()
        .expect("translate");
    lab.x11
        .conn
        .warp_pointer(
            x11rb::NONE,
            lab.x11.root,
            0,
            0,
            0,
            0,
            origin.dst_x + 2,
            origin.dst_y + 2,
        )
        .expect("warp pointer");
    lab.x11.flush().expect("flush");
    assert!(
        autohide::pointer_over_child(&lab.x11, panel),
        "pointer should report the child"
    );
    // The panel stays visible because the hide path checks for the child.
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(lab.geometry(panel), Some((600, 40)));
}
