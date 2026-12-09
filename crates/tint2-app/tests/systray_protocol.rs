//! X11-gated system tray protocol tests.
//!
//! These tests drive the real tray manager and panel layout against the Xephyr
//! lab and need `TINT2_TEST_DISPLAY=:99` (or a non-`:0` `$DISPLAY`). They never
//! touch the live desktop and serialize on one `TEST_LOCK` because the tray
//! selection is global per screen.
//!
//! Run with:
//! `TINT2_TEST_DISPLAY=:99 cargo test -p tint2-app --test systray_protocol`

use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tint2_app::runtime::systray::{SystrayOptions, SystrayRuntime};
use tint2_config::{Config, Position, StrutPolicy};
use tint2_ui::PanelRuntime;
use tint2_x11::{Monitor, X11, is_live_display};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ColormapAlloc,
    ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, MapState, PropMode, Window,
    WindowClass,
};

static TEST_LOCK: Mutex<()> = Mutex::new(());

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn test_display() -> Option<String> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() {
        eprintln!("skipping X11 test: display name is empty");
        return None;
    }
    if is_live_display(&display) {
        eprintln!(
            "skipping X11 test: refusing to use live display {display}; set TINT2_TEST_DISPLAY=:99"
        );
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

fn set_bytes(x11: &X11, window: Window, property: Atom, ty: Atom, values: &[u8]) -> TestResult {
    x11.conn.change_property(
        PropMode::REPLACE,
        window,
        property,
        ty,
        8,
        u32::try_from(values.len())?,
        values,
    )?;
    Ok(())
}

fn set_u32(x11: &X11, window: Window, property: Atom, values: &[u32]) -> TestResult {
    let mut bytes = Vec::with_capacity(values.len() * 4);
    for value in values {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    x11.conn.change_property(
        PropMode::REPLACE,
        window,
        property,
        AtomEnum::CARDINAL,
        32,
        u32::try_from(values.len())?,
        &bytes,
    )?;
    Ok(())
}

struct TrayHarness {
    x11: Rc<X11>,
    config: Config,
    panel: PanelRuntime,
    systray: SystrayRuntime,
    tray_atom: Atom,
    opcode_atom: Atom,
    xembed_atom: Atom,
    manager_atom: Atom,
    visual_atom: Atom,
    xembed: Vec<ClientMessageEvent>,
    synthetic_configures: Vec<Window>,
    _lock: MutexGuard<'static, ()>,
}

impl TrayHarness {
    fn start() -> Self {
        Self::start_with(|_| {})
    }

    fn start_with(setup: impl FnOnce(&mut Config)) -> Self {
        let mut harness = Self::build(setup);
        assert!(
            harness.systray.start(&harness.x11).expect("start tray"),
            "tray manager did not acquire the selection"
        );
        harness.sync_panel();
        harness
    }

    fn build(setup: impl FnOnce(&mut Config)) -> Self {
        let Some(display) = test_display() else {
            panic!("systray_protocol tests need TINT2_TEST_DISPLAY=:99");
        };
        let lock = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let x11 = Rc::new(connect(&display));
        x11.conn
            .change_window_attributes(
                x11.root,
                &ChangeWindowAttributesAux::new()
                    .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
            )
            .expect("select root events")
            .check()
            .expect("root event mask");

        let mut config = Config::default_tint2();
        config.panel.items = "S".to_owned();
        config.panel.items_set = true;
        config.panel.width = 300;
        config.panel.height = 32;
        config.panel.fractional_width = false;
        config.panel.fractional_height = false;
        config.panel.horizontal = true;
        config.panel.position = Position::TOP | Position::LEFT;
        config.panel.position_set = true;
        config.panel.margin_x = 0;
        config.panel.margin_y = 0;
        config.panel.padding_xlr = 0;
        config.panel.padding_y = 0;
        config.panel.padding_x = 0;
        config.panel.shrink = false;
        config.panel.autohide = false;
        // The tray protocol tests only need a live panel window; keep it out
        // of the window manager's dock/strut bookkeeping so parallel X11 test
        // binaries on the shared lab cannot perturb each other.
        config.panel.strut_policy = StrutPolicy::None;
        config.panel.window_name = format!("tray-test-{}", std::process::id());
        config.systray.padding_xlr = 0;
        config.systray.padding_y = 0;
        config.systray.padding_x = 0;
        config.systray.icon_size = 32;
        setup(&mut config);

        let monitor = Monitor::new(
            0,
            0,
            i32::from(x11.screen_width),
            i32::from(x11.screen_height),
            true,
        );
        let panel =
            PanelRuntime::build(&x11, &config, 0, &[monitor], 1, None, false).expect("build panel");
        let visual_atom = x11
            .conn
            .intern_atom(false, b"_NET_SYSTEM_TRAY_VISUAL")
            .expect("intern tray visual atom")
            .reply()
            .expect("tray visual atom reply")
            .atom;
        let systray = SystrayRuntime::new(
            &x11,
            0,
            panel.window.window,
            SystrayOptions {
                max_icon_size: config.systray.icon_size,
                initial_icon_size: panel.systray_icon_size(&config).unwrap_or(0),
                disable_transparency: config.panel.disable_transparency,
                name_filter: config.systray.name_filter.clone(),
                sort: config.systray.sort,
                icon_asb: config.systray.icon_asb,
            },
        )
        .expect("create tray runtime");

        Self {
            tray_atom: x11.atoms.net_system_tray_screen,
            opcode_atom: x11.atoms.net_system_tray_opcode,
            xembed_atom: x11.atoms.xembed,
            manager_atom: x11.atoms.manager,
            visual_atom,
            xembed: Vec::new(),
            synthetic_configures: Vec::new(),
            x11,
            config,
            panel,
            systray,
            _lock: lock,
        }
    }

    fn sync_panel(&mut self) {
        if self.panel.set_systray_icon_count(self.systray.icon_count()) {
            self.panel.layout(&self.config);
        }
        if let Some(icon_size) = self.panel.systray_icon_size(&self.config) {
            self.systray.set_icon_size(&self.x11, icon_size);
        }
        self.systray
            .apply_layout(&self.x11, &self.panel)
            .expect("apply tray layout");
    }

    fn selection_owner_is_panel(&self) -> bool {
        self.x11
            .selection_owner(self.tray_atom)
            .expect("query selection owner")
            == self.systray.selection_window().expect("selection window")
    }

    fn selection_window(&self) -> Window {
        self.systray.selection_window().expect("selection window")
    }

    fn tray_visual_property(&self) -> u32 {
        self.x11
            .get_property_u32(
                self.selection_window(),
                self.visual_atom,
                AtomEnum::VISUALID.into(),
            )
            .expect("read tray visual")
            .first()
            .copied()
            .expect("tray visual property")
    }

    fn tray_cardinal(&self, atom: Atom) -> u32 {
        self.x11
            .get_property_u32(self.selection_window(), atom, AtomEnum::CARDINAL.into())
            .expect("read tray cardinal")
            .first()
            .copied()
            .expect("tray cardinal property")
    }

    fn window_exists(&self, window: Window) -> bool {
        self.x11
            .conn
            .get_window_attributes(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some()
    }

    fn next_root_client_message(&mut self) -> ClientMessageEvent {
        for _ in 0..2000 {
            self.x11.sync().expect("sync");
            while let Some(event) = self.x11.conn.poll_for_event().expect("poll") {
                if let Event::ClientMessage(message) = event
                    && message.type_ == self.manager_atom
                {
                    return message;
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("no MANAGER client message reached the root");
    }

    fn create_icon(&self, name: &str) -> Window {
        self.create_icon_with(name, 0x33aa55, 123456)
    }

    fn create_icon_with(&self, name: &str, color: u32, pid: u32) -> Window {
        let icon = self.x11.conn.generate_id().expect("generate icon id");
        let aux = CreateWindowAux::new().background_pixel(color);
        self.x11
            .conn
            .create_window(
                self.x11.screen_depth,
                icon,
                self.x11.root,
                10,
                10,
                24,
                24,
                0,
                WindowClass::INPUT_OUTPUT,
                self.x11.default_visual.id,
                &aux,
            )
            .expect("create icon");
        set_bytes(
            &self.x11,
            icon,
            self.x11.atoms.wm_name,
            AtomEnum::STRING.into(),
            name.as_bytes(),
        )
        .expect("set WM_NAME");
        set_u32(&self.x11, icon, self.x11.atoms.net_wm_pid, &[pid]).expect("set pid");
        self.x11
            .conn
            .change_window_attributes(
                icon,
                &ChangeWindowAttributesAux::new()
                    .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE),
            )
            .expect("select icon events");
        icon
    }

    fn create_icon_with_visual(&self, name: &str, visual: u32, colormap: u32) -> Window {
        let icon = self.x11.conn.generate_id().expect("generate icon id");
        let aux = CreateWindowAux::new()
            .background_pixel(0x223344)
            .colormap(colormap);
        self.x11
            .conn
            .create_window(
                self.x11.screen_depth,
                icon,
                self.x11.root,
                10,
                10,
                24,
                24,
                0,
                WindowClass::INPUT_OUTPUT,
                visual,
                &aux,
            )
            .expect("create visual icon");
        set_bytes(
            &self.x11,
            icon,
            self.x11.atoms.wm_name,
            AtomEnum::STRING.into(),
            name.as_bytes(),
        )
        .expect("set WM_NAME");
        icon
    }

    fn request_dock(&self, icon: Window) {
        let event = ClientMessageEvent::new(
            32,
            self.selection_window(),
            self.opcode_atom,
            [0, 0, icon, 0, 0],
        );
        self.x11
            .conn
            .send_event(false, self.selection_window(), EventMask::NO_EVENT, event)
            .expect("send dock request");
        self.x11.flush().expect("flush dock request");
    }

    fn pump(&mut self) {
        self.x11.sync().expect("sync");
        while let Some(event) = self.x11.conn.poll_for_event().expect("poll") {
            if let Event::ClientMessage(message) = &event
                && message.type_ == self.xembed_atom
                && message.format == 32
            {
                self.xembed.push(*message);
            }
            if let Event::ConfigureNotify(configure) = &event
                && configure.sequence == 0
            {
                self.synthetic_configures.push(configure.window);
            }
            self.systray.handle_event(&self.x11, &event);
        }
        self.sync_panel();
    }

    fn wait_for_embed(&mut self, icon: Window) -> ClientMessageEvent {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            self.pump();
            if let Some(event) = self
                .xembed
                .iter()
                .find(|event| event.window == icon && event.data.as_data32()[1] == 0)
                .cloned()
                && self.is_mapped(icon)
            {
                return event;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("icon {icon} was not embedded before the timeout");
    }

    fn icon_count(&self) -> usize {
        self.systray.icon_count()
    }

    fn is_mapped(&self, window: Window) -> bool {
        self.x11
            .conn
            .get_window_attributes(window)
            .expect("get attributes")
            .reply()
            .map(|attributes| attributes.map_state == MapState::VIEWABLE)
            .unwrap_or(false)
    }

    fn parent_of(&self, window: Window) -> Option<Window> {
        self.x11
            .conn
            .query_tree(window)
            .ok()?
            .reply()
            .ok()
            .map(|tree| tree.parent)
    }

    fn is_child_of_panel(&self, icon: Window) -> bool {
        let Some(parent) = self.parent_of(icon) else {
            return false;
        };
        self.parent_of(parent) == Some(self.panel.window.window)
    }

    fn destroy(&self, window: Window) {
        self.x11
            .conn
            .destroy_window(window)
            .expect("destroy window");
        self.x11.flush().expect("flush");
    }
}

impl Drop for TrayHarness {
    fn drop(&mut self) {
        self.systray.stop(&self.x11);
        self.panel.close();
        let _ = self.x11.sync();
    }
}

fn lab_display_available() -> bool {
    test_display().is_some()
}

#[test]
fn acquires_the_selection_and_announces_manager() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    assert!(harness.selection_owner_is_panel());
    let message = harness.next_root_client_message();
    let data = message.data.as_data32();
    assert_eq!(message.type_, harness.manager_atom);
    assert_eq!(data[0], 0, "MANAGER timestamp must be CurrentTime");
    assert_eq!(data[1], harness.tray_atom);
    assert_eq!(data[2], harness.selection_window());
    assert_eq!(
        harness.tray_cardinal(harness.x11.atoms.net_system_tray_orientation),
        0
    );
    assert_eq!(
        harness.tray_cardinal(harness.x11.atoms.net_system_tray_padding),
        0
    );
    assert_eq!(
        harness.tray_cardinal(harness.x11.atoms.net_system_tray_icon_size),
        32
    );
}

#[test]
fn dock_request_embeds_icon_and_sends_xembed() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("tray-one");
    harness.request_dock(icon);
    let notify = harness.wait_for_embed(icon);
    assert!(harness.is_child_of_panel(icon));
    assert_eq!(notify.data.as_data32()[1], 0, "XEMBED_EMBEDDED_NOTIFY");
    let parent = harness.parent_of(icon).unwrap();
    assert_eq!(notify.data.as_data32()[3], parent);
    assert!(harness.is_mapped(icon));
    let geometry = harness
        .x11
        .conn
        .get_geometry(parent)
        .expect("parent geometry request")
        .reply()
        .expect("parent geometry reply");
    assert_eq!((geometry.width, geometry.height), (32, 32));
    let systray_area = harness.panel.objects.systray.expect("systray area");
    assert!(harness.panel.area[systray_area].on_screen);
}

#[test]
fn duplicate_dock_is_ignored_and_destroy_removes() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("tray-one");
    harness.request_dock(icon);
    harness.request_dock(icon);
    harness.pump();
    assert_eq!(harness.icon_count(), 1);
    assert!(harness.wait_for_embed(icon).data.as_data32()[1] == 0);
    harness.destroy(icon);
    harness.pump();
    assert_eq!(harness.icon_count(), 0);
    let systray_area = harness.panel.objects.systray.expect("systray area");
    assert!(!harness.panel.area[systray_area].on_screen);
}

#[test]
fn another_owner_is_reported_and_resize_retries() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::build(|_| {});
    let other = harness.x11.conn.generate_id().expect("other id");
    harness
        .x11
        .conn
        .create_window(
            harness.x11.screen_depth,
            other,
            harness.x11.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            harness.x11.default_visual.id,
            &CreateWindowAux::new(),
        )
        .expect("other owner window");
    harness
        .x11
        .conn
        .set_selection_owner(other, harness.tray_atom, 0u32)
        .expect("claim selection");
    harness.x11.sync().expect("sync claim");

    assert!(!harness.systray.start(&harness.x11).expect("start"));
    assert!(harness.systray.selection_window().is_none());
    assert_eq!(
        harness
            .x11
            .selection_owner(harness.tray_atom)
            .expect("owner"),
        other
    );

    // Retry uses the same panel size once and then stays idle until a real
    // size change; it must not poll the selection on every event-loop pass.
    assert!(
        !harness
            .systray
            .retry_on_resize(&harness.x11, (300, 32))
            .expect("first retry")
    );
    assert!(
        !harness
            .systray
            .retry_on_resize(&harness.x11, (300, 32))
            .expect("same-size retry")
    );

    harness.destroy(other);
    assert!(
        !harness
            .systray
            .retry_on_resize(&harness.x11, (300, 32))
            .expect("retry after owner exit"),
        "a released owner must not be retried without a panel resize"
    );
    assert!(
        harness
            .systray
            .retry_on_resize(&harness.x11, (301, 32))
            .expect("retry")
    );
    assert!(harness.selection_owner_is_panel());
    harness.sync_panel();
}

#[test]
fn selection_clear_removes_icons_and_disables() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let old_selection_window = harness.selection_window();
    let icon = harness.create_icon("tray-one");
    harness.request_dock(icon);
    harness.wait_for_embed(icon);
    assert_eq!(harness.icon_count(), 1);

    // Another client must steal the selection: X does not send
    // SelectionClear when the same connection changes the owner between two
    // of its own windows, so use a second connection like a real manager.
    let display = test_display().expect("display");
    let thief_x11 = connect(&display);
    let thief = thief_x11.conn.generate_id().expect("thief id");
    thief_x11
        .conn
        .create_window(
            thief_x11.screen_depth,
            thief,
            thief_x11.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            thief_x11.default_visual.id,
            &CreateWindowAux::new(),
        )
        .expect("thief window");
    thief_x11
        .conn
        .set_selection_owner(thief, harness.tray_atom, 0u32)
        .expect("steal selection");
    thief_x11.sync().expect("sync steal");
    assert_eq!(
        harness
            .x11
            .selection_owner(harness.tray_atom)
            .expect("owner after steal"),
        thief
    );
    harness.pump();

    assert_eq!(harness.icon_count(), 0);
    assert!(harness.systray.selection_window().is_none());
    assert!(!harness.systray.is_enabled());
    assert!(
        !harness.window_exists(old_selection_window),
        "SelectionClear must destroy the old selection-handle window"
    );
    assert_eq!(
        harness
            .x11
            .selection_owner(harness.tray_atom)
            .expect("owner"),
        thief
    );
    thief_x11.conn.destroy_window(thief).expect("destroy thief");
    thief_x11.sync().expect("sync thief");
}

#[test]
fn name_filter_rejects_matching_wm_names() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start_with(|config| {
        config.systray.name_filter = Some("^allowed".to_owned());
    });
    let allowed = harness.create_icon("allowed-one");
    let blocked = harness.create_icon("blocked");
    harness.request_dock(allowed);
    harness.request_dock(blocked);
    harness.pump();
    assert_eq!(harness.icon_count(), 1);
    assert_eq!(harness.systray.icon(0).expect("icon").name, "blocked");
}

#[test]
fn net_wm_pid_keeps_the_full_u32() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let pid = 0xdead_beef;
    let icon = harness.create_icon_with("pid-icon", 0x123456, pid);
    harness.request_dock(icon);
    harness.pump();
    assert_eq!(harness.systray.icon(0).expect("icon").pid, pid);
}

#[test]
fn reparent_away_removes_the_icon() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("tray-one");
    harness.request_dock(icon);
    harness.wait_for_embed(icon);
    let parent = harness.parent_of(icon).expect("embed parent");

    harness
        .x11
        .conn
        .reparent_window(icon, harness.x11.root, 5, 5)
        .expect("reparent away");
    harness.x11.flush().expect("flush");
    harness.pump();
    assert_eq!(harness.icon_count(), 0);
    assert!(
        harness
            .x11
            .conn
            .get_window_attributes(parent)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_none(),
        "reparent-away must destroy the embed parent"
    );
}

#[test]
fn parent_destroy_removes_the_icon() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("tray-one");
    harness.request_dock(icon);
    harness.wait_for_embed(icon);
    let parent = harness.parent_of(icon).expect("embed parent");

    harness.destroy(parent);
    harness.pump();
    assert_eq!(harness.icon_count(), 0);
}

#[test]
fn tray_composited_uses_argb_visual_without_compositor_selection() {
    if !lab_display_available() {
        return;
    }
    let harness = TrayHarness::start();
    let argb = harness.x11.argb_visual.expect("lab exposes an ARGB visual");
    // The composited flag depends on the ARGB visual/colormap, not on a live
    // _NET_WM_CM_S0 owner; verify that part in both the plain and composited
    // labs, then skip the "without compositor" premise when picom is running.
    assert!(harness.systray.composited());
    assert!(harness.systray.colormap().is_some());
    assert_eq!(harness.tray_visual_property(), argb.id);
    if harness.x11.compositor_owner().is_some() {
        eprintln!("skipping compositor-owner assertion: picom owns the selection");
    }
}

#[test]
fn disable_transparency_forces_the_default_tray_visual() {
    if !lab_display_available() {
        return;
    }
    let harness = TrayHarness::start_with(|config| {
        config.panel.disable_transparency = true;
    });
    assert!(!harness.systray.composited());
    assert!(harness.systray.colormap().is_none());
    assert_eq!(
        harness.tray_visual_property(),
        harness.x11.default_visual.id
    );
}

#[test]
fn scaled_panel_padding_matches_c_start_and_icon_size() {
    if !lab_display_available() {
        return;
    }
    {
        let mut harness = TrayHarness::start_with(|config| {
            config.panel.width = 300;
            config.panel.height = 34;
            config.panel.padding_xlr = 4;
            config.panel.padding_y = 4;
            config.panel.padding_x = 4;
            config.panel.scale_dpi_ref = 48.0; // 96 DPI / 48 = scale 2
            config.systray.icon_size = 24;
        });
        let icon = harness.create_icon("scaled-horizontal");
        harness.request_dock(icon);
        let notify = harness.wait_for_embed(icon);
        let parent = harness.parent_of(icon).expect("embed parent");
        assert_eq!(notify.data.as_data32()[3], parent);
        let geometry = harness
            .x11
            .conn
            .get_geometry(parent)
            .expect("parent geometry request")
            .reply()
            .expect("parent geometry reply");
        // C: 24*2 icon on a 34*2=68-high panel with panel_padding 4 at scale 2.
        assert_eq!(
            (geometry.x, geometry.y, geometry.width, geometry.height),
            (4, 14, 48, 48)
        );
        assert_eq!(
            harness.tray_cardinal(harness.x11.atoms.net_system_tray_icon_size),
            48
        );
    }
    {
        let mut harness = TrayHarness::start_with(|config| {
            config.panel.horizontal = false;
            config.panel.width = 300;
            config.panel.height = 34;
            config.panel.padding_xlr = 4;
            config.panel.padding_y = 4;
            config.panel.padding_x = 4;
            config.panel.scale_dpi_ref = 48.0;
            config.systray.icon_size = 24;
        });
        let icon = harness.create_icon("scaled-vertical");
        harness.request_dock(icon);
        harness.wait_for_embed(icon);
        let parent = harness.parent_of(icon).expect("embed parent");
        let geometry = harness
            .x11
            .conn
            .get_geometry(parent)
            .expect("parent geometry request")
            .reply()
            .expect("parent geometry reply");
        assert_eq!(
            (geometry.x, geometry.y, geometry.width, geometry.height),
            (14, 4, 48, 48)
        );
    }
}

/// First depth-24 visual that is not the screen default, plus a colormap.
fn alternate_visual(x11: &X11) -> Option<(u32, u32)> {
    let screen = &x11.conn.setup().roots[x11.screen_num];
    let depth = screen
        .allowed_depths
        .iter()
        .find(|depth| depth.depth == x11.screen_depth)?;
    let visual = depth
        .visuals
        .iter()
        .find(|visual| visual.visual_id != x11.default_visual.id)?
        .visual_id;
    let colormap = x11.conn.generate_id().ok()?;
    x11.conn
        .create_colormap(ColormapAlloc::NONE, colormap, x11.root, visual)
        .ok()?
        .check()
        .ok()?;
    Some((visual, colormap))
}

#[test]
fn composited_parent_uses_the_icon_visual_and_disable_uses_the_panel_visual() {
    if !lab_display_available() {
        return;
    }
    let display = test_display().expect("display");

    let composited_x11 = connect(&display);
    let (alternate, composited_colormap) =
        alternate_visual(&composited_x11).expect("alternate depth-24 visual");
    {
        let mut harness = TrayHarness::start();
        let icon =
            harness.create_icon_with_visual("composited-parent", alternate, composited_colormap);
        harness.request_dock(icon);
        harness.wait_for_embed(icon);
        let parent = harness.parent_of(icon).expect("embed parent");
        let parent_attributes = harness
            .x11
            .conn
            .get_window_attributes(parent)
            .expect("parent attributes")
            .reply()
            .expect("parent attributes reply");
        assert_eq!(
            parent_attributes.visual, alternate,
            "the composited parent must use the icon's visual"
        );
        assert_eq!(
            parent_attributes.colormap, composited_colormap,
            "the composited parent must use the icon's colormap"
        );
    }

    let plain_x11 = connect(&display);
    let (plain_visual, plain_colormap) =
        alternate_visual(&plain_x11).expect("alternate depth-24 visual");
    {
        let mut harness = TrayHarness::start_with(|config| {
            config.panel.disable_transparency = true;
        });
        let icon = harness.create_icon_with_visual("plain-parent", plain_visual, plain_colormap);
        harness.request_dock(icon);
        harness.wait_for_embed(icon);
        let parent = harness.parent_of(icon).expect("embed parent");
        let parent_attributes = harness
            .x11
            .conn
            .get_window_attributes(parent)
            .expect("parent attributes")
            .reply()
            .expect("parent attributes reply");
        assert_eq!(
            parent_attributes.visual, harness.x11.default_visual.id,
            "disable_transparency must use the panel/default visual"
        );
        assert_ne!(
            parent_attributes.visual, plain_visual,
            "the alternate icon visual must not leak into the plain parent"
        );
    }
}

#[test]
fn icon_size_property_uses_the_panel_size_before_manager_and_tracks_resize() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start_with(|config| {
        config.systray.icon_size = 0;
    });
    // No configured cap: the computed panel cross size (32) is published
    // before MANAGER, unlike a "0 means no property" implementation.
    assert_eq!(
        harness.tray_cardinal(harness.x11.atoms.net_system_tray_icon_size),
        32
    );

    let panel_area = harness.panel.panel_area;
    harness.panel.area[panel_area].height = 64;
    harness.panel.area[panel_area].resize_needed = true;
    harness.panel.layout(&harness.config);
    harness.sync_panel();
    assert_eq!(
        harness.tray_cardinal(harness.x11.atoms.net_system_tray_icon_size),
        64,
        "a panel resize must update an empty tray's ICON_SIZE"
    );
}

#[test]
fn root_dock_is_rejected_without_touching_the_root_mask() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let root_attributes = harness
        .x11
        .conn
        .get_window_attributes(harness.x11.root)
        .expect("root attributes request")
        .reply()
        .expect("root attributes reply");
    let root_children = harness
        .x11
        .conn
        .query_tree(harness.x11.root)
        .expect("root tree request")
        .reply()
        .expect("root tree reply")
        .children
        .len();

    harness.request_dock(harness.x11.root);
    harness.pump();

    assert_eq!(harness.icon_count(), 0);
    let after = harness
        .x11
        .conn
        .get_window_attributes(harness.x11.root)
        .expect("root attributes request")
        .reply()
        .expect("root attributes reply");
    assert_eq!(
        after.your_event_mask, root_attributes.your_event_mask,
        "rejecting a root dock must not select events on the root"
    );
    assert_eq!(
        harness
            .x11
            .conn
            .query_tree(harness.x11.root)
            .expect("root tree request")
            .reply()
            .expect("root tree reply")
            .children
            .len(),
        root_children,
        "rejecting a root dock must not create a ghost parent"
    );
}

#[test]
fn passive_and_self_resizing_icons_do_not_generate_configure_loops() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("quiet-icon");
    harness.request_dock(icon);
    harness.wait_for_embed(icon);
    assert_eq!(
        harness
            .xembed
            .iter()
            .filter(|event| event.window == icon)
            .count(),
        1,
        "a passive icon must receive exactly one embedded-notify"
    );

    // A passive icon gets no manager-generated ConfigureNotify after the
    // initial reparent settles.
    let settle = Instant::now() + Duration::from_millis(120);
    while Instant::now() < settle {
        harness.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        harness
            .synthetic_configures
            .iter()
            .all(|window| *window != icon),
        "passive icon received manager ConfigureNotify"
    );

    // Without ResizeRedirectMask the manager must not answer the icon's own
    // resize requests (Task 29 adds the guarded resize loop).
    for _ in 0..5 {
        harness
            .x11
            .conn
            .configure_window(icon, &ConfigureWindowAux::new().width(10).height(10))
            .expect("icon self resize");
    }
    harness.x11.flush().expect("flush self resize");
    let settle = Instant::now() + Duration::from_millis(120);
    while Instant::now() < settle {
        harness.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        harness
            .synthetic_configures
            .iter()
            .all(|window| *window != icon),
        "self-resizing icon must not receive synthetic ConfigureNotify"
    );
    assert_eq!(harness.icon_count(), 1);
}

#[test]
fn stop_resets_lifecycle_and_restart_reacquires() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let first_selection = harness.selection_window();
    let first_icon = harness.create_icon("before-restart");
    harness.request_dock(first_icon);
    harness.wait_for_embed(first_icon);
    assert_eq!(harness.icon_count(), 1);

    harness.systray.stop(&harness.x11);
    harness.sync_panel();
    assert_eq!(harness.icon_count(), 0);
    assert!(harness.systray.selection_window().is_none());
    assert!(harness.systray.is_enabled());
    assert!(!harness.systray.composited());
    assert!(harness.systray.colormap().is_none());
    assert!(!harness.window_exists(first_selection));
    assert!(
        harness
            .x11
            .selection_owner(harness.tray_atom)
            .expect("owner after stop")
            == 0
    );

    assert!(harness.systray.start(&harness.x11).expect("restart"));
    harness.sync_panel();
    assert!(harness.selection_owner_is_panel());
    assert!(harness.systray.composited());
    assert!(harness.systray.colormap().is_some());
    assert_ne!(harness.selection_window(), first_selection);
    assert_eq!(
        harness.tray_visual_property(),
        harness.x11.argb_visual.unwrap().id
    );

    let second_icon = harness.create_icon("after-restart");
    harness.request_dock(second_icon);
    harness.wait_for_embed(second_icon);
    assert_eq!(harness.icon_count(), 1);
    assert!(harness.is_child_of_panel(second_icon));
}
