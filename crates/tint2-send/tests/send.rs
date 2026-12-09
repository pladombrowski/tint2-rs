//! X11-gated integration tests for the `tint2-send` compatibility helper.
//!
//! The binary itself reads `$DISPLAY`; the harness connects with the lab
//! display from `TINT2_TEST_DISPLAY` (falling back to a non-live `$DISPLAY`)
//! and points the child at the same server. Windows are named with the
//! legacy `WM_NAME`/`XA_STRING` property, which is all the C helper checks.
//!
//! Run with:
//! `TINT2_TEST_DISPLAY=:99 cargo test -p tint2-send`

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard, PoisonError};

use tint2_x11::is_live_display;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, KeyButMask, NotifyDetail, NotifyMode,
    PropMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

static TEST_LOCK: Mutex<()> = Mutex::new(());

const C_BINARY: &str = "/usr/bin/tint2-send";
const DISPLAY_POLICY_PROBE: &str = "send_harness_display_policy_probe";
const HARNESS_PROBE_ENV: &str = "TINT2_SEND_HARNESS_PROBE";

fn test_display() -> Option<String> {
    if let Ok(display) = std::env::var("TINT2_TEST_DISPLAY") {
        assert!(!display.is_empty(), "TINT2_TEST_DISPLAY is empty");
        assert!(
            !is_live_display(&display),
            "refusing live display {display:?}"
        );
        return Some(display);
    }
    let display = std::env::var("DISPLAY").ok()?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping tint2-send test: refusing display {display:?}");
        return None;
    }
    Some(display)
}

struct SendHarness {
    display: String,
    conn: RustConnection,
    root: Window,
    windows: Vec<Window>,
    _lock: MutexGuard<'static, ()>,
}

impl SendHarness {
    fn start() -> Option<Self> {
        let lock = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let display = test_display()?;
        let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
        let (conn, screen_num) = match x11rb::connect(Some(&display)) {
            Ok(connection) => connection,
            Err(error) if explicit => panic!("TINT2_TEST_DISPLAY={display} failed: {error}"),
            Err(error) => {
                eprintln!("skipping tint2-send test: cannot connect to {display}: {error}");
                return None;
            }
        };
        let root = conn.setup().roots[screen_num].root;
        Some(Self {
            display,
            conn,
            root,
            windows: Vec::new(),
            _lock: lock,
        })
    }

    fn new_window(&mut self, parent: Window) -> Window {
        let window = self.conn.generate_id().expect("generate window id");
        let aux = CreateWindowAux::new().background_pixel(0);
        self.conn
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                parent,
                0,
                0,
                10,
                10,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &aux,
            )
            .expect("create window");
        self.windows.push(window);
        window
    }

    fn set_property(&self, window: Window, property: Atom, ty: Atom, bytes: &[u8]) {
        self.conn
            .change_property(
                PropMode::REPLACE,
                window,
                property,
                ty,
                8,
                u32::try_from(bytes.len()).expect("property length"),
                bytes,
            )
            .expect("change property");
    }

    fn create_window_bytes(&mut self, name: &[u8], class: Option<&[u8]>) -> Window {
        let window = self.new_window(self.root);
        self.set_property(
            window,
            AtomEnum::WM_NAME.into(),
            AtomEnum::STRING.into(),
            name,
        );
        if let Some(class) = class {
            let mut bytes = Vec::with_capacity(class.len() * 2 + 2);
            bytes.extend_from_slice(class);
            bytes.push(0);
            bytes.extend_from_slice(class);
            bytes.push(0);
            self.set_property(
                window,
                AtomEnum::WM_CLASS.into(),
                AtomEnum::STRING.into(),
                &bytes,
            );
        }
        self.conn.sync().expect("sync fixture window");
        window
    }

    fn create_window(&mut self, name: &str, class: Option<&str>) -> Window {
        self.create_window_bytes(name.as_bytes(), class.map(str::as_bytes))
    }

    fn create_named_window(&mut self, name: &str) -> Window {
        self.create_window(name, None)
    }

    fn create_named_window_bytes(&mut self, name: &[u8]) -> Window {
        self.create_window_bytes(name, None)
    }

    /// A `tint2`-named window nested below an unnamed container, to exercise
    /// the `XQueryTree` walk.
    fn create_nested_named_window(&mut self, name: &str) -> Window {
        let container = self.create_window("container", None);
        let window = self.new_window(container);
        self.set_property(
            window,
            AtomEnum::WM_NAME.into(),
            AtomEnum::STRING.into(),
            name.as_bytes(),
        );
        self.conn.sync().expect("sync nested fixture window");
        window
    }

    /// A `tint2`-named leaf below `depth` unnamed containers.
    fn create_deep_named_window(&mut self, depth: usize, name: &str) -> Window {
        let mut parent = self.root;
        for _ in 0..depth {
            parent = self.new_window(parent);
        }
        let window = self.new_window(parent);
        self.set_property(
            window,
            AtomEnum::WM_NAME.into(),
            AtomEnum::STRING.into(),
            name.as_bytes(),
        );
        self.conn.sync().expect("sync deep fixture window");
        window
    }
}

impl Drop for SendHarness {
    fn drop(&mut self) {
        for &window in self.windows.iter().rev() {
            let _ = self.conn.destroy_window(window);
        }
        let _ = self.conn.flush();
        let _ = self.conn.sync();
    }
}

impl SendHarness {
    fn run_program(&self, program: &Path, args: &[&str]) -> Output {
        Command::new(program)
            .env("DISPLAY", &self.display)
            .args(args)
            .output()
            .unwrap_or_else(|error| panic!("run {}: {error}", program.display()))
    }

    fn run_bin(&self, args: &[&str]) -> Output {
        self.run_program(Path::new(env!("CARGO_BIN_EXE_tint2-send")), args)
    }

    /// Run the binary with raw (possibly non-UTF-8) argv bytes.
    fn run_bin_bytes(&self, args: &[&[u8]]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tint2-send"));
        command.env("DISPLAY", &self.display);
        for argument in args {
            command.arg(OsStr::from_bytes(argument));
        }
        command.output().expect("run tint2-send")
    }

    /// Round-trips with the server so every event the helper sent before it
    /// exited is already queued, then drains the queue.
    fn receive_events(&self) -> Vec<Event> {
        self.conn.sync().expect("sync event queue");
        let mut events = Vec::new();
        while let Some(event) = self.conn.poll_for_event().expect("poll event") {
            events.push(event);
        }
        events
    }

    fn atom(&self, name: &str) -> Atom {
        self.conn
            .intern_atom(false, name.as_bytes())
            .expect("intern atom")
            .reply()
            .expect("intern atom reply")
            .atom
    }
}

/// Crossing fields controlled by the helper. The wire `sequence` is assigned
/// by the server per receiving connection, so it is deliberately excluded
/// from the C-vs-Rust comparison.
#[derive(Debug, PartialEq, Eq)]
struct CrossingSummary {
    kind: &'static str,
    window: Window,
    mode: NotifyMode,
    detail: NotifyDetail,
    same_screen: bool,
    same_screen_focus: u8,
    send_event: bool,
    root: Window,
    child: Window,
    time: u32,
    root_x: i16,
    root_y: i16,
    event_x: i16,
    event_y: i16,
    state: KeyButMask,
}

fn crossing_summary(event: &Event) -> Option<CrossingSummary> {
    let (
        kind,
        window,
        mode,
        detail,
        same_screen_focus,
        root,
        child,
        time,
        root_x,
        root_y,
        event_x,
        event_y,
        state,
    ) = match event {
        Event::EnterNotify(event) => (
            "EnterNotify",
            event.event,
            event.mode,
            event.detail,
            event.same_screen_focus,
            event.root,
            event.child,
            event.time,
            event.root_x,
            event.root_y,
            event.event_x,
            event.event_y,
            event.state,
        ),
        Event::LeaveNotify(event) => (
            "LeaveNotify",
            event.event,
            event.mode,
            event.detail,
            event.same_screen_focus,
            event.root,
            event.child,
            event.time,
            event.root_x,
            event.root_y,
            event.event_x,
            event.event_y,
            event.state,
        ),
        _ => return None,
    };
    Some(CrossingSummary {
        kind,
        window,
        mode,
        detail,
        same_screen: same_screen_focus & 2 != 0,
        same_screen_focus,
        send_event: event.sent_event(),
        root,
        child,
        time,
        root_x,
        root_y,
        event_x,
        event_y,
        state,
    })
}

/// ClientMessage payload controlled by the helper. As with
/// [`CrossingSummary`], the server-assigned sequence number is excluded.
#[derive(Debug, PartialEq, Eq)]
struct ClientMessageSummary {
    window: Window,
    message_type: Atom,
    format: u8,
    send_event: bool,
    data: [u8; 20],
}

fn client_message_summary(event: &Event) -> Option<ClientMessageSummary> {
    match event {
        Event::ClientMessage(message) => Some(ClientMessageSummary {
            window: message.window,
            message_type: message.type_,
            format: message.format,
            send_event: event.sent_event(),
            data: message.data.as_data8(),
        }),
        _ => None,
    }
}

fn assert_no_stdout(output: &Output) {
    assert!(
        output.stdout.is_empty(),
        "unexpected stdout: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn show_sends_enter_notify_to_every_tint2_named_window() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let first = harness.create_named_window("tint2");
    let second = harness.create_named_window("tint2");
    let nested = harness.create_nested_named_window("tint2");
    let other = harness.create_window("other", Some("Tint2"));

    let output = harness.run_bin(&["show"]);
    assert!(
        output.status.success(),
        "stderr: {:?}",
        text(&output.stderr)
    );
    assert_no_stdout(&output);

    let events = harness.receive_events();
    for window in [first, second, nested] {
        let crossing = events
            .iter()
            .filter_map(crossing_summary)
            .find(|event| event.window == window)
            .unwrap_or_else(|| panic!("no crossing event for {window:#x}"));
        assert_eq!(crossing.kind, "EnterNotify");
        assert_eq!(crossing.mode, NotifyMode::NORMAL);
        assert_eq!(crossing.detail, NotifyDetail::VIRTUAL);
        assert!(crossing.same_screen);
        assert_eq!(crossing.same_screen_focus, 2, "same_screen only, no focus");
        assert!(crossing.send_event);
        assert_eq!(crossing.root, 0);
        assert_eq!(crossing.child, 0);
        assert_eq!(crossing.time, 0);
        assert_eq!(
            (
                crossing.root_x,
                crossing.root_y,
                crossing.event_x,
                crossing.event_y
            ),
            (0, 0, 0, 0)
        );
        assert_eq!(crossing.state, KeyButMask::default());
        let stderr = text(&output.stderr);
        assert!(
            stderr.contains(&format!("Showing tint2 window: {window:x}")),
            "missing show line for {window:#x}: {stderr:?}"
        );
    }
    assert!(
        !events
            .iter()
            .filter_map(crossing_summary)
            .any(|event| event.window == other),
        "window named 'other' must be ignored even with WM_CLASS Tint2"
    );
}

#[test]
fn hide_sends_leave_notify() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let window = harness.create_named_window("tint2");
    let other = harness.create_window("other", None);

    let output = harness.run_bin(&["hide"]);
    assert!(output.status.success());
    assert_no_stdout(&output);
    assert!(
        text(&output.stderr).contains(&format!("Hiding tint2 window: {window:x}")),
        "stderr: {:?}",
        text(&output.stderr)
    );

    let events = harness.receive_events();
    let crossing = events
        .iter()
        .filter_map(crossing_summary)
        .find(|event| event.window == window)
        .expect("no crossing event for the tint2 window");
    assert_eq!(crossing.kind, "LeaveNotify");
    assert_eq!(crossing.mode, NotifyMode::NORMAL);
    assert_eq!(crossing.detail, NotifyDetail::VIRTUAL);
    assert!(crossing.same_screen);
    assert_eq!(crossing.same_screen_focus, 2);
    assert!(crossing.send_event);
    assert!(
        !events
            .iter()
            .filter_map(crossing_summary)
            .any(|event| event.window == other)
    );
}

#[test]
fn ignores_wrong_property_type_and_net_wm_name_only() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    // A `WM_NAME` of type UTF8_STRING instead of STRING.
    let root = harness.root;
    let wrong_type = harness.new_window(root);
    let utf8 = harness.atom("UTF8_STRING");
    harness.set_property(wrong_type, AtomEnum::WM_NAME.into(), utf8, b"tint2");
    // `_NET_WM_NAME` only; no legacy WM_NAME.
    let net_only = harness.new_window(root);
    let net_wm_name = harness.atom("_NET_WM_NAME");
    harness.set_property(net_only, net_wm_name, utf8, b"tint2");
    harness.conn.sync().expect("sync typed fixtures");

    let output = harness.run_bin(&["show"]);
    assert!(output.status.success());
    assert!(
        text(&output.stderr).is_empty(),
        "unexpected stderr: {:?}",
        text(&output.stderr)
    );
    assert!(
        harness
            .receive_events()
            .iter()
            .filter_map(crossing_summary)
            .all(|event| event.window != wrong_type && event.window != net_only)
    );
}

#[test]
fn matches_only_exact_wm_name_bytes() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let target = harness.create_named_window("tint2");
    let prefix = harness.create_named_window_bytes(b"tint2x");
    let embedded_nul = harness.create_named_window_bytes(b"tint2\0junk");
    let high_byte = harness.create_named_window_bytes(b"tint2\xff");
    let mut long_name = b"tint2".to_vec();
    long_name.extend(std::iter::repeat_n(b'x', 5000));
    let long = harness.create_named_window_bytes(&long_name);

    let output = harness.run_bin(&["show"]);
    assert!(output.status.success());
    assert_no_stdout(&output);

    let events = harness.receive_events();
    let crossings: Vec<_> = events.iter().filter_map(crossing_summary).collect();
    assert_eq!(
        crossings
            .iter()
            .filter(|event| event.window == target)
            .count(),
        1
    );
    for window in [prefix, embedded_nul, high_byte, long] {
        assert_eq!(
            crossings
                .iter()
                .filter(|event| event.window == window)
                .count(),
            0,
            "WM_NAME must match the six raw bytes exactly; window {window:#x} matched"
        );
    }
    let stderr = text(&output.stderr);
    assert!(stderr.contains(&format!("Showing tint2 window: {target:x}")));
    assert_eq!(
        stderr.lines().count(),
        1,
        "only the exact match should log: {stderr:?}"
    );
}

#[test]
fn finds_tint2_window_below_deep_chain() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let leaf = harness.create_deep_named_window(64, "tint2");

    let output = harness.run_bin(&["show"]);
    assert!(
        output.status.success(),
        "stderr: {:?}",
        text(&output.stderr)
    );
    assert!(text(&output.stderr).contains(&format!("Showing tint2 window: {leaf:x}")));

    let events = harness.receive_events();
    let crossings: Vec<_> = events.iter().filter_map(crossing_summary).collect();
    assert_eq!(crossings.len(), 1);
    assert_eq!(crossings[0].window, leaf);
    assert_eq!(crossings[0].kind, "EnterNotify");
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn refresh_execp_rejects_missing_empty_and_too_long_names() {
    let Some(harness) = SendHarness::start() else {
        return;
    };

    let missing = harness.run_bin(&["refresh-execp"]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(text(&missing.stderr), "Error: missing execp name\n");
    assert_no_stdout(&missing);

    let empty = harness.run_bin(&["refresh-execp", ""]);
    assert_eq!(empty.status.code(), Some(1));
    assert_eq!(text(&empty.stderr), "Error: empty execp name\n");
    assert_no_stdout(&empty);

    let too_long = harness.run_bin(&["refresh-execp", "123456789012345678901"]);
    assert_eq!(too_long.status.code(), Some(1));
    assert_eq!(
        text(&too_long.stderr),
        "Error: execp name bigger than 20 bytes\n"
    );
    assert_no_stdout(&too_long);
}

#[test]
fn refresh_execp_sends_zero_padded_client_message() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let window = harness.create_named_window("tint2");
    let name = "desktop info";
    assert!(name.len() < 20);

    let output = harness.run_bin(&["refresh-execp", name]);
    assert!(output.status.success());
    assert_no_stdout(&output);
    assert!(
        text(&output.stderr).contains(&format!("Refreshing execp '{name}' for window: {window:x}")),
        "stderr: {:?}",
        text(&output.stderr)
    );

    let events = harness.receive_events();
    let message = events
        .iter()
        .filter_map(client_message_summary)
        .find(|message| message.window == window)
        .expect("no ClientMessage for the tint2 window");
    assert_eq!(message.message_type, harness.atom("_TINT2_REFRESH_EXECP"));
    assert_eq!(message.format, 8);
    assert!(message.send_event);
    assert_eq!(&message.data[..name.len()], name.as_bytes());
    assert!(
        message.data[name.len()..].iter().all(|byte| *byte == 0),
        "remaining data bytes must be zero: {:?}",
        message.data
    );
}

#[test]
fn refresh_execp_accepts_exactly_twenty_bytes() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let window = harness.create_named_window("tint2");
    let name = "12345678901234567890";
    assert_eq!(name.len(), 20);

    let output = harness.run_bin(&["refresh-execp", name]);
    assert!(output.status.success());
    assert_no_stdout(&output);

    let message = harness
        .receive_events()
        .iter()
        .filter_map(client_message_summary)
        .find(|message| message.window == window)
        .expect("no ClientMessage for the tint2 window");
    assert_eq!(&message.data, name.as_bytes());
}

#[test]
fn extra_arguments_are_ignored() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let window = harness.create_named_window("tint2");

    let show = harness.run_bin(&["show", "extra"]);
    assert!(show.status.success());
    assert_no_stdout(&show);
    let crossings: Vec<_> = harness
        .receive_events()
        .iter()
        .filter_map(crossing_summary)
        .collect();
    assert_eq!(crossings.len(), 1);
    assert_eq!(crossings[0].window, window);
    assert_eq!(crossings[0].kind, "EnterNotify");

    let hide = harness.run_bin(&["hide", "extra"]);
    assert!(hide.status.success());
    assert_no_stdout(&hide);
    let crossings: Vec<_> = harness
        .receive_events()
        .iter()
        .filter_map(crossing_summary)
        .collect();
    assert_eq!(crossings.len(), 1);
    assert_eq!(crossings[0].window, window);
    assert_eq!(crossings[0].kind, "LeaveNotify");

    let refresh = harness.run_bin(&["refresh-execp", "desktop info", "extra"]);
    assert!(refresh.status.success());
    assert_no_stdout(&refresh);
    let messages: Vec<_> = harness
        .receive_events()
        .iter()
        .filter_map(client_message_summary)
        .collect();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].window, window);
    assert_eq!(&messages[0].data[..12], b"desktop info");
}

#[test]
fn sends_exactly_one_event_per_matching_window() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let first = harness.create_named_window("tint2");
    let second = harness.create_named_window("tint2");
    let other = harness.create_window("other", Some("Tint2"));

    for action in ["show", "hide"] {
        let output = harness.run_bin(&[action]);
        assert!(output.status.success());
        let events = harness.receive_events();
        let crossings: Vec<_> = events.iter().filter_map(crossing_summary).collect();
        assert_eq!(crossings.len(), 2, "{action}: total event count");
        for window in [first, second] {
            assert_eq!(
                crossings
                    .iter()
                    .filter(|event| event.window == window)
                    .count(),
                1,
                "{action}: duplicate event for {window:#x}"
            );
        }
        assert!(
            crossings.iter().all(|event| event.window != other),
            "{action}: event sent to the ignored window"
        );
    }
}

#[test]
fn non_utf8_argv_is_byte_oriented() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let window = harness.create_named_window("tint2");

    // show reads no name argument; a non-UTF-8 extra argument must not panic.
    let show = harness.run_bin_bytes(&[b"show", b"\xff"]);
    assert_eq!(show.status.code(), Some(0));
    assert_no_stdout(&show);
    let crossings: Vec<_> = harness
        .receive_events()
        .iter()
        .filter_map(crossing_summary)
        .collect();
    assert_eq!(crossings.len(), 1);
    assert_eq!(crossings[0].window, window);
    assert_eq!(crossings[0].kind, "EnterNotify");

    // A non-UTF-8 execp name of at most 20 bytes is copied verbatim.
    let name = [0xff_u8, 0xfe];
    let refresh = harness.run_bin_bytes(&[b"refresh-execp", name.as_slice()]);
    assert_eq!(refresh.status.code(), Some(0));
    assert_no_stdout(&refresh);
    assert!(
        text(&refresh.stderr).contains(&format!("for window: {window:x}")),
        "stderr: {:?}",
        text(&refresh.stderr)
    );
    let messages: Vec<_> = harness
        .receive_events()
        .iter()
        .filter_map(client_message_summary)
        .collect();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].window, window);
    assert_eq!(&messages[0].data[..name.len()], &name);
    assert!(messages[0].data[name.len()..].iter().all(|byte| *byte == 0));

    // A non-UTF-8 action is an unknown action: lossy log, exit 0.
    let unknown = harness.run_bin_bytes(&[b"\xff"]);
    assert_eq!(unknown.status.code(), Some(0));
    assert_no_stdout(&unknown);
    assert!(
        text(&unknown.stderr).starts_with("Error: unknown action "),
        "stderr: {:?}",
        text(&unknown.stderr)
    );
    assert!(harness.receive_events().is_empty());
}

#[test]
fn unknown_action_prints_error_and_exits_zero_after_walking() {
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let window = harness.create_named_window("tint2");
    let output = harness.run_bin(&["bogus"]);
    assert_eq!(output.status.code(), Some(0));
    assert_no_stdout(&output);
    assert_eq!(text(&output.stderr), "Error: unknown action bogus\n");
    assert!(
        harness.receive_events().is_empty(),
        "unknown action must not send events (window {window:#x})"
    );
}

#[test]
fn missing_action_prints_usage_and_exits_one() {
    let Some(harness) = SendHarness::start() else {
        return;
    };
    let output = harness.run_bin(&[]);
    assert_eq!(output.status.code(), Some(1));
    assert_no_stdout(&output);
    assert_eq!(
        text(&output.stderr),
        "Usage: tint2-send [show|hide|refresh-execp]\n"
    );
}

#[test]
fn invalid_display_fails_with_c_message() {
    let output = Command::new(env!("CARGO_BIN_EXE_tint2-send"))
        .env("DISPLAY", ":65535")
        .arg("show")
        .output()
        .expect("run tint2-send");
    assert_eq!(output.status.code(), Some(1));
    assert_no_stdout(&output);
    assert_eq!(text(&output.stderr), "Failed to open X11 connection\n");
}

/// Runs one test in a child copy of this test binary so the display policy
/// can be exercised with a controlled environment.
fn run_display_probe(explicit: Option<&str>, display: &str) -> Output {
    let mut command = Command::new(std::env::current_exe().expect("test binary path"));
    command
        .args(["--exact", DISPLAY_POLICY_PROBE, "--nocapture"])
        .env(HARNESS_PROBE_ENV, "1")
        .env("DISPLAY", display)
        .env_remove("TINT2_TEST_DISPLAY");
    if let Some(explicit) = explicit {
        command.env("TINT2_TEST_DISPLAY", explicit);
    }
    command.output().expect("run display policy probe")
}

#[test]
fn send_harness_display_policy_probe() {
    if std::env::var_os(HARNESS_PROBE_ENV).is_none() {
        return;
    }
    assert!(
        SendHarness::start().is_none(),
        "unreachable implicit DISPLAY must be skipped"
    );
}

#[test]
fn implicit_unreachable_display_is_skipped() {
    let output = run_display_probe(None, ":77");
    assert!(
        output.status.success(),
        "probe failed: {:?}",
        text(&output.stderr)
    );
    assert!(
        text(&output.stderr).contains("skipping tint2-send test"),
        "stderr: {:?}",
        text(&output.stderr)
    );
}

#[test]
fn explicit_unreachable_display_still_panics() {
    let output = run_display_probe(Some(":77"), ":77");
    assert!(
        !output.status.success(),
        "explicit TINT2_TEST_DISPLAY failure must panic"
    );
    assert!(
        text(&output.stderr).contains("TINT2_TEST_DISPLAY=:77 failed"),
        "stderr: {:?}",
        text(&output.stderr)
    );
}

#[test]
fn c_and_rust_helpers_send_identical_events() {
    if !Path::new(C_BINARY).exists() {
        eprintln!("skipping C comparison: {C_BINARY} is not installed");
        return;
    }
    // Payload comparison covers every field the helper controls. The wire
    // sequence is server-assigned per receiving connection, so summaries
    // intentionally omit it.
    let Some(mut harness) = SendHarness::start() else {
        return;
    };
    let target = harness.create_named_window("tint2");
    let other = harness.create_window("other", Some("Tint2"));
    let c_binary = Path::new(C_BINARY);

    for action in ["show", "hide"] {
        let c = harness.run_program(c_binary, &[action]);
        let c_events = harness.receive_events();
        let rust = harness.run_bin(&[action]);
        let rust_events = harness.receive_events();

        let c_crossings: Vec<_> = c_events.iter().filter_map(crossing_summary).collect();
        let rust_crossings: Vec<_> = rust_events.iter().filter_map(crossing_summary).collect();
        assert_eq!(c_crossings, rust_crossings, "{action}: event mismatch");
        assert_eq!(c_crossings.len(), 1, "{action}: expected one target event");
        assert_eq!(c_crossings[0].window, target);
        assert!(
            c_crossings.iter().all(|event| event.window != other),
            "{action}: sent to a window named 'other'"
        );
        assert_eq!(c.stdout, rust.stdout, "{action}: stdout mismatch");
        assert_eq!(c.stderr, rust.stderr, "{action}: stderr mismatch");
        assert_eq!(c.status.code(), rust.status.code());
        assert_no_stdout(&c);
        assert_no_stdout(&rust);
    }

    let name = "desktop info";
    let c = harness.run_program(c_binary, &["refresh-execp", name]);
    let c_events = harness.receive_events();
    let rust = harness.run_bin(&["refresh-execp", name]);
    let rust_events = harness.receive_events();

    let c_messages: Vec<_> = c_events.iter().filter_map(client_message_summary).collect();
    let rust_messages: Vec<_> = rust_events
        .iter()
        .filter_map(client_message_summary)
        .collect();
    assert_eq!(c_messages, rust_messages, "ClientMessage mismatch");
    assert_eq!(c_messages.len(), 1, "expected one target ClientMessage");
    assert_eq!(c_messages[0].window, target);
    assert_eq!(
        c_messages[0].message_type,
        harness.atom("_TINT2_REFRESH_EXECP")
    );
    assert_eq!(c_messages[0].format, 8);
    assert!(c_messages[0].send_event);
    assert_eq!(&c_messages[0].data[..name.len()], name.as_bytes());
    assert!(
        c_messages[0].data[name.len()..]
            .iter()
            .all(|byte| *byte == 0)
    );
    assert_eq!(c.stdout, rust.stdout);
    assert_eq!(c.stderr, rust.stderr);
    assert_eq!(c.status.code(), rust.status.code());
    assert_no_stdout(&c);
    assert_no_stdout(&rust);
}
