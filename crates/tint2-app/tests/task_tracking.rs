//! X11-gated EWMH task tracking tests.
//!
//! These tests drive the real `xclient` fixture against the Xephyr lab and
//! need `TINT2_TEST_DISPLAY=:99` (or a non-`:0` `$DISPLAY`). They never touch
//! the live desktop. The lab's two xmessage fixtures are ignored by filtering
//! on the exact fixture window ids/titles.
//!
//! Run with:
//! `TINT2_TEST_DISPLAY=:99 cargo test -p tint2-app --test task_tracking`

use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tint2_app::runtime::taskbar::{TaskAreaGeometry, TaskbarRuntime, icon_geometry_value};
use tint2_app::task_model::{ALL_DESKTOPS, TaskModel};
use tint2_config::TaskState;
use tint2_core::geometry::Rect;
use tint2_render::MAX_ICON_SIDE;
use tint2_x11::{
    Desktops, Monitor, PanelPosition, Viewport, X11, get_monitors, get_window_coordinates,
    is_live_display, read_desktops,
};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, Window, WindowClass,
};

static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Snapshot of the root EWMH properties these tests intentionally overwrite.
struct RootSnapshot {
    client_list: Option<Vec<u32>>,
    names: Option<Vec<u8>>,
    current: Option<Vec<u32>>,
    active: Option<Vec<u32>>,
}

struct RootStateGuard {
    x11: X11,
    snapshot: RootSnapshot,
}

impl RootStateGuard {
    fn new(display: &str) -> Self {
        let x11 = connect(display);
        let snapshot = RootSnapshot {
            client_list: x11
                .get_property_u32_optional(
                    x11.root,
                    x11.atoms.net_client_list,
                    AtomEnum::WINDOW.into(),
                )
                .unwrap_or(None),
            names: optional_bytes(&x11, x11.atoms.net_desktop_names, x11.atoms.utf8_string),
            current: x11
                .get_property_u32_optional(
                    x11.root,
                    x11.atoms.net_current_desktop,
                    AtomEnum::CARDINAL.into(),
                )
                .unwrap_or(None),
            active: x11
                .get_property_u32_optional(
                    x11.root,
                    x11.atoms.net_active_window,
                    AtomEnum::WINDOW.into(),
                )
                .unwrap_or(None),
        };
        Self { x11, snapshot }
    }
}

impl Drop for RootStateGuard {
    fn drop(&mut self) {
        // Never restore ids that died while the test ran (other X test
        // binaries may have created and closed windows in the meantime).
        if let Some(client_list) = &self.snapshot.client_list {
            let live: Vec<u32> = client_list
                .iter()
                .copied()
                .filter(|window| window_exists(&self.x11, *window))
                .collect();
            let _ = self.x11.set_property_u32(
                self.x11.root,
                self.x11.atoms.net_client_list,
                AtomEnum::WINDOW.into(),
                &live,
            );
        } else {
            let _ = self
                .x11
                .delete_property(self.x11.root, self.x11.atoms.net_client_list);
        }
        restore_bytes(
            &self.x11,
            self.x11.atoms.net_desktop_names,
            self.x11.atoms.utf8_string,
            &self.snapshot.names,
        );
        restore_u32(
            &self.x11,
            self.x11.atoms.net_current_desktop,
            AtomEnum::CARDINAL.into(),
            &self.snapshot.current,
        );
        restore_u32(
            &self.x11,
            self.x11.atoms.net_active_window,
            AtomEnum::WINDOW.into(),
            &self.snapshot.active,
        );
        let _ = self.x11.sync();
    }
}

fn optional_bytes(
    x11: &X11,
    atom: x11rb::protocol::xproto::Atom,
    ty: x11rb::protocol::xproto::Atom,
) -> Option<Vec<u8>> {
    let reply = x11
        .conn
        .get_property(false, x11.root, atom, ty, 0, 0x1fff_ffff)
        .ok()?
        .reply()
        .ok()?;
    (reply.type_ != 0).then_some(reply.value)
}

fn window_exists(x11: &X11, window: Window) -> bool {
    x11.conn
        .get_window_attributes(window)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .is_some()
}

fn restore_u32(
    x11: &X11,
    atom: x11rb::protocol::xproto::Atom,
    ty: x11rb::protocol::xproto::Atom,
    value: &Option<Vec<u32>>,
) {
    match value {
        Some(values) => {
            let _ = x11.set_property_u32(x11.root, atom, ty, values);
        }
        None => {
            let _ = x11.delete_property(x11.root, atom);
        }
    }
}

fn restore_bytes(
    x11: &X11,
    atom: x11rb::protocol::xproto::Atom,
    ty: x11rb::protocol::xproto::Atom,
    value: &Option<Vec<u8>>,
) {
    match value {
        Some(values) => {
            let _ = x11.set_property_bytes(x11.root, atom, ty, values);
        }
        None => {
            let _ = x11.delete_property(x11.root, atom);
        }
    }
}

struct TestGuard {
    _root: RootStateGuard,
    _lock: MutexGuard<'static, ()>,
}

fn test_lock() -> TestGuard {
    let lock = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let display = test_display().expect("test_lock called without a test display");
    TestGuard {
        _root: RootStateGuard::new(&display),
        _lock: lock,
    }
}

fn test_display() -> Option<String> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping task tracking test: refusing display {display:?}");
        return None;
    }
    Some(display)
}

fn connect(display: &str) -> X11 {
    let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
    match X11::connect_to_display(display) {
        Ok(x11) => x11,
        Err(error) if explicit => panic!("TINT2_TEST_DISPLAY={display} failed: {error}"),
        Err(error) => panic!("cannot connect to {display}: {error}"),
    }
}

fn lab_monitors(x11: &X11) -> Vec<Monitor> {
    match get_monitors(x11) {
        Ok(monitors) if !monitors.is_empty() => monitors,
        _ => vec![Monitor::new(
            0,
            0,
            i32::from(x11.screen_width),
            i32::from(x11.screen_height),
            true,
        )],
    }
}

fn default_model(x11: &X11, panel_monitors: Vec<usize>) -> TaskModel {
    TaskModel::new(
        read_desktops(x11),
        lab_monitors(x11),
        panel_monitors,
        Vec::new(),
        32,
    )
}

fn refresh_until(
    model: &mut TaskModel,
    x11: &X11,
    mut predicate: impl FnMut(&TaskModel) -> bool,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        model.refresh(x11);
        if predicate(model) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_client(x11: &X11, win: Window) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let list = x11
            .get_property_u32(x11.root, x11.atoms.net_client_list, AtomEnum::WINDOW.into())
            .unwrap_or_default();
        if list.contains(&win) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "fixture window 0x{win:x} never entered _NET_CLIENT_LIST"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_client_gone(x11: &X11, win: Window) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let list = x11
            .get_property_u32(x11.root, x11.atoms.net_client_list, AtomEnum::WINDOW.into())
            .unwrap_or_default();
        if !list.contains(&win) {
            return;
        }
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Fixture {
    child: Child,
    window: Window,
}

struct Fixtures {
    display: String,
    items: Vec<Fixture>,
}

impl Fixtures {
    fn new(display: &str) -> Self {
        Self {
            display: display.to_string(),
            items: Vec::new(),
        }
    }

    fn spawn(&mut self, args: &[&str]) -> Window {
        let mut child = Command::new(env!("CARGO_BIN_EXE_xclient"))
            .env("DISPLAY", &self.display)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start xclient fixture");
        let stdout = child.stdout.take().expect("xclient stdout");
        let mut line = String::new();
        std::io::BufReader::new(stdout)
            .read_line(&mut line)
            .expect("read xclient window id");
        let window: Window = line
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("invalid xclient window id line: {line:?}"));
        self.items.push(Fixture { child, window });
        window
    }

    fn kill(&mut self, window: Window) {
        if let Some(index) = self.items.iter().position(|item| item.window == window) {
            let mut item = self.items.remove(index);
            let _ = item.child.kill();
            let _ = item.child.wait();
        }
    }

    fn windows(&self) -> Vec<Window> {
        self.items.iter().map(|item| item.window).collect()
    }
}

impl Drop for Fixtures {
    fn drop(&mut self) {
        for item in &mut self.items {
            let _ = item.child.kill();
            let _ = item.child.wait();
        }
        let windows = self.windows();
        if windows.is_empty() {
            return;
        }
        if let Ok(x11) = X11::connect_to_display(&self.display) {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let list = x11
                    .get_property_u32(x11.root, x11.atoms.net_client_list, AtomEnum::WINDOW.into())
                    .unwrap_or_default();
                if windows.iter().all(|window| !list.contains(window)) {
                    let _ = x11.set_property_u32(
                        x11.root,
                        x11.atoms.net_active_window,
                        AtomEnum::WINDOW.into(),
                        &[0],
                    );
                    let _ = x11.flush();
                    return;
                }
                if Instant::now() >= deadline {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn clear_active_window(x11: &X11) {
    x11.set_property_u32(
        x11.root,
        x11.atoms.net_active_window,
        AtomEnum::WINDOW.into(),
        &[0],
    )
    .expect("clear _NET_ACTIVE_WINDOW");
    x11.sync().expect("flush cleared _NET_ACTIVE_WINDOW");
}

fn set_active_window(x11: &X11, win: Window) {
    x11.set_property_u32(
        x11.root,
        x11.atoms.net_active_window,
        AtomEnum::WINDOW.into(),
        &[win],
    )
    .expect("set _NET_ACTIVE_WINDOW");
    x11.sync().expect("flush _NET_ACTIVE_WINDOW");
}

/// Creates an override-redirect window, so Openbox does not manage or reorder
/// it, and gives it a title/class for the model.
fn create_raw_window(x11: &X11, title: &str, class: &str) -> Window {
    let window = x11.conn.generate_id().expect("generate raw window id");
    let aux = CreateWindowAux::new()
        .override_redirect(1)
        .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE);
    x11.conn
        .create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            x11.root,
            0,
            0,
            80,
            60,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &aux,
        )
        .expect("create raw window");
    x11.set_property_bytes(
        window,
        x11.atoms.wm_name,
        AtomEnum::STRING.into(),
        title.as_bytes(),
    )
    .expect("set raw WM_NAME");
    x11.set_property_bytes(
        window,
        x11.atoms.net_wm_name,
        x11.atoms.utf8_string,
        title.as_bytes(),
    )
    .expect("set raw _NET_WM_NAME");
    let mut class_values = Vec::with_capacity(class.len() * 2 + 2);
    class_values.extend_from_slice(class.as_bytes());
    class_values.push(0);
    class_values.extend_from_slice(class.as_bytes());
    class_values.push(0);
    x11.set_property_bytes(
        window,
        x11.atoms.wm_class,
        AtomEnum::STRING.into(),
        &class_values,
    )
    .expect("set raw WM_CLASS");
    x11.conn.map_window(window).expect("map raw window");
    x11.sync().expect("flush raw window");
    window
}

fn destroy_raw_window(x11: &X11, window: Window) {
    let _ = x11.conn.destroy_window(window);
    let _ = x11.sync();
}

fn move_window(x11: &X11, window: Window, x: i32, y: i32) {
    let atom = x11
        .conn
        .intern_atom(false, b"_NET_MOVERESIZE_WINDOW")
        .expect("intern _NET_MOVERESIZE_WINDOW")
        .reply()
        .expect("_NET_MOVERESIZE_WINDOW reply")
        .atom;
    // Source indication 2 (pager) plus the x/y flags; leave size unchanged.
    let flags = (2 << 12) | (1 << 8) | (1 << 9);
    x11.send_client_message(window, atom, [flags, x as u32, y as u32, 0, 0])
        .expect("send _NET_MOVERESIZE_WINDOW");
    x11.flush().expect("flush move");
}

fn wait_for_x_at_least(x11: &X11, window: Window, minimum: i32) -> Rect {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(rect) = get_window_coordinates(x11, window)
            && rect.x >= minimum
        {
            return rect;
        }
        assert!(
            Instant::now() < deadline,
            "window 0x{window:x} never moved to x >= {minimum}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn task_for_title<'a>(
    model: &'a TaskModel,
    title: &str,
) -> Option<&'a tint2_app::task_model::Task> {
    model.task_by_title(title)
}

fn client_order_of(x11: &X11, wanted: &[Window]) -> Vec<Window> {
    x11.get_property_u32(x11.root, x11.atoms.net_client_list, AtomEnum::WINDOW.into())
        .unwrap_or_default()
        .into_iter()
        .filter(|window| wanted.contains(window))
        .collect()
}

#[test]
fn tracks_client_list_titles_desktops_and_application() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let alpha = fixtures.spawn(&[
        "--title",
        "Alpha",
        "--class",
        "alpha",
        "--geometry",
        "200x100+40+40",
    ]);
    let beta = fixtures.spawn(&[
        "--title",
        "Beta",
        "--class",
        "beta",
        "--desktop",
        "1",
        "--geometry",
        "200x100+300+40",
    ]);
    wait_for_client(&x11, alpha);
    wait_for_client(&x11, beta);

    let mut model = default_model(&x11, vec![0]);
    assert!(
        refresh_until(&mut model, &x11, |model| {
            task_for_title(model, "Alpha").is_some() && task_for_title(model, "Beta").is_some()
        }),
        "model did not pick up Alpha and Beta"
    );

    let alpha_task = task_for_title(&model, "Alpha").expect("Alpha task");
    assert_eq!(alpha_task.win, alpha);
    assert_eq!(alpha_task.desktop, 0);
    assert_eq!(alpha_task.application, "alpha");
    assert_eq!(alpha_task.taskbar_desktop, 0);

    let beta_task = task_for_title(&model, "Beta").expect("Beta task");
    assert_eq!(beta_task.win, beta);
    assert_eq!(beta_task.desktop, 1);
    assert_eq!(beta_task.application, "beta");
    assert_eq!(beta_task.taskbar_desktop, 1);
    assert_eq!(beta_task.monitor, 0);

    // One instance per non-sticky window.
    assert_eq!(model.tasks_for_window(alpha).len(), 1);
    assert_eq!(model.tasks_for_window(beta).len(), 1);
}

#[test]
fn sticky_window_creates_one_task_per_desktop() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let sticky = fixtures.spawn(&[
        "--title",
        "Sticky",
        "--class",
        "sticky",
        "--sticky",
        "--icon",
        "--geometry",
        "160x100+20+20",
    ]);
    wait_for_client(&x11, sticky);

    let mut model = default_model(&x11, vec![0]);
    let desktops = model.num_desktops();
    assert!(desktops >= 2, "lab must have at least two desktops");
    assert!(
        refresh_until(&mut model, &x11, |model| {
            !model.tasks_by_title("Sticky").is_empty()
        }),
        "sticky window was not tracked"
    );

    let tasks = model.tasks_by_title("Sticky");
    assert_eq!(tasks.len(), desktops);
    assert!(tasks.iter().all(|task| task.win == sticky));
    assert!(tasks.iter().all(|task| task.desktop == ALL_DESKTOPS));
    let mut taskbars: Vec<usize> = tasks.iter().map(|task| task.taskbar_desktop).collect();
    taskbars.sort_unstable();
    assert_eq!(taskbars, (0..desktops).collect::<Vec<_>>());
    let first_icon = tasks[0].icon.as_ref().expect("sticky icon");
    assert!(
        tasks.iter().all(|task| {
            task.icon
                .as_ref()
                .is_some_and(|icon| std::sync::Arc::ptr_eq(first_icon, icon))
        }),
        "sticky instances must share one Arc icon"
    );

    let runtime = TaskbarRuntime::new(model);
    for desktop in 0..desktops {
        assert!(
            !runtime.taskbar(0, desktop).is_empty(),
            "sticky task missing from taskbar {desktop}"
        );
    }
}

#[test]
fn skip_taskbar_and_excluded_window_types_are_filtered() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let control = fixtures.spawn(&["--title", "Control", "--class", "control"]);
    let skip = fixtures.spawn(&["--title", "Skip", "--class", "skip", "--skip-taskbar"]);
    let mut excluded = Vec::new();
    for (title, kind) in [
        ("DockWindow", "dock"),
        ("DesktopWindow", "desktop"),
        ("ToolbarWindow", "toolbar"),
        ("MenuWindow", "menu"),
        ("SplashWindow", "splash"),
    ] {
        excluded.push((
            title,
            fixtures.spawn(&["--title", title, "--class", kind, "--type", kind]),
        ));
    }
    wait_for_client(&x11, control);
    wait_for_client(&x11, skip);
    for (_, window) in &excluded {
        wait_for_client(&x11, *window);
    }

    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        task_for_title(model, "Control").is_some()
    }));
    assert!(task_for_title(&model, "Control").is_some());
    assert!(task_for_title(&model, "Skip").is_none());
    for (title, _) in excluded {
        assert!(
            task_for_title(&model, title).is_none(),
            "{title} must be excluded by _NET_WM_WINDOW_TYPE"
        );
    }
}

#[test]
fn urgent_and_iconified_states_are_reported() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let urgent = fixtures.spawn(&["--title", "UrgentWin", "--class", "urgent", "--urgent"]);
    let iconified = fixtures.spawn(&[
        "--title",
        "IconifiedWin",
        "--class",
        "iconified",
        "--iconified",
    ]);
    wait_for_client(&x11, urgent);
    wait_for_client(&x11, iconified);
    clear_active_window(&x11);

    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        task_for_title(model, "UrgentWin").is_some()
            && task_for_title(model, "IconifiedWin").is_some()
    }));
    // Openbox may re-publish _NET_ACTIVE_WINDOW for the focused fixture. Test
    // the non-active state classification directly, then the active override.
    model.active = None;
    let _ = model.task_update_state(&x11, urgent);
    let _ = model.task_update_state(&x11, iconified);
    assert_eq!(
        task_for_title(&model, "UrgentWin").unwrap().state,
        TaskState::Urgent
    );
    assert_eq!(
        task_for_title(&model, "IconifiedWin").unwrap().state,
        TaskState::Iconified
    );

    // Active resolution wins over urgency.
    set_active_window(&x11, urgent);
    model.reset_active_task(&x11);
    assert_eq!(model.active.map(|id| model.tasks[id].win), Some(urgent));
    assert_eq!(
        task_for_title(&model, "UrgentWin").unwrap().state,
        TaskState::Active
    );

    // Active wins over iconified too, like C's reset_active_task.
    set_active_window(&x11, iconified);
    model.reset_active_task(&x11);
    assert_eq!(
        task_for_title(&model, "IconifiedWin").unwrap().state,
        TaskState::Active
    );
    // A WM_STATE iconify notification downgrades even the active window, as
    // in C's main.c WM_STATE branch.
    assert!(model.task_update_wm_state(&x11, iconified));
    assert_eq!(
        task_for_title(&model, "IconifiedWin").unwrap().state,
        TaskState::Iconified
    );
    let previous_activation = task_for_title(&model, "IconifiedWin")
        .unwrap()
        .last_activation
        .expect("previous activation");
    // The same _NET_ACTIVE_WINDOW must reapply Active after WM_STATE
    // iconified the window.
    set_active_window(&x11, iconified);
    assert!(model.reset_active_task(&x11));
    let task = task_for_title(&model, "IconifiedWin").unwrap();
    assert_eq!(task.state, TaskState::Active);
    assert!(task.last_activation.expect("restored activation") > previous_activation);
    clear_active_window(&x11);
}

#[test]
fn transient_child_is_filtered_and_active_child_resolves_its_ancestor() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let parent = fixtures.spawn(&["--title", "TransientParent", "--class", "parent"]);
    wait_for_client(&x11, parent);
    let child = fixtures.spawn(&[
        "--title",
        "TransientChild",
        "--class",
        "child",
        "--transient-for",
        &parent.to_string(),
        "--urgent",
    ]);
    wait_for_client(&x11, child);
    let skip_child = fixtures.spawn(&[
        "--title",
        "SkipTransientChild",
        "--class",
        "skipchild",
        "--transient-for",
        &parent.to_string(),
        "--skip-taskbar",
    ]);
    wait_for_client(&x11, skip_child);

    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        task_for_title(model, "TransientParent").is_some()
    }));
    assert!(task_for_title(&model, "TransientChild").is_none());
    assert!(task_for_title(&model, "SkipTransientChild").is_none());

    // A non-skip transient child with a non-empty state list is filtered by
    // the ancestor rule (C's window_is_hidden quirk included); a transient
    // active window without a task resolves to the ancestor's task.
    set_active_window(&x11, skip_child);
    model.reset_active_task(&x11);
    assert_eq!(
        model.active.map(|id| model.tasks[id].win),
        Some(parent),
        "active transient child must resolve to its ancestor task"
    );
    assert_eq!(
        task_for_title(&model, "TransientParent").unwrap().state,
        TaskState::Active
    );
    clear_active_window(&x11);
}

#[test]
fn viewport_desktop_uses_right_edge_tie_preference() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&[
        "--title",
        "ViewportWin",
        "--class",
        "viewport",
        "--geometry",
        "80x60+100+100",
    ]);
    wait_for_client(&x11, window);
    let rect = get_window_coordinates(&x11, window).expect("viewport window coordinates");

    // Synthetic viewports whose boundary is at absolute x = 1920 once the
    // current viewport origin is added to the client x. Both rectangles
    // contain the point; C's quirk prefers the right/bottom viewport.
    let boundary = 1920;
    let current_viewport_x = boundary - rect.x;
    let desktops = Desktops {
        count: 2,
        current: 0,
        names: vec!["1".to_string(), "2".to_string()],
        viewports: Some(vec![
            Viewport {
                x: current_viewport_x,
                y: 0,
                width: 1920,
                height: 1080,
            },
            Viewport {
                x: boundary,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ]),
    };
    let mut model = TaskModel::new(desktops, lab_monitors(&x11), vec![0], Vec::new(), 32);
    assert!(refresh_until(&mut model, &x11, |model| {
        task_for_title(model, "ViewportWin").is_some()
    }));
    let task = task_for_title(&model, "ViewportWin").unwrap();
    assert_eq!(rect.x + current_viewport_x, boundary);
    assert_eq!(task.desktop, 1);
    assert_eq!(task.taskbar_desktop, 1);
}

#[test]
fn monitor_assignment_follows_panel_monitors() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let left = fixtures.spawn(&[
        "--title",
        "LeftWindow",
        "--class",
        "left",
        "--geometry",
        "120x120+100+100",
    ]);
    let right = fixtures.spawn(&[
        "--title",
        "RightWindow",
        "--class",
        "right",
        "--geometry",
        "120x120+900+100",
    ]);
    wait_for_client(&x11, left);
    wait_for_client(&x11, right);

    let width = i32::from(x11.screen_width);
    let height = i32::from(x11.screen_height);
    let monitors = vec![
        Monitor::new(0, 0, width / 2, height, true),
        Monitor::new(width / 2, 0, width / 2, height, false),
    ];
    let desktops = read_desktops(&x11);
    let mut two_panels = TaskModel::new(
        desktops.clone(),
        monitors.clone(),
        vec![0, 1],
        Vec::new(),
        32,
    );
    assert!(refresh_until(&mut two_panels, &x11, |model| {
        task_for_title(model, "LeftWindow").is_some()
            && task_for_title(model, "RightWindow").is_some()
    }));
    assert_eq!(
        task_for_title(&two_panels, "LeftWindow").unwrap().monitor,
        0
    );
    assert_eq!(
        task_for_title(&two_panels, "RightWindow").unwrap().monitor,
        1
    );
    assert_eq!(
        task_for_title(&two_panels, "LeftWindow")
            .unwrap()
            .window_monitor,
        0
    );
    assert_eq!(
        task_for_title(&two_panels, "RightWindow")
            .unwrap()
            .window_monitor,
        1
    );

    // C only consults monitors when more than one panel exists.
    let mut one_panel = TaskModel::new(desktops, monitors.clone(), vec![0], Vec::new(), 32);
    assert!(refresh_until(&mut one_panel, &x11, |model| {
        task_for_title(model, "LeftWindow").is_some()
            && task_for_title(model, "RightWindow").is_some()
    }));
    assert_eq!(task_for_title(&one_panel, "LeftWindow").unwrap().monitor, 0);
    assert_eq!(
        task_for_title(&one_panel, "RightWindow").unwrap().monitor,
        0
    );

    // Pure boundary/fallback behavior.
    let rect = Rect {
        x: width / 2,
        y: 10,
        width: 10,
        height: 10,
    };
    assert_eq!(
        tint2_app::task_model::assign_panel_monitor(&rect, &monitors, &[0, 1]),
        1
    );
    assert_eq!(
        tint2_app::task_model::assign_panel_monitor(&rect, &monitors, &[0]),
        0
    );
}

#[test]
fn icon_selection_prefers_exact_width_then_widest_and_decodes_wm_hints() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let icon = fixtures.spawn(&["--title", "IconWindow", "--class", "icon", "--icon"]);
    let pixmap = fixtures.spawn(&[
        "--title",
        "PixmapWindow",
        "--class",
        "pixmap",
        "--icon-pixmap",
    ]);
    let both = fixtures.spawn(&[
        "--title",
        "BothWindow",
        "--class",
        "both",
        "--icon",
        "--icon-pixmap",
    ]);
    let masked = fixtures.spawn(&[
        "--title",
        "MaskedWindow",
        "--class",
        "masked",
        "--icon-pixmap",
        "--icon-mask",
    ]);
    for window in [icon, pixmap, both, masked] {
        wait_for_client(&x11, window);
    }

    let desktops = read_desktops(&x11);
    let monitors = lab_monitors(&x11);
    let mut exact = TaskModel::new(desktops.clone(), monitors.clone(), vec![0], Vec::new(), 32);
    assert!(refresh_until(&mut exact, &x11, |model| {
        task_for_title(model, "IconWindow").is_some()
            && task_for_title(model, "PixmapWindow").is_some()
            && task_for_title(model, "BothWindow").is_some()
            && task_for_title(model, "MaskedWindow").is_some()
    }));
    let icon_task = task_for_title(&exact, "IconWindow").unwrap();
    assert_eq!(icon_task.icon_sizes, vec![(16, 16), (32, 32), (48, 48)]);
    let image = icon_task.icon.as_ref().expect("32x32 _NET_WM_ICON");
    assert_eq!((image.width, image.height), (32, 32));
    assert_eq!(image.pixel(0, 0), (0, 255, 0, 255));
    assert!(icon_task.mean_color.rgb[1] > 0.99);
    assert!(icon_task.mean_color.rgb[0] < 0.01);

    // A requested size with no exact record falls back to the widest icon.
    let mut widest = TaskModel::new(desktops.clone(), monitors.clone(), vec![0], Vec::new(), 24);
    assert!(refresh_until(&mut widest, &x11, |model| {
        task_for_title(model, "IconWindow").is_some()
    }));
    let image = task_for_title(&widest, "IconWindow")
        .unwrap()
        .icon
        .as_ref()
        .expect("widest _NET_WM_ICON");
    assert_eq!((image.width, image.height), (48, 48));
    assert_eq!(image.pixel(0, 0), (0, 0, 255, 255));

    // WM_HINTS.icon_pixmap is the fallback when _NET_WM_ICON is absent.
    let pixmap_task = task_for_title(&exact, "PixmapWindow").unwrap();
    assert_eq!(pixmap_task.icon_sizes, vec![(8, 8)]);
    let image = pixmap_task.icon.as_ref().expect("WM_HINTS icon");
    assert_eq!((image.width, image.height), (8, 8));
    let mean = pixmap_task.mean_color;
    assert!(
        mean.rgb.iter().all(|channel| *channel > 0.9),
        "unexpected WM_HINTS mean color: {:?}",
        mean
    );

    // _NET_WM_ICON wins over WM_HINTS when both exist.
    let both_task = task_for_title(&exact, "BothWindow").unwrap();
    let image = both_task.icon.as_ref().expect("both icons");
    assert_eq!((image.width, image.height), (32, 32));
    assert_eq!(both_task.icon_sizes, vec![(16, 16), (32, 32), (48, 48)]);

    // WM_HINTS.icon_mask is applied as alpha: only the mask's leftmost top
    // pixel remains visible in the 8x8 white pixmap.
    let masked_task = task_for_title(&exact, "MaskedWindow").unwrap();
    let image = masked_task.icon.as_ref().expect("masked WM_HINTS icon");
    assert_eq!((image.width, image.height), (8, 8));
    assert_eq!(image.pixel(0, 0), (255, 255, 255, 255));
    assert_eq!(image.pixel(1, 0).3, 0, "mask bit 1 must clear alpha");
    assert_eq!(image.pixel(4, 4).3, 0, "unset mask bit must clear alpha");
}

#[test]
fn task_order_is_preserved_and_saved_order_is_restored() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let windows = [
        fixtures.spawn(&["--title", "OrderA", "--class", "ordera"]),
        fixtures.spawn(&["--title", "OrderB", "--class", "orderb"]),
        fixtures.spawn(&["--title", "OrderC", "--class", "orderc"]),
    ];
    for window in windows {
        wait_for_client(&x11, window);
    }

    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        ["OrderA", "OrderB", "OrderC"]
            .iter()
            .all(|title| task_for_title(model, title).is_some())
    }));
    let order_of = |model: &TaskModel| -> Vec<Window> {
        model
            .tasks
            .iter()
            .filter(|task| windows.contains(&task.win))
            .map(|task| task.win)
            .collect()
    };
    // The model must preserve _NET_CLIENT_LIST order; the window manager may
    // order independent fixture processes differently from spawn order.
    let initial_order = client_order_of(&x11, &windows);
    assert_eq!(order_of(&model), initial_order);

    let mut runtime = TaskbarRuntime::new(model);
    let listed: Vec<Window> = runtime
        .taskbar(0, 0)
        .iter()
        .filter_map(|id| runtime.model.tasks.get(*id))
        .filter(|task| windows.contains(&task.win))
        .map(|task| task.win)
        .collect();
    assert_eq!(listed, initial_order);

    // A new window goes to the end of the taskbar.
    let extra = fixtures.spawn(&["--title", "OrderD", "--class", "orderd"]);
    wait_for_client(&x11, extra);
    assert!(refresh_until(&mut runtime.model, &x11, |model| {
        task_for_title(model, "OrderD").is_some()
    }));
    runtime.regroup();
    let mut expected = initial_order.clone();
    expected.push(extra);
    let listed: Vec<Window> = runtime
        .taskbar(0, 0)
        .iter()
        .filter_map(|id| runtime.model.tasks.get(*id))
        .filter(|task| expected.contains(&task.win))
        .map(|task| task.win)
        .collect();
    assert_eq!(listed, expected);

    // Removing a window keeps the relative order of the rest.
    fixtures.kill(windows[1]);
    wait_for_client_gone(&x11, windows[1]);
    assert!(refresh_until(&mut runtime.model, &x11, |model| {
        task_for_title(model, "OrderB").is_none()
    }));
    runtime.regroup();
    let mut expected = initial_order;
    expected.retain(|window| *window != windows[1]);
    expected.push(extra);
    let listed: Vec<Window> = runtime
        .taskbar(0, 0)
        .iter()
        .filter_map(|id| runtime.model.tasks.get(*id))
        .filter(|task| expected.contains(&task.win))
        .map(|task| task.win)
        .collect();
    assert_eq!(listed, expected);

    // Save on reload, drop every task, restore in saved order.
    runtime.reload(&x11);
    let listed: Vec<Window> = runtime
        .taskbar(0, 0)
        .iter()
        .filter_map(|id| runtime.model.tasks.get(*id))
        .filter(|task| expected.contains(&task.win))
        .map(|task| task.win)
        .collect();
    assert_eq!(listed, expected);
}

#[test]
fn removed_skip_task_keeps_events_and_readds() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&["--title", "Cleanup", "--class", "cleanup"]);
    wait_for_client(&x11, window);

    let mut runtime = TaskbarRuntime::new(default_model(&x11, vec![0]));
    runtime.handle_root_property(&x11, x11.atoms.net_client_list);
    assert!(runtime.model.get_task(window).is_some());
    let attributes = x11
        .conn
        .get_window_attributes(window)
        .expect("query fixture attributes")
        .reply()
        .expect("fixture attributes reply");
    let mask = u32::from(attributes.your_event_mask);
    assert_ne!(
        mask & u32::from(EventMask::PROPERTY_CHANGE),
        0,
        "task window must select PropertyChange"
    );
    assert_ne!(
        mask & u32::from(EventMask::STRUCTURE_NOTIFY),
        0,
        "task window must select StructureNotify"
    );

    // Setting skip-taskbar removes the task but keeps the selection so
    // clearing the state can re-add it without another client-list change.
    x11.set_property_u32(
        window,
        x11.atoms.net_wm_state,
        AtomEnum::ATOM.into(),
        &[x11.atoms.net_wm_state_skip_taskbar],
    )
    .expect("set skip-taskbar");
    x11.sync().expect("flush skip-taskbar");
    let change = runtime.handle_window_property(&x11, window, x11.atoms.net_wm_state);
    assert!(change.list);
    assert!(runtime.model.get_task(window).is_none());
    let attributes = x11
        .conn
        .get_window_attributes(window)
        .expect("query fixture attributes after skip")
        .reply()
        .expect("fixture attributes reply after skip");
    let mask = u32::from(attributes.your_event_mask);
    assert_ne!(
        mask & u32::from(EventMask::PROPERTY_CHANGE),
        0,
        "a removed window still in the client list must keep PropertyChange"
    );
    assert_ne!(
        mask & u32::from(EventMask::STRUCTURE_NOTIFY),
        0,
        "a removed window still in the client list must keep StructureNotify"
    );

    x11.delete_property(window, x11.atoms.net_wm_state)
        .expect("clear skip-taskbar");
    x11.sync().expect("flush cleared skip-taskbar");
    let change = runtime.handle_window_property(&x11, window, x11.atoms.net_wm_state);
    assert!(change.list);
    assert!(runtime.model.get_task(window).is_some());

    // A window that really leaves _NET_CLIENT_LIST is untracked and its
    // selection is dropped.
    x11.set_property_u32(
        x11.root,
        x11.atoms.net_client_list,
        AtomEnum::WINDOW.into(),
        &[],
    )
    .expect("empty client list");
    x11.sync().expect("flush empty client list");
    let change = runtime.handle_root_property(&x11, x11.atoms.net_client_list);
    assert!(change.list);
    assert!(runtime.model.get_task(window).is_none());
    let attributes = x11
        .conn
        .get_window_attributes(window)
        .expect("query fixture attributes after stale remove")
        .reply()
        .expect("fixture attributes reply after stale remove");
    assert_eq!(u32::from(attributes.your_event_mask), 0);
}

#[test]
fn title_and_application_fall_back_to_untitled() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&["--title", "", "--geometry", "180x90+50+50"]);
    wait_for_client(&x11, window);

    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        model.get_task(window).is_some()
    }));
    assert_eq!(model.get_task(window).unwrap().application, "Untitled");

    // Openbox publishes "Unnamed Window" as _NET_WM_VISIBLE_NAME at manage
    // time. Clear all three title properties and run the title update path to
    // exercise C's "Untitled" fallback.
    x11.delete_property(window, x11.atoms.net_wm_visible_name)
        .expect("delete visible name");
    x11.delete_property(window, x11.atoms.net_wm_name)
        .expect("delete net name");
    x11.delete_property(window, x11.atoms.wm_name)
        .expect("delete wm name");
    x11.sync().expect("flush deleted titles");
    assert!(model.task_update_title(&x11, window));
    assert_eq!(model.get_task(window).unwrap().title, "Untitled");

    // Property updates use _NET_WM_VISIBLE_NAME, then _NET_WM_NAME, then
    // WM_NAME, and drop back to the "Untitled" fallback when all are empty.
    x11.set_property_bytes(
        window,
        x11.atoms.net_wm_name,
        x11.atoms.utf8_string,
        b"LateTitle",
    )
    .expect("set late title");
    assert!(model.task_update_title(&x11, window));
    assert_eq!(model.get_task(window).unwrap().title, "LateTitle");
    assert!(!model.task_update_title(&x11, window));

    x11.set_property_bytes(
        window,
        x11.atoms.net_wm_visible_name,
        x11.atoms.utf8_string,
        b"",
    )
    .expect("empty visible name");
    x11.set_property_bytes(window, x11.atoms.net_wm_name, x11.atoms.utf8_string, b"")
        .expect("empty net name");
    x11.set_property_bytes(window, x11.atoms.wm_name, AtomEnum::STRING.into(), b"")
        .expect("empty wm name");
    assert!(model.task_update_title(&x11, window));
    assert_eq!(model.get_task(window).unwrap().title, "Untitled");
}

#[test]
fn icon_geometry_is_written_and_deleted() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&["--title", "Geometry", "--class", "geometry"]);
    let second = fixtures.spawn(&["--title", "Geometry2", "--class", "geometry2"]);
    wait_for_client(&x11, window);
    wait_for_client(&x11, second);

    let placement = tint2_x11::PanelPlacement {
        x: 100,
        y: 50,
        width: 800,
        height: 40,
        margin_x: 0,
        margin_y: 0,
        hidden_width: 800,
        hidden_height: 40,
        position: PanelPosition::TOP | PanelPosition::CENTER,
        horizontal: true,
        autohide: false,
        pivot_struts: false,
        monitor: 0,
    };
    let area = Rect {
        x: 10,
        y: 5,
        width: 80,
        height: 30,
    };
    assert_eq!(icon_geometry_value(&placement, &area), [110, 55, 80, 30]);

    let second_area = Rect {
        x: 95,
        y: 5,
        width: 80,
        height: 30,
    };
    let mut runtime = TaskbarRuntime::new(default_model(&x11, vec![0]));
    let visible = [
        TaskAreaGeometry {
            window,
            area,
            visible: true,
        },
        TaskAreaGeometry {
            window: second,
            area: second_area,
            visible: true,
        },
    ];
    let change = runtime
        .update_icon_geometry(&x11, &placement, &visible)
        .expect("set icon geometry");
    assert!(change.geometry);
    x11.sync().expect("flush icon geometry");
    let value = x11
        .get_property_u32(
            window,
            x11.atoms.net_wm_icon_geometry,
            AtomEnum::CARDINAL.into(),
        )
        .expect("read icon geometry");
    assert_eq!(value, vec![110, 55, 80, 30]);
    let second_value = x11
        .get_property_u32(
            second,
            x11.atoms.net_wm_icon_geometry,
            AtomEnum::CARDINAL.into(),
        )
        .expect("read second icon geometry");
    assert_eq!(second_value, vec![195, 55, 80, 30]);

    // Repeating the same geometry is a no-op (cache).
    let change = runtime
        .update_icon_geometry(&x11, &placement, &visible)
        .expect("repeat icon geometry");
    assert!(!change.geometry);

    let hidden = [
        TaskAreaGeometry {
            window,
            area,
            visible: false,
        },
        TaskAreaGeometry {
            window: second,
            area: second_area,
            visible: false,
        },
    ];
    let change = runtime
        .update_icon_geometry(&x11, &placement, &hidden)
        .expect("delete icon geometry");
    assert!(change.geometry);
    x11.sync().expect("flush icon geometry delete");
    for window in [window, second] {
        let value = x11
            .get_property_u32(
                window,
                x11.atoms.net_wm_icon_geometry,
                AtomEnum::CARDINAL.into(),
            )
            .expect("read deleted icon geometry");
        assert!(value.is_empty());
    }

    // A destroyed window is skipped instead of generating BadWindow errors.
    fixtures.kill(second);
    wait_for_client_gone(&x11, second);
    let change = runtime
        .update_icon_geometry(
            &x11,
            &placement,
            &[TaskAreaGeometry {
                window: second,
                area: second_area,
                visible: true,
            }],
        )
        .expect("destroyed window is skipped");
    assert!(!change.geometry);
}

#[test]
fn taskbar_icon_geometry_lifecycle_follows_visible_taskbars() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&["--title", "IconLifecycle", "--class", "iconlife"]);
    wait_for_client(&x11, window);
    let _ = x11.delete_property(window, x11.atoms.net_wm_icon_geometry);
    x11.sync().expect("clear icon geometry");

    let placement = tint2_x11::PanelPlacement {
        x: 20,
        y: 10,
        width: 500,
        height: 30,
        margin_x: 0,
        margin_y: 0,
        hidden_width: 500,
        hidden_height: 30,
        position: PanelPosition::TOP | PanelPosition::LEFT,
        horizontal: true,
        autohide: false,
        pivot_struts: false,
        monitor: 0,
    };
    let mut tree = tint2_ui::area::AreaTree::default();
    let root = tree.add(tint2_ui::area::Area {
        width: 500,
        height: 30,
        on_screen: true,
        ..tint2_ui::area::Area::new("Panel")
    });
    let taskbar = tree.add_child(
        root,
        tint2_ui::area::Area {
            kind: tint2_ui::kind::AreaKind::Taskbar { desktop: 0 },
            on_screen: true,
            ..tint2_ui::area::Area::new("Taskbar 0")
        },
    );
    let task_area = tree.add_child(
        taskbar,
        tint2_ui::area::Area {
            kind: tint2_ui::kind::AreaKind::Task { handle: window },
            on_screen: true,
            x: 10,
            y: 3,
            width: 80,
            height: 24,
            ..tint2_ui::area::Area::new("Task")
        },
    );
    let mut state =
        tint2_ui::TaskbarState::test_with_desktops(2, tint2_config::TaskbarMode::SingleDesktop, 0);
    state.taskbars[0].area = taskbar;
    state.taskbars[0].on_screen = false;
    let task = tint2_ui::TaskInfo {
        window,
        ..tint2_ui::TaskInfo::default()
    };
    let id = state.add_test_task(0, task);
    state.task_areas.insert(id, task_area);
    let mut runtime = TaskbarRuntime::new(default_model(&x11, vec![0]));

    let mut apply = |state: &tint2_ui::TaskbarState, tree: &tint2_ui::area::AreaTree| {
        let areas: Vec<TaskAreaGeometry> = state
            .task_area_geometry(tree)
            .into_iter()
            .map(|entry| TaskAreaGeometry {
                window: entry.window,
                area: entry.area,
                visible: entry.visible,
            })
            .collect();
        runtime
            .update_icon_geometry(&x11, &placement, &areas)
            .expect("apply taskbar icon geometry");
        x11.sync().expect("flush taskbar icon geometry");
        x11.get_property_u32(
            window,
            x11.atoms.net_wm_icon_geometry,
            AtomEnum::CARDINAL.into(),
        )
        .unwrap_or_default()
    };

    // Hidden taskbar: no property at all.
    assert!(apply(&state, &tree).is_empty());

    // Visible taskbar: property written at the panel origin + area offset.
    state.taskbars[0].on_screen = true;
    assert_eq!(apply(&state, &tree), vec![30, 13, 80, 24]);

    // Moving the task updates the property in place (no delete/recreate gap).
    tree[task_area].x = 25;
    assert_eq!(apply(&state, &tree), vec![45, 13, 80, 24]);

    // A removed window that still has a live entry is not deleted.
    state.removed_windows.push(window);
    assert_eq!(apply(&state, &tree), vec![45, 13, 80, 24]);

    // Truly removed: delete.
    state.taskbars[0].tasks.clear();
    state.tasks.clear();
    state.task_areas.clear();
    assert!(apply(&state, &tree).is_empty());
}

#[test]
fn runtime_dispatches_client_list_and_window_properties() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&["--title", "RuntimeWin", "--class", "runtime"]);
    wait_for_client(&x11, window);

    let mut runtime = TaskbarRuntime::new(default_model(&x11, vec![0]));
    let change = runtime.handle_root_property(&x11, x11.atoms.net_client_list);
    assert!(change.changed(), "client list event must report a change");
    assert!(runtime.model.get_task(window).is_some());
    assert!(
        runtime
            .taskbar(0, 0)
            .iter()
            .any(|id| runtime.model.tasks[*id].win == window)
    );

    x11.set_property_bytes(
        window,
        x11.atoms.net_wm_visible_name,
        x11.atoms.utf8_string,
        b"RuntimeTitle",
    )
    .expect("set runtime visible title");
    x11.set_property_bytes(
        window,
        x11.atoms.net_wm_name,
        x11.atoms.utf8_string,
        b"RuntimeTitle",
    )
    .expect("set runtime title");
    x11.sync().expect("flush runtime title");
    let mut title_dispatched = false;
    while let Some(event) = x11.conn.poll_for_event().expect("poll title event") {
        if let Event::PropertyNotify(property) = &event
            && property.window == window
            && (property.atom == x11.atoms.net_wm_name
                || property.atom == x11.atoms.net_wm_visible_name)
        {
            let change = runtime.handle_event(&x11, &event);
            title_dispatched |= change.content;
        }
    }
    assert!(title_dispatched, "PropertyNotify must be dispatched");
    assert_eq!(
        runtime.model.get_task(window).unwrap().title,
        "RuntimeTitle"
    );

    // An icon change immediately after the task is mapped is also dispatched.
    x11.set_property_u32(
        window,
        x11.atoms.net_wm_icon,
        AtomEnum::CARDINAL.into(),
        &[1, 1, 0xffff_0000],
    )
    .expect("set runtime icon");
    x11.sync().expect("flush runtime icon");
    let mut icon_dispatched = false;
    while let Some(event) = x11.conn.poll_for_event().expect("poll icon event") {
        if let Event::PropertyNotify(property) = &event
            && property.window == window
            && property.atom == x11.atoms.net_wm_icon
        {
            let change = runtime.handle_event(&x11, &event);
            icon_dispatched |= change.content;
        }
    }
    assert!(icon_dispatched, "icon PropertyNotify must be dispatched");
    assert_eq!(
        runtime
            .model
            .get_task(window)
            .unwrap()
            .icon
            .as_ref()
            .map(|icon| (icon.width, icon.height)),
        Some((1, 1))
    );

    // The active-window property is dispatched to reset_active_task.
    set_active_window(&x11, window);
    let _ = runtime.handle_root_property(&x11, x11.atoms.net_active_window);
    assert_eq!(
        runtime.model.active.map(|id| runtime.model.tasks[id].win),
        Some(window)
    );
    clear_active_window(&x11);
}

#[test]
fn dump_task_model_for_comparison() {
    let Some(display) = test_display() else {
        return;
    };
    if std::env::var_os("DEBUG_TASKS").is_none() {
        return;
    }
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut model = default_model(&x11, vec![0]);
    model.refresh(&x11);
    let runtime = TaskbarRuntime::new(model);
    runtime.debug_dump();
}

#[test]
fn absent_client_list_preserves_tasks_and_present_empty_clears() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&["--title", "AbsentList", "--class", "absent"]);
    wait_for_client(&x11, window);

    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        task_for_title(model, "AbsentList").is_some()
    }));

    // A deleted _NET_CLIENT_LIST is not an empty list: keep every task.
    x11.delete_property(x11.root, x11.atoms.net_client_list)
        .expect("delete client list");
    x11.sync().expect("flush deleted client list");
    let _ = model.refresh(&x11);
    assert!(
        task_for_title(&model, "AbsentList").is_some(),
        "absent _NET_CLIENT_LIST must preserve tasks"
    );

    // A property with the wrong wire format is an error, not an empty list:
    // preserve the tasks too.
    x11.set_property_bytes(
        x11.root,
        x11.atoms.net_client_list,
        AtomEnum::WINDOW.into(),
        &[1, 2, 3, 4],
    )
    .expect("set malformed client list");
    x11.sync().expect("flush malformed client list");
    let _ = model.refresh(&x11);
    assert!(
        task_for_title(&model, "AbsentList").is_some(),
        "unreadable _NET_CLIENT_LIST must preserve tasks"
    );

    // An existing property with zero items means the list is genuinely empty.
    x11.set_property_u32(
        x11.root,
        x11.atoms.net_client_list,
        AtomEnum::WINDOW.into(),
        &[],
    )
    .expect("set empty client list");
    x11.sync().expect("flush empty client list");
    let _ = model.refresh(&x11);
    assert!(
        task_for_title(&model, "AbsentList").is_none(),
        "present empty _NET_CLIENT_LIST must clear tasks"
    );
}

#[test]
fn duplicate_and_stale_client_list_entries_are_ignored() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&["--title", "Duplicate", "--class", "duplicate"]);
    wait_for_client(&x11, window);

    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        task_for_title(model, "Duplicate").is_some()
    }));

    x11.set_property_u32(
        x11.root,
        x11.atoms.net_client_list,
        AtomEnum::WINDOW.into(),
        &[window, window],
    )
    .expect("set duplicate client list");
    x11.sync().expect("flush duplicate client list");
    let _ = model.refresh(&x11);
    assert_eq!(model.tasks_for_window(window).len(), 1);

    // A destroyed window listed by a stale client list is not re-added.
    let stale = x11.conn.generate_id().expect("generate stale window id");
    fixtures.kill(window);
    wait_for_client_gone(&x11, window);
    x11.set_property_u32(
        x11.root,
        x11.atoms.net_client_list,
        AtomEnum::WINDOW.into(),
        &[window, stale],
    )
    .expect("set stale client list");
    x11.sync().expect("flush stale client list");
    let _ = model.refresh(&x11);
    assert!(model.get_task(window).is_none());
    assert!(model.get_task(stale).is_none());
}

#[test]
fn non_utf8_title_and_class_are_decoded_as_latin1() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&["--title", "Latin1", "--class", "latin"]);
    wait_for_client(&x11, window);

    x11.delete_property(window, x11.atoms.net_wm_visible_name)
        .expect("delete visible name");
    x11.delete_property(window, x11.atoms.net_wm_name)
        .expect("delete net name");
    x11.set_property_bytes(
        window,
        x11.atoms.wm_name,
        AtomEnum::STRING.into(),
        &[0xff, 0xfe, 0],
    )
    .expect("set non-utf8 WM_NAME");
    x11.set_property_bytes(
        window,
        x11.atoms.wm_class,
        AtomEnum::STRING.into(),
        b"inst\0Cl\xffss\0",
    )
    .expect("set non-utf8 WM_CLASS");
    x11.sync().expect("flush non-utf8 properties");

    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        model.get_task(window).is_some()
    }));
    let task = model.get_task(window).unwrap();
    assert_eq!(task.title, "ÿþ");
    assert_eq!(task.application, "Clÿss");
}

#[test]
fn malformed_net_wm_icon_records_are_ignored() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let window = create_raw_window(&x11, "BadIcon", "badicon");
    let mut model = default_model(&x11, vec![0]);
    assert!(model.add_task(&x11, window));

    // Truncated record: header without its pixels.
    x11.set_property_u32(
        window,
        x11.atoms.net_wm_icon,
        AtomEnum::CARDINAL.into(),
        &[2, 2, 0xffff_0000],
    )
    .expect("set truncated icon");
    x11.sync().expect("flush truncated icon");
    let _ = model.task_update_icon(&x11, window);
    let task = model.get_task(window).unwrap();
    assert!(task.icon.is_none());
    assert!(task.icon_sizes.is_empty());

    // Complete record followed by a truncated one: keep the complete record.
    x11.set_property_u32(
        window,
        x11.atoms.net_wm_icon,
        AtomEnum::CARDINAL.into(),
        &[1, 1, 0xffff_0000, 2, 2],
    )
    .expect("set partially truncated icon");
    x11.sync().expect("flush partially truncated icon");
    let _ = model.task_update_icon(&x11, window);
    let task = model.get_task(window).unwrap();
    assert_eq!(task.icon_sizes, vec![(1, 1)]);
    assert_eq!(
        task.icon.as_ref().map(|icon| (icon.width, icon.height)),
        Some((1, 1))
    );

    // Absurd dimensions are rejected without allocating their pixel count.
    x11.set_property_u32(
        window,
        x11.atoms.net_wm_icon,
        AtomEnum::CARDINAL.into(),
        &[100_000, 100_000],
    )
    .expect("set huge icon header");
    x11.sync().expect("flush huge icon");
    let _ = model.task_update_icon(&x11, window);
    let task = model.get_task(window).unwrap();
    assert!(task.icon.is_none());
    assert!(task.icon_sizes.is_empty());
    destroy_raw_window(&x11, window);
}

#[test]
fn short_and_oversized_wm_hints_are_ignored() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let window = create_raw_window(&x11, "Hints", "hints");
    let mut model = default_model(&x11, vec![0]);
    assert!(model.add_task(&x11, window));

    // Shorter than XWMHints: no icon, no panic.
    x11.set_property_u32(
        window,
        x11.atoms.wm_hints,
        AtomEnum::WM_HINTS.into(),
        &[1 << 2, 0, 1],
    )
    .expect("set short WM_HINTS");
    x11.sync().expect("flush short WM_HINTS");
    let _ = model.task_update_icon(&x11, window);
    assert!(model.get_task(window).unwrap().icon.is_none());

    // An icon pixmap beyond the icon budget is rejected before GetImage.
    let pixmap = x11.conn.generate_id().expect("generate oversized pixmap");
    x11.conn
        .create_pixmap(
            x11.screen_depth,
            pixmap,
            x11.root,
            u16::try_from(MAX_ICON_SIDE + 1).unwrap(),
            1,
        )
        .expect("create oversized pixmap");
    x11.set_property_u32(
        window,
        x11.atoms.wm_hints,
        AtomEnum::WM_HINTS.into(),
        &[1 << 2, 0, 1, pixmap, 0, 0, 0, 0, 0],
    )
    .expect("set oversized WM_HINTS");
    x11.sync().expect("flush oversized WM_HINTS");
    let _ = model.task_update_icon(&x11, window);
    assert!(model.get_task(window).unwrap().icon.is_none());
    let _ = x11.conn.free_pixmap(pixmap);
    let _ = x11.sync();
    destroy_raw_window(&x11, window);
}

#[test]
fn bitmap_icon_uses_lsb_orientation() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&[
        "--title",
        "BitIcon",
        "--class",
        "biticon",
        "--icon-pixmap-depth",
        "1",
    ]);
    wait_for_client(&x11, window);
    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        model.get_task(window).is_some()
    }));
    let icon = model
        .get_task(window)
        .unwrap()
        .icon
        .as_ref()
        .expect("1-bit WM_HINTS icon");
    assert_eq!((icon.width, icon.height), (8, 8));
    assert_eq!(icon.pixel(0, 0).3, 255, "leftmost bit must be pixel 0");
    assert_eq!(icon.pixel(7, 0).3, 0, "rightmost bit must be clear");
    assert_eq!(icon.pixel(0, 1).3, 0);
}

#[test]
fn nested_transient_chain_and_cycle_terminate() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let parent = fixtures.spawn(&["--title", "ChainParent", "--class", "chainparent"]);
    wait_for_client(&x11, parent);
    // Track the parent before the transient children appear, as tint2 would
    // while the applications launch; this keeps the assertion independent of
    // the WM's client-list ordering.
    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        task_for_title(model, "ChainParent").is_some()
    }));

    let child = fixtures.spawn(&[
        "--title",
        "ChainChild",
        "--class",
        "chainchild",
        "--transient-for",
        &parent.to_string(),
        "--urgent",
    ]);
    wait_for_client(&x11, child);
    let grandchild = fixtures.spawn(&[
        "--title",
        "ChainGrandchild",
        "--class",
        "chaingrandchild",
        "--transient-for",
        &child.to_string(),
        "--urgent",
    ]);
    wait_for_client(&x11, grandchild);
    let _ = model.refresh(&x11);
    let _ = model.refresh(&x11);
    assert!(task_for_title(&model, "ChainChild").is_none());
    assert!(task_for_title(&model, "ChainGrandchild").is_none());

    // A transient cycle among windows without tasks must terminate with no
    // active task instead of walking forever.
    let cycle_a = create_raw_window(&x11, "CycleA", "cyclea");
    let cycle_b = create_raw_window(&x11, "CycleB", "cycleb");
    let cycle_c = create_raw_window(&x11, "CycleC", "cyclec");
    for (window, parent) in [(cycle_a, cycle_b), (cycle_b, cycle_c), (cycle_c, cycle_a)] {
        x11.set_property_u32(
            window,
            x11.atoms.wm_transient_for,
            AtomEnum::WINDOW.into(),
            &[parent],
        )
        .expect("create transient cycle");
    }
    x11.sync().expect("flush transient cycle");
    // Set and consume the active property on this connection without an
    // intervening round-trip, so Openbox cannot replace it with its focused
    // window before reset_active_task reads it.
    x11.set_property_u32(
        x11.root,
        x11.atoms.net_active_window,
        AtomEnum::WINDOW.into(),
        &[cycle_a],
    )
    .expect("set cycle-active window");
    let _ = model.reset_active_task(&x11);
    assert!(model.active.is_none());
    clear_active_window(&x11);
    for window in [cycle_a, cycle_b, cycle_c] {
        destroy_raw_window(&x11, window);
    }
}

#[test]
fn task_ids_compact_after_removal_and_keep_active_valid() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let windows = [
        fixtures.spawn(&["--title", "CompactA", "--class", "compacta"]),
        fixtures.spawn(&["--title", "CompactB", "--class", "compactb"]),
        fixtures.spawn(&["--title", "CompactC", "--class", "compactc"]),
    ];
    for window in windows {
        wait_for_client(&x11, window);
    }
    let mut model = default_model(&x11, vec![0]);
    assert!(refresh_until(&mut model, &x11, |model| {
        windows
            .iter()
            .all(|window| model.get_task(*window).is_some())
    }));

    set_active_window(&x11, windows[1]);
    model.reset_active_task(&x11);
    assert_eq!(model.active.map(|id| model.tasks[id].win), Some(windows[1]));

    assert!(model.remove_window(&x11, windows[0]));
    assert!(model.get_task(windows[0]).is_none());
    for (window, ids) in &model.by_window {
        assert!(!ids.is_empty());
        for id in ids {
            assert!(*id < model.tasks.len());
            assert_eq!(model.tasks[*id].win, *window);
        }
    }
    assert_eq!(
        model.active.map(|id| model.tasks[id].win),
        Some(windows[1]),
        "active id must be reindexed after compaction"
    );

    assert!(model.remove_window(&x11, windows[1]));
    assert!(model.active.is_none());
    assert!(model.get_task(windows[2]).is_some());
}

#[test]
fn last_activation_starts_unset_and_tracks_activations() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let first = create_raw_window(&x11, "RawFirst", "rawfirst");
    let second = create_raw_window(&x11, "RawSecond", "rawsecond");
    let mut model = default_model(&x11, vec![0]);
    assert!(model.add_task(&x11, first));
    assert!(model.add_task(&x11, second));
    let first_id = model.by_window[&first][0];
    let second_id = model.by_window[&second][0];

    assert!(
        model
            .tasks
            .iter()
            .all(|task| task.last_activation.is_none()),
        "new tasks must never look activated"
    );

    model.set_task_state(first_id, TaskState::Active);
    let first_time = model.tasks[first_id]
        .last_activation
        .expect("first activation time");
    assert!(model.tasks[second_id].last_activation.is_none());

    // Deactivation keeps the timestamp for LRU/MRU ordering.
    model.set_task_state(first_id, TaskState::Normal);
    assert_eq!(model.tasks[first_id].last_activation, Some(first_time));

    model.set_task_state(second_id, TaskState::Active);
    let second_time = model.tasks[second_id]
        .last_activation
        .expect("second activation time");
    assert!(second_time >= first_time);

    model.set_task_state(first_id, TaskState::Active);
    let reactivated = model.tasks[first_id]
        .last_activation
        .expect("reactivation time");
    assert!(reactivated >= second_time);

    destroy_raw_window(&x11, first);
    destroy_raw_window(&x11, second);
}

#[test]
fn current_desktop_and_names_changes_are_reported() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let _root = RootStateGuard::new(&display);
    let x11 = connect(&display);
    let mut runtime = TaskbarRuntime::new(default_model(&x11, vec![0]));

    let count = runtime.model.num_desktops();
    let target = (runtime.model.desktops.current + 1) % count;
    x11.set_property_u32(
        x11.root,
        x11.atoms.net_current_desktop,
        AtomEnum::CARDINAL.into(),
        &[target as u32],
    )
    .expect("set current desktop");
    // Consume the property through the real root-property handler on this same
    // connection without an intervening sync, so Openbox cannot race the value.
    let change = runtime.handle_root_property(&x11, x11.atoms.net_current_desktop);
    assert!(change.content, "current desktop change must be reported");
    assert_eq!(runtime.model.desktops.current, target);

    let unique = format!("desk-{}-", std::process::id());
    let mut names = Vec::new();
    for index in 0..count {
        names.extend_from_slice(unique.as_bytes());
        names.extend_from_slice(index.to_string().as_bytes());
        names.push(0);
    }
    x11.set_property_bytes(
        x11.root,
        x11.atoms.net_desktop_names,
        x11.atoms.utf8_string,
        &names,
    )
    .expect("set desktop names");
    let change = runtime.handle_root_property(&x11, x11.atoms.net_desktop_names);
    assert!(
        change.content,
        "_NET_DESKTOP_NAMES must be dispatched by handle_root_property"
    );
    let expected_first = format!("desk-{}-0", std::process::id());
    assert_eq!(runtime.model.desktops.names.first(), Some(&expected_first));
    let _ = x11.sync();
}

#[test]
fn configure_notify_moves_task_between_panels() {
    let Some(display) = test_display() else {
        return;
    };
    let _guard = test_lock();
    let x11 = connect(&display);
    let mut fixtures = Fixtures::new(&display);
    let window = fixtures.spawn(&[
        "--title",
        "MoveTask",
        "--class",
        "movetask",
        "--geometry",
        "120x100+100+100",
    ]);
    wait_for_client(&x11, window);

    let width = i32::from(x11.screen_width);
    let height = i32::from(x11.screen_height);
    let monitors = vec![
        Monitor::new(0, 0, width / 2, height, true),
        Monitor::new(width / 2, 0, width / 2, height, false),
    ];
    let model = TaskModel::new(read_desktops(&x11), monitors, vec![0, 1], Vec::new(), 32);
    let mut runtime = TaskbarRuntime::new(model);
    assert!(refresh_until(&mut runtime.model, &x11, |model| {
        model.get_task(window).is_some()
    }));
    runtime.regroup();
    assert_eq!(runtime.model.get_task(window).unwrap().monitor, 0);
    assert_eq!(runtime.model.get_task(window).unwrap().window_monitor, 0);

    move_window(&x11, window, 900, 100);
    let rect = wait_for_x_at_least(&x11, window, width / 2 + 50);
    let mut saw_configure = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        while let Some(event) = x11.conn.poll_for_event().expect("poll configure") {
            if let Event::ConfigureNotify(configure) = event
                && configure.window == window
            {
                let change = runtime.handle_event(&x11, &Event::ConfigureNotify(configure));
                saw_configure = true;
                assert!(change.changed());
            }
        }
        if runtime.model.get_task(window).unwrap().monitor == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_configure, "expected a ConfigureNotify for the task");
    let task = runtime.model.get_task(window).unwrap();
    assert_eq!(task.monitor, 1);
    assert_eq!(task.window_monitor, 1);
    assert_eq!(task.cached_rect, rect);
    let id = runtime.model.by_window[&window][0];
    assert!(runtime.taskbar(1, 0).contains(&id));
    assert!(!runtime.taskbar(0, 0).contains(&id));
}
