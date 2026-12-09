//! X11-gated tray icon rendering, sorting, filtering and damage tests.
//!
//! Run against the Xephyr lab:
//! `TINT2_TEST_DISPLAY=:99 cargo test -p tint2-app --test systray_render`.
//! The tests never touch the live display and serialize on one lock because
//! the tray selection is global per screen.

use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tint2_app::runtime::systray::{MAX_FAST_REFRESHES, SystrayOptions, SystrayRuntime};
use tint2_config::{Asb, Config, Position, StrutPolicy, SystraySort};
use tint2_render::IconImage;
use tint2_ui::PanelRuntime;
use tint2_x11::xrender;
use tint2_x11::{Monitor, X11, is_live_display};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, Colormap, ColormapAlloc,
    ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, Gcontext,
    MapState, PropMode, Rectangle, Window, WindowClass,
};

static TEST_LOCK: Mutex<()> = Mutex::new(());

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn test_display() -> Option<String> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping X11 test: refusing display {display:?}");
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

struct TrayHarness {
    x11: Rc<X11>,
    config: Config,
    panel: PanelRuntime,
    systray: SystrayRuntime,
    opcode_atom: Atom,
    owned_colormaps: Vec<Colormap>,
    paint_specs: Vec<(Window, PaintSpec)>,
    _lock: MutexGuard<'static, ()>,
}

/// How the harness repaints an icon on `Expose`; drawing before the first map
/// is erased by the server when the window becomes viewable.
#[derive(Clone, Copy)]
enum PaintSpec {
    Masked { color: u32, rect: Rectangle },
    Argb,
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
            panic!("systray_render tests need TINT2_TEST_DISPLAY=:99");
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
        config.panel.strut_policy = StrutPolicy::None;
        config.panel.window_name = format!("tray-render-{}", std::process::id());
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
            opcode_atom: x11.atoms.net_system_tray_opcode,
            owned_colormaps: Vec::new(),
            paint_specs: Vec::new(),
            x11,
            config,
            panel,
            systray,
            _lock: lock,
        }
    }

    fn sync_panel(&mut self) {
        self.systray.set_sort(self.config.systray.sort);
        if self.panel.set_systray_icon_count(self.systray.icon_count()) {
            self.panel.layout(&self.config);
        }
        if let Some(icon_size) = self.panel.systray_icon_size(&self.config) {
            self.systray.set_icon_size(&self.x11, icon_size);
        }
        if self.panel.is_dirty() {
            self.systray.request_clear();
        }
        self.systray
            .apply_layout(&self.x11, &self.panel)
            .expect("apply tray layout");
        if self.systray.process_due(&self.x11, Instant::now()) {
            if self.panel.set_systray_icon_count(self.systray.icon_count()) {
                self.panel.layout(&self.config);
            }
            self.systray
                .apply_layout(&self.x11, &self.panel)
                .expect("apply tray layout after removal");
        }
        self.panel.set_systray_images(&self.systray.icon_images());
        self.systray.take_redraw_request();
        self.panel
            .render(&self.x11, &self.config, true)
            .expect("render panel");
    }

    fn pump(&mut self) {
        self.x11.sync().expect("sync");
        while let Some(event) = self.x11.conn.poll_for_event().expect("poll") {
            self.handle_icon_expose(&event);
            self.systray.handle_event(&self.x11, &event);
        }
        self.sync_panel();
    }

    fn pump_events_only(&mut self) {
        while let Some(event) = self.x11.conn.poll_for_event().expect("poll") {
            self.handle_icon_expose(&event);
            self.systray.handle_event(&self.x11, &event);
        }
    }

    fn handle_icon_expose(&self, event: &Event) {
        let Event::Expose(expose) = event else {
            return;
        };
        if expose.count != 0 {
            return;
        }
        let Some((_, spec)) = self
            .paint_specs
            .iter()
            .find(|(window, _)| *window == expose.window)
            .copied()
        else {
            return;
        };
        let _ = self.repaint_icon(expose.window, spec);
    }

    fn repaint_icon(&self, icon: Window, spec: PaintSpec) -> TestResult {
        match spec {
            PaintSpec::Masked { color, rect } => {
                let gc: Gcontext = self.x11.conn.generate_id()?;
                self.x11.conn.create_gc(
                    gc,
                    icon,
                    &CreateGCAux::new().foreground(color & 0x00ff_ffff),
                )?;
                self.x11.conn.poly_fill_rectangle(icon, gc, &[rect])?;
                self.x11.conn.free_gc(gc)?;
            }
            PaintSpec::Argb => {
                let formats = xrender::query_formats(&self.x11)?.expect("formats");
                xrender::fill_rectangle(
                    &self.x11,
                    icon,
                    formats.argb32,
                    [0, 0, 0, 0],
                    0,
                    0,
                    32,
                    32,
                )?;
                xrender::fill_rectangle(
                    &self.x11,
                    icon,
                    formats.argb32,
                    [0xffff, 0, 0, 0x8080],
                    8,
                    8,
                    16,
                    16,
                )?;
            }
        }
        self.x11.flush()?;
        Ok(())
    }

    fn request_dock(&self, icon: Window) {
        let event = ClientMessageEvent::new(
            32,
            self.systray.selection_window().expect("selection window"),
            self.opcode_atom,
            [0, 0, icon, 0, 0],
        );
        self.x11
            .conn
            .send_event(
                false,
                self.systray.selection_window().expect("selection window"),
                EventMask::NO_EVENT,
                event,
            )
            .expect("send dock request");
        self.x11.flush().expect("flush dock request");
    }

    fn is_embedded(&self, icon: Window) -> bool {
        self.systray
            .icons()
            .iter()
            .any(|entry| entry.icon == icon && entry.embedded)
    }

    fn wait_for_embed(&mut self, icon: Window) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            self.pump();
            if self.is_embedded(icon) && self.is_mapped(icon) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("icon {icon} was not embedded before the timeout");
    }

    fn dock(&mut self, icon: Window) {
        self.request_dock(icon);
        self.wait_for_embed(icon);
    }

    /// Docks the icon far enough to create its embed parent and reparent it,
    /// but discards the ReparentNotify so `embedded` stays false.
    fn dock_without_embed(&mut self, icon: Window) {
        self.request_dock(icon);
        self.x11.sync().expect("sync dock");
        while let Some(event) = self.x11.conn.poll_for_event().expect("poll") {
            if matches!(event, Event::ClientMessage(_)) {
                self.systray.handle_event(&self.x11, &event);
            }
        }
        self.sync_panel();
    }

    fn dock_named(&mut self, name: &str) -> Window {
        let icon = self.create_icon(name, 0x33aa55);
        self.dock(icon);
        icon
    }

    fn set_sort(&mut self, sort: SystraySort) {
        self.config.systray.sort = sort;
        self.systray.set_sort(sort);
        self.sync_panel();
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

    fn icon_names(&self) -> Vec<String> {
        self.systray
            .icons()
            .iter()
            .map(|icon| icon.name.clone())
            .collect()
    }

    fn icon_count(&self) -> usize {
        self.systray.icon_count()
    }

    fn destroy(&self, window: Window) {
        self.x11.conn.destroy_window(window).expect("destroy");
        self.x11.flush().expect("flush");
    }
}

impl Drop for TrayHarness {
    fn drop(&mut self) {
        self.systray.stop(&self.x11);
        self.panel.close();
        for colormap in self.owned_colormaps.drain(..) {
            let _ = self.x11.conn.free_colormap(colormap);
        }
        let _ = self.x11.sync();
    }
}

impl TrayHarness {
    fn set_property_bytes(&self, window: Window, property: Atom, value: &str) {
        self.x11
            .conn
            .change_property(
                PropMode::REPLACE,
                window,
                property,
                AtomEnum::STRING,
                8,
                u32::try_from(value.len()).expect("name length"),
                value.as_bytes(),
            )
            .expect("set string property");
    }

    fn create_icon(&self, name: &str, color: u32) -> Window {
        let icon = self.x11.conn.generate_id().expect("icon id");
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
        self.set_property_bytes(icon, self.x11.atoms.wm_name, name);
        icon
    }

    /// Depth-24 icon with a black corner color and a colored center.
    fn create_masked_icon(&mut self, name: &str, color: u32) -> Window {
        let icon = self.create_icon(name, 0);
        let spec = PaintSpec::Masked {
            color,
            rect: Rectangle {
                x: 8,
                y: 8,
                width: 16,
                height: 16,
            },
        };
        self.paint_specs.push((icon, spec));
        self.repaint_icon(icon, spec).expect("paint masked icon");
        icon
    }

    /// Depth-32 ARGB icon: transparent corners and a half-transparent red
    /// center, exercised through the XRender capture path.
    fn create_argb_icon(&mut self, name: &str) -> Window {
        let visual = self.x11.argb_visual.expect("lab ARGB visual");
        let colormap = self.x11.conn.generate_id().expect("colormap id");
        self.x11
            .conn
            .create_colormap(ColormapAlloc::NONE, colormap, self.x11.root, visual.id)
            .expect("create colormap")
            .check()
            .expect("colormap");
        self.owned_colormaps.push(colormap);
        let icon = self.x11.conn.generate_id().expect("icon id");
        let aux = CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .colormap(colormap);
        self.x11
            .conn
            .create_window(
                32,
                icon,
                self.x11.root,
                10,
                10,
                32,
                32,
                0,
                WindowClass::INPUT_OUTPUT,
                visual.id,
                &aux,
            )
            .expect("create ARGB icon")
            .check()
            .expect("ARGB icon window");
        self.set_property_bytes(icon, self.x11.atoms.wm_name, name);
        self.paint_specs.push((icon, PaintSpec::Argb));
        self.repaint_icon(icon, PaintSpec::Argb)
            .expect("paint ARGB icon");
        icon
    }

    fn repaint_spec(&self, icon: Window) {
        if let Some((_, spec)) = self
            .paint_specs
            .iter()
            .find(|(window, _)| *window == icon)
            .copied()
        {
            self.repaint_icon(icon, spec).expect("repaint icon");
        }
    }

    /// Pumps until icon `index` has an image matching `predicate`.
    fn wait_for_image(
        &mut self,
        index: usize,
        predicate: impl Fn(&IconImage) -> bool,
    ) -> IconImage {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            self.pump();
            if let Some(image) = self.systray.icon_image(index)
                && predicate(image)
            {
                return image.clone();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("icon {index} did not reach the expected captured pixels");
    }

    fn parent_geometry(&self, index: usize) -> (i32, i32, u16, u16) {
        let parent = self.systray.icon(index).expect("icon").parent;
        let geometry = self
            .x11
            .conn
            .get_geometry(parent)
            .expect("parent geometry")
            .reply()
            .expect("parent geometry reply");
        (
            i32::from(geometry.x),
            i32::from(geometry.y),
            geometry.width,
            geometry.height,
        )
    }

    /// Reads the panel window at the center of tray icon `index`.
    fn panel_pixel(&self, index: usize) -> [u8; 4] {
        let geometry = self.systray.icon(index).expect("icon").geometry.unwrap();
        let x = (geometry.x + geometry.width / 2).clamp(0, i32::from(i16::MAX)) as i16;
        let y = (geometry.y + geometry.height / 2).clamp(0, i32::from(i16::MAX)) as i16;
        xrender::read_pixel(&self.x11, self.panel.window.window, x, y)
            .expect("panel pixel")
            .expect("panel pixel bytes")
    }

    fn damage_icon(&self, icon: Window, color: u32) {
        let gc = self.x11.conn.generate_id().expect("damage gc");
        self.x11
            .conn
            .create_gc(gc, icon, &CreateGCAux::new().foreground(color))
            .expect("create damage gc");
        self.x11
            .conn
            .poly_fill_rectangle(
                icon,
                gc,
                &[Rectangle {
                    x: 8,
                    y: 8,
                    width: 8,
                    height: 8,
                }],
            )
            .expect("paint damage");
        self.x11.conn.free_gc(gc).expect("free damage gc");
        self.x11.flush().expect("flush damage");
    }
}

fn lab_display_available() -> bool {
    test_display().is_some()
}

#[test]
fn non_composited_icons_are_forced_to_neutral_asb() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start_with(|config| {
        config.panel.disable_transparency = true;
        config.systray.icon_asb = Asb::new(50, 80, -30);
    });
    assert!(!harness.systray.composited());
    assert_eq!(harness.systray.icon_asb(), Asb::new(100, 0, 0));

    let icon = harness.create_icon("red", 0xff0000);
    harness.dock(icon);
    // Read the real child icon itself: a compositor may replace the root
    // contents, but the icon's own red background must stay untouched because
    // non-composited ASB is forced to neutral.
    let pixel = xrender::read_pixel(&harness.x11, icon, 12, 12)
        .expect("icon pixel")
        .expect("icon pixel bytes");
    // Depth-24 `GetImage` is BGRA on little-endian servers.
    let (blue, green, red) = (pixel[0], pixel[1], pixel[2]);
    assert!(red > 200 && green < 30 && blue < 30, "icon pixel {pixel:?}");
}

#[test]
fn ascending_and_descending_sort_by_wm_name() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    harness.dock_named("zeta");
    harness.dock_named("alpha");
    assert_eq!(harness.icon_names(), ["zeta", "alpha"]);
    harness.set_sort(SystraySort::Ascending);
    assert_eq!(harness.icon_names(), ["alpha", "zeta"]);
    harness.set_sort(SystraySort::Descending);
    assert_eq!(harness.icon_names(), ["zeta", "alpha"]);
}

#[test]
fn left2right_is_creation_order_and_right2left_reverses() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    harness.dock_named("one");
    harness.dock_named("two");
    assert_eq!(harness.icon_names(), ["one", "two"]);
    harness.set_sort(SystraySort::Right2Left);
    assert_eq!(harness.icon_names(), ["two", "one"]);
}

#[test]
fn wm_name_changes_resort_only_the_name_orders() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    harness.set_sort(SystraySort::Ascending);
    let alpha = harness.dock_named("alpha");
    let beta = harness.dock_named("beta");
    assert_eq!(harness.icon_names(), ["alpha", "beta"]);

    harness.set_property_bytes(beta, harness.x11.atoms.wm_name, "aardvark");
    harness.pump();
    assert_eq!(harness.icon_names(), ["aardvark", "alpha"]);

    // Creation order ignores later title changes.
    harness.set_sort(SystraySort::Left2Right);
    harness.set_property_bytes(alpha, harness.x11.atoms.wm_name, "zzz");
    harness.pump();
    assert_eq!(harness.icon_names(), ["zzz", "aardvark"]);
}

#[test]
fn name_filter_uses_posix_regex_at_dock_time() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start_with(|config| {
        config.systray.name_filter = Some("^allowed".to_owned());
    });
    let allowed = harness.create_icon("allowed-one", 0x33aa55);
    harness.request_dock(allowed);
    harness.pump();
    assert_eq!(harness.icon_count(), 0, "filtered icon never docks");
    harness.dock_named("blocked");
    assert_eq!(harness.icon_count(), 1);
    assert_eq!(harness.icon_names(), ["blocked"]);
}

#[test]
fn invalid_filter_disables_filtering_and_rename_does_not_remove() {
    if !lab_display_available() {
        return;
    }
    {
        let mut harness = TrayHarness::start_with(|config| {
            config.systray.name_filter = Some("(".to_owned());
        });
        harness.dock_named("one");
        harness.dock_named("two");
        assert_eq!(harness.icon_count(), 2, "invalid regex disables filtering");
    }
    {
        let mut harness = TrayHarness::start_with(|config| {
            config.systray.name_filter = Some("^allowed".to_owned());
        });
        let icon = harness.create_icon("blocked", 0x336699);
        harness.dock(icon);
        assert_eq!(harness.icon_count(), 1);
        harness.set_property_bytes(icon, harness.x11.atoms.wm_name, "allowed-now");
        harness.pump();
        assert_eq!(harness.icon_count(), 1, "renaming never removes an icon");
    }
}

#[test]
fn duplicate_name_filter_key_warns_and_keeps_the_last_value() {
    let mut config = Config::default_tint2();
    let report = tint2_config::parse_str(
        &mut config,
        "systray_name_filter = first\nsystray_name_filter = second\n",
    )
    .expect("parse config");
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("duplicate option 'systray_name_filter'")),
        "warnings: {:?}",
        report.warnings
    );
    assert_eq!(config.systray.name_filter.as_deref(), Some("second"));
}

#[test]
fn three_icons_get_the_configured_grid_geometry() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start_with(|config| {
        config.systray.icon_size = 24;
        config.systray.padding_xlr = 4;
        config.systray.padding_y = 2;
        config.systray.padding_x = 2;
    });
    harness.dock_named("one");
    harness.dock_named("two");
    harness.dock_named("three");
    assert_eq!(
        harness.parent_geometry(0),
        (4, 4, 24, 24),
        "first icon starts at padding_xlr/padding_y + margin/2"
    );
    assert_eq!(harness.parent_geometry(1), (30, 4, 24, 24));
    assert_eq!(harness.parent_geometry(2), (56, 4, 24, 24));
}

#[test]
fn composited_capture_reads_argb_and_masks_24bit_corners() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    assert!(harness.systray.composited());

    let masked = harness.create_masked_icon("masked", 0xff0000);
    harness.dock(masked);
    harness.repaint_spec(masked);
    let image = harness.wait_for_image(0, |image| image.pixel(16, 16).0 > 200);
    assert_eq!(image.pixel(0, 0).3, 0, "black corner is heuristic-masked");
    assert_eq!(image.pixel(16, 16), (255, 0, 0, 255));
    let pixel = harness.panel_pixel(0);
    assert!(pixel[2] > 40, "panel shows the captured red: {pixel:?}");
    harness.destroy(masked);
    harness.pump();
    assert_eq!(harness.icon_count(), 0);

    // Depth-32 ARGB icons are captured identically in both labs: the embed
    // parent is depth 32 even when the panel itself uses fake transparency.
    let argb = harness.create_argb_icon("argb");
    harness.dock(argb);
    harness.repaint_spec(argb);
    let image = harness.wait_for_image(0, |image| image.pixel(16, 16).3 > 100);
    assert_eq!(image.pixel(0, 0).3, 0, "transparent ARGB corner");
    let (red, green, blue, alpha) = image.pixel(16, 16);
    assert_eq!((green, blue), (0, 0));
    assert!(red > 200);
    assert!((120..=136).contains(&alpha), "ARGB alpha kept: {alpha}");

    // The captured icon reaches the panel pixmap and blends with the
    // background (fake transparency in this lab).
    let pixel = harness.panel_pixel(0);
    assert!(pixel[2] > 40, "panel shows some red: {pixel:?}");
}

#[test]
fn composited_icon_asb_is_applied() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start_with(|config| {
        config.systray.icon_asb = Asb::new(50, 0, 0);
    });
    let icon = harness.create_masked_icon("asb", 0xff0000);
    harness.dock(icon);
    harness.repaint_spec(icon);
    let image = harness.wait_for_image(0, |image| (120..=136).contains(&image.pixel(16, 16).3));
    let (red, alpha) = (image.pixel(16, 16).0, image.pixel(16, 16).3);
    assert!(red > 200);
    assert!((120..=136).contains(&alpha), "alpha ASB applied: {alpha}");
}

#[test]
fn damage_is_throttled_to_one_capture_per_refresh_period() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("damage", 0x0000ff);
    harness.dock(icon);
    let initial = harness.systray.icon_render_count(0);
    assert!(initial >= 1);

    for step in 0..12 {
        harness.damage_icon(icon, 0xff0000 ^ (step * 0x010101));
        harness.pump_events_only();
    }
    harness.sync_panel();
    assert!(
        harness.systray.icon_render_count(0) <= initial + u64::from(MAX_FAST_REFRESHES),
        "C allows at most max_fast_refreshes fast renders: {} vs {}",
        harness.systray.icon_render_count(0),
        initial
    );
    assert!(harness.systray.icon_render_pending(0));
    assert!(harness.systray.poll_timeout_ms(Instant::now()) <= 50);

    std::thread::sleep(Duration::from_millis(80));
    harness.sync_panel();
    assert!(harness.systray.icon_render_count(0) > initial);
    assert!(!harness.systray.icon_render_pending(0));
}

#[test]
fn hidden_panel_unmaps_and_maps_tray_windows() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("hidden", 0x33aa55);
    harness.dock(icon);
    let parent = harness.systray.icon(0).expect("icon").parent;
    assert!(harness.is_mapped(parent));
    assert!(harness.is_mapped(icon));

    harness.panel.set_hidden(&harness.x11, true).expect("hide");
    harness.sync_panel();
    assert!(!harness.is_mapped(parent), "hidden panel unmaps parent");
    assert!(!harness.is_mapped(icon), "hidden panel unmaps icon");

    harness.panel.set_hidden(&harness.x11, false).expect("show");
    harness.sync_panel();
    assert!(harness.is_mapped(parent));
    assert!(harness.is_mapped(icon));
}

#[test]
fn resize_requests_are_corrected_and_throttled() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("resize", 0x33aa55);
    harness.dock(icon);
    let display = test_display().expect("display");
    let other = connect(&display);
    for _ in 0..6 {
        other
            .conn
            .configure_window(icon, &ConfigureWindowAux::new().width(10).height(10))
            .expect("client resize");
        other.sync().expect("sync resize");
        harness.pump();
        if harness.systray.icon_bad_size_counter(0) >= 3 && harness.systray.icon_resize_pending(0) {
            break;
        }
    }
    assert!(harness.systray.icon_bad_size_counter(0) >= 3);
    assert!(harness.systray.icon_resize_pending(0));

    for _ in 0..24 {
        other
            .conn
            .configure_window(icon, &ConfigureWindowAux::new().width(12).height(12))
            .expect("client resize");
        other.sync().expect("sync resize");
        harness.pump();
        if harness.systray.icon_bad_size_counter(0) >= 10 {
            break;
        }
    }
    assert!(harness.systray.icon_bad_size_counter(0) >= 10);

    // Once the 50 ms timer is already armed at the tenth event, C arms the
    // 5 s timer on the next bad event after that timer fires (change_timer
    // never re-arms an enabled timer). Drain it, then feed one more event.
    std::thread::sleep(Duration::from_millis(70));
    harness.pump();
    other
        .conn
        .configure_window(icon, &ConfigureWindowAux::new().width(12).height(12))
        .expect("client resize");
    other.sync().expect("sync resize");
    harness.pump();
    assert!(harness.systray.poll_timeout_ms(Instant::now()) > 4000);
}

#[test]
fn continuous_bad_resizes_do_not_postpone_the_correction_timer() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("resize-loop", 0x33aa55);
    harness.dock(icon);
    let display = test_display().expect("display");
    let other = connect(&display);
    // A separate client selects StructureNotify so it sees the synthetic
    // ConfigureNotify corrections sent to the icon.
    other
        .conn
        .change_window_attributes(
            icon,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )
        .expect("select configure events")
        .check()
        .expect("configure event mask");
    other.sync().expect("sync listener");

    let mut corrections = 0;
    // C sends three immediate corrections followed by two timer corrections
    // for continuous 10 ms bad-resize traffic, then the 5 s loop delay.
    for _ in 0..120 {
        other
            .conn
            .configure_window(icon, &ConfigureWindowAux::new().width(10).height(10))
            .expect("client resize");
        other.sync().expect("sync resize");
        harness.pump();
        while let Some(event) = other.conn.poll_for_event().expect("poll listener") {
            if let Event::ConfigureNotify(configure) = event
                && configure.window == icon
            {
                corrections += 1;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        corrections >= 5,
        "expected 3 immediate + 2 timer ConfigureNotify corrections, got {corrections}"
    );
}

#[test]
fn configure_notify_with_nonzero_origin_is_a_bad_size() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("origin", 0x33aa55);
    harness.dock(icon);
    let display = test_display().expect("display");
    let other = connect(&display);
    other
        .conn
        .change_window_attributes(
            icon,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )
        .expect("select configure events")
        .check()
        .expect("configure event mask");
    other.sync().expect("sync listener");

    // Moving the icon to a non-zero parent origin must be treated like a bad
    // size (C `systray_reconfigure_event`) and corrected with a synthetic
    // ConfigureNotify at 0,0.
    other
        .conn
        .configure_window(icon, &ConfigureWindowAux::new().x(5).y(5))
        .expect("client move");
    other.sync().expect("sync move");
    harness.pump();

    let mut synthetic = 0;
    while let Some(event) = other.conn.poll_for_event().expect("poll listener") {
        if let Event::ConfigureNotify(configure) = event
            && configure.window == icon
            && configure.x == 0
            && configure.y == 0
        {
            synthetic += 1;
        }
    }
    assert!(
        synthetic >= 1,
        "nonzero icon origin must trigger a synthetic corrected ConfigureNotify"
    );
}

fn client_resource_count(x11: &X11) -> Option<u32> {
    use x11rb::protocol::res;
    res::query_version(&x11.conn, 1, 2).ok()?.reply().ok()?;
    let reply = res::query_client_resources(&x11.conn, x11.conn.setup().resource_id_base)
        .ok()?
        .reply()
        .ok()?;
    Some(reply.types.iter().map(|entry| entry.count).sum())
}

#[test]
fn hiding_before_embed_unmaps_the_parent() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let icon = harness.create_icon("mid-embed", 0x33aa55);
    harness.dock_without_embed(icon);
    assert!(!harness.is_embedded(icon), "icon must not be embedded yet");
    let parent = harness.systray.icon(0).expect("icon entry").parent;
    assert!(harness.is_mapped(parent), "add_icon maps the parent");

    harness.panel.set_hidden(&harness.x11, true).expect("hide");
    harness.sync_panel();
    assert!(
        !harness.is_mapped(parent),
        "hide must unmap a parent whose icon is not embedded yet"
    );
}

#[test]
fn equal_wm_names_keep_creation_order_under_stable_sort() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let first = harness.dock_named("same");
    let second = harness.dock_named("same");
    let third = harness.dock_named("same");
    harness.set_sort(SystraySort::Ascending);
    let order = harness
        .systray
        .icons()
        .iter()
        .map(|icon| icon.icon)
        .collect::<Vec<_>>();
    assert_eq!(order, [first, second, third]);
}

#[test]
fn repeated_capture_and_remove_does_not_leak_x_resources() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start();
    let Some(baseline) = client_resource_count(&harness.x11) else {
        eprintln!("skipping X resource test: RES extension unavailable");
        return;
    };

    for index in 0..12 {
        let icon = harness.create_masked_icon(&format!("cycle-{index}"), 0x00ff00);
        harness.dock(icon);
        harness.repaint_spec(icon);
        harness.pump();
        assert!(harness.systray.icon_image(0).is_some());
        harness.destroy(icon);
        harness.pump();
        assert_eq!(harness.icon_count(), 0);
    }

    harness.x11.sync().expect("sync resources");
    let after = client_resource_count(&harness.x11).expect("resource count");
    assert!(
        after <= baseline + 8,
        "repeated capture/remove leaked X resources: {baseline} -> {after}"
    );
}

#[test]
fn noncomposited_refresh_clears_real_icons() {
    if !lab_display_available() {
        return;
    }
    let mut harness = TrayHarness::start_with(|config| {
        config.panel.disable_transparency = true;
    });
    let icon = harness.create_icon("refresh", 0x33aa55);
    harness.dock(icon);
    let display = test_display().expect("display");
    let other = connect(&display);
    other
        .conn
        .change_window_attributes(
            icon,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::EXPOSURE),
        )
        .expect("select exposure")
        .check()
        .expect("exposure mask");
    other.sync().expect("sync listener");
    // Drop the map-time exposes.
    while other
        .conn
        .poll_for_event()
        .expect("poll listener")
        .is_some()
    {}

    harness.panel.mark_dirty();
    harness.sync_panel();

    let mut exposed = false;
    while let Some(event) = other.conn.poll_for_event().expect("poll listener") {
        if let Event::Expose(expose) = event
            && expose.window == icon
        {
            exposed = true;
        }
    }
    assert!(
        exposed,
        "a non-composited panel refresh must XClearArea real icons"
    );
}
