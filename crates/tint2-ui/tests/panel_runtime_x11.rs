//! X11-gated panel runtime tests. Run with `TINT2_TEST_DISPLAY=:99` and the
//! Xephyr lab running; without a lab the tests skip like the tint2-x11 tests.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tint2_config::{Config, MouseState, Position, TaskState, parse_file};
use tint2_render::IconImage;
use tint2_ui::ExecpView;
use tint2_ui::panel::PanelRuntime;
use tint2_ui::{LauncherSpec, LauncherWidget};
use tint2_x11::{Monitor, X11, get_monitors, is_live_display};
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/configs/panel-buttons.tint2rc"
);

const CLOCK_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/configs/clock.tint2rc"
);

const EXECP_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/configs/execp.tint2rc"
);

const LAUNCHER_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/configs/launcher.tint2rc"
);

const EXECP_ICON: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/icons/icon.png"
);

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn test_lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn test_display() -> Option<String> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping X11 panel test: refusing display '{display}'");
        return None;
    }
    Some(display)
}

fn test_x11() -> Option<Rc<X11>> {
    let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
    let display = test_display()?;
    match X11::connect_to_display(&display) {
        Ok(x11) => Some(Rc::new(x11)),
        Err(error) if explicit => {
            panic!("TINT2_TEST_DISPLAY={display} failed: {error}");
        }
        Err(error) => {
            eprintln!("skipping X11 panel test on {display}: {error}");
            None
        }
    }
}

fn primary_monitor(x11: &X11) -> Monitor {
    get_monitors(x11)
        .ok()
        .and_then(|mut monitors| {
            if monitors.is_empty() {
                None
            } else {
                let index = monitors.iter().position(|monitor| monitor.primary);
                Some(monitors.swap_remove(index.unwrap_or(0)))
            }
        })
        .unwrap_or_else(|| {
            Monitor::new(
                0,
                0,
                i32::from(x11.screen_width),
                i32::from(x11.screen_height),
                true,
            )
        })
}

fn fixture_config(x11: &X11) -> Config {
    let (mut config, _) = parse_file(Path::new(FIXTURE)).expect("fixture parses");
    config.finalize(i32::from(x11.screen_width), i32::from(x11.screen_height));
    config
}

fn build_panel(x11: &Rc<X11>, config: &Config, monitor: &Monitor, snapshot: bool) -> PanelRuntime {
    PanelRuntime::build(
        x11,
        config,
        0,
        std::slice::from_ref(monitor),
        1,
        None,
        snapshot,
    )
    .expect("panel build")
}

fn window_size(x11: &X11, window: u32) -> (i32, i32) {
    let reply = x11
        .conn
        .get_geometry(window)
        .expect("get_geometry request")
        .reply()
        .expect("get_geometry reply");
    (i32::from(reply.width), i32::from(reply.height))
}

fn wait_window_size(x11: &X11, window: u32, width: i32, height: i32) -> bool {
    for _ in 0..100 {
        if window_size(x11, window) == (width, height) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

fn wait_viewable(x11: &X11, window: u32) -> bool {
    use x11rb::protocol::xproto::MapState;
    for _ in 0..300 {
        if let Ok(cookie) = x11.conn.get_window_attributes(window)
            && let Ok(attributes) = cookie.reply()
            && attributes.map_state == MapState::VIEWABLE
        {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

fn image(x11: &X11, drawable: u32, width: i32, height: i32) -> Vec<u8> {
    x11.conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            drawable,
            0,
            0,
            u16::try_from(width).expect("width"),
            u16::try_from(height).expect("height"),
            u32::MAX,
        )
        .expect("get_image request")
        .reply()
        .expect("get_image reply")
        .data
}

#[test]
fn clock_panel_renders_formatted_text() {
    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let monitor = primary_monitor(&x11);
    let (mut config, _) = parse_file(Path::new(CLOCK_FIXTURE)).expect("clock fixture parses");
    config.finalize(i32::from(x11.screen_width), i32::from(x11.screen_height));
    config.clock.time1_timezone = Some("UTC".to_owned());
    config.clock.time2_timezone = Some("UTC".to_owned());
    config.clock.tooltip_timezone = Some("UTC".to_owned());
    config.clock.tooltip_format = Some("%S".to_owned());
    let mut runtime = build_panel(&x11, &config, &monitor, true);

    let clock_id = runtime.objects.clock.expect("clock area");
    assert!(runtime.area[clock_id].on_screen);
    let clock = runtime.clock.as_ref().expect("clock widget");
    assert!(!clock.line1().is_empty(), "clock text must exist at build");

    runtime.update_clock(0);
    runtime.layout(&config);
    let clock = runtime.clock.as_ref().expect("clock widget");
    assert!(!clock.line2().is_empty(), "line 2 must be formatted");
    assert!(clock.time1_posy < clock.time2_posy);
    runtime.render(&x11, &config, true).expect("clock render");
    x11.sync().expect("sync");
    let pixmap = runtime.temp_pixmap().expect("temp pixmap");
    let (width, height) = runtime.temp_pixmap_size();
    let first = image(&x11, pixmap, width, height);

    // A tooltip-only change across a second keeps the lines, so it must not
    // request a resize or dirty the panel.
    assert_eq!(runtime.clock.as_ref().expect("clock").tooltip_text, "00");
    assert!(!runtime.update_clock(1));
    assert_eq!(runtime.clock.as_ref().expect("clock").tooltip_text, "01");
    assert_eq!(runtime.clock.as_ref().expect("clock").line1(), "00:00");
    assert!(!runtime.area[clock_id].resize_needed);
    assert!(!runtime.is_dirty());

    // One hour later the formatted line changes; the panel pixels must too.
    assert!(runtime.update_clock(3600));
    runtime.layout(&config);
    runtime.render(&x11, &config, true).expect("clock render 2");
    x11.sync().expect("sync");
    let pixmap = runtime.temp_pixmap().expect("temp pixmap");
    let (width, height) = runtime.temp_pixmap_size();
    let second = image(&x11, pixmap, width, height);
    assert_ne!(first, second, "clock text did not reach the panel pixmap");
    runtime.close();
}

#[test]
fn build_render_shrink_hide_show_close_and_rebuild() {
    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let monitor = primary_monitor(&x11);
    let mut config = fixture_config(&x11);
    config.panel.shrink = true;
    config.panel.autohide = true;

    let mut runtime = build_panel(&x11, &config, &monitor, false);
    let window = runtime.window.window;
    let visible_size = (runtime.placement.width, runtime.placement.height);
    assert!(wait_window_size(
        &x11,
        window,
        visible_size.0,
        visible_size.1
    ));
    runtime.render(&x11, &config, true).expect("first render");
    x11.sync().expect("sync");

    assert!(runtime.shrink(&x11, &config).expect("shrink"));
    runtime.render(&x11, &config, true).expect("shrink render");
    x11.sync().expect("sync");
    assert!(runtime.placement.width < visible_size.0);
    assert!(wait_window_size(
        &x11,
        window,
        runtime.placement.width,
        runtime.placement.height
    ));
    assert_eq!(
        runtime.placement.x,
        monitor.x + (monitor.width - runtime.placement.width) / 2
    );

    runtime.set_hidden(&x11, true).expect("hide");
    runtime.render(&x11, &config, true).expect("hidden render");
    x11.sync().expect("sync");
    assert!(runtime.is_hidden());
    assert!(runtime.hidden_pixmap().is_some());
    assert!(wait_window_size(
        &x11,
        window,
        runtime.placement.hidden_width,
        runtime.placement.hidden_height
    ));

    runtime.set_hidden(&x11, false).expect("show");
    runtime.render(&x11, &config, true).expect("show render");
    x11.sync().expect("sync");
    assert!(!runtime.is_hidden());
    assert!(runtime.hidden_pixmap().is_none());
    assert!(wait_window_size(
        &x11,
        window,
        runtime.placement.width,
        runtime.placement.height
    ));
    // Capture the pixmap id of the *final* render (shrink recreated it).
    let temp_pixmap = runtime.temp_pixmap().expect("final temp pixmap");

    runtime.close();
    x11.sync().expect("sync");
    assert!(
        x11.conn
            .get_geometry(window)
            .expect("request")
            .reply()
            .is_err(),
        "window must be destroyed by close"
    );
    assert!(
        x11.conn
            .get_geometry(temp_pixmap)
            .expect("request")
            .reply()
            .is_err(),
        "temp pixmap must be freed by close"
    );
    runtime.close();

    let mut rebuilt = build_panel(&x11, &config, &monitor, false);
    let rebuilt_window = rebuilt.window.window;
    rebuilt.render(&x11, &config, true).expect("rebuild render");
    rebuilt.close();
    x11.sync().expect("sync");
    assert!(
        x11.conn
            .get_geometry(rebuilt_window)
            .expect("request")
            .reply()
            .is_err(),
        "rebuilt panel must be destroyed by close"
    );
}

#[test]
fn shrink_and_close_while_hidden() {
    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let monitor = primary_monitor(&x11);
    let mut config = fixture_config(&x11);
    config.panel.autohide = true;
    config.panel.shrink = false;

    let mut runtime = build_panel(&x11, &config, &monitor, false);
    let window = runtime.window.window;
    let full_width = runtime.placement.width;
    runtime.render(&x11, &config, true).expect("visible render");
    x11.sync().expect("sync");
    runtime.set_hidden(&x11, true).expect("hide");
    runtime.render(&x11, &config, true).expect("hidden render");
    x11.sync().expect("sync");
    assert!(runtime.is_hidden());
    assert!(wait_window_size(
        &x11,
        window,
        runtime.placement.hidden_width,
        runtime.placement.hidden_height
    ));

    // Shrink while the window is in its hidden strip state.
    config.panel.shrink = true;
    assert!(runtime.shrink(&x11, &config).expect("hidden shrink"));
    assert!(runtime.placement.width < full_width);
    assert_eq!(runtime.placement.hidden_width, runtime.placement.width);
    assert_eq!(runtime.placement.hidden_height, 5);
    runtime
        .render(&x11, &config, true)
        .expect("hidden shrink render");
    x11.sync().expect("sync");
    assert!(wait_window_size(
        &x11,
        window,
        runtime.placement.hidden_width,
        runtime.placement.hidden_height
    ));
    assert!(runtime.is_hidden());

    // Closing a hidden panel frees the hidden pixmap and window.
    let hidden_pixmap = runtime.hidden_pixmap().expect("hidden pixmap");
    let temp_pixmap = runtime.temp_pixmap().expect("temp pixmap");
    runtime.close();
    x11.sync().expect("sync");
    assert!(
        x11.conn
            .get_geometry(hidden_pixmap)
            .expect("request")
            .reply()
            .is_err(),
        "hidden pixmap must be freed by close"
    );
    assert!(
        x11.conn
            .get_geometry(temp_pixmap)
            .expect("request")
            .reply()
            .is_err(),
        "temp pixmap must be freed by close"
    );
    assert!(
        x11.conn
            .get_geometry(window)
            .expect("request")
            .reply()
            .is_err(),
        "window must be destroyed by close"
    );
}

#[test]
fn drop_without_close_frees_window_and_pixmaps() {
    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let monitor = primary_monitor(&x11);
    let config = fixture_config(&x11);

    let runtime = build_panel(&x11, &config, &monitor, false);
    let window = runtime.window.window;
    let mut runtime = runtime;
    runtime.render(&x11, &config, true).expect("render");
    x11.sync().expect("sync");
    let temp_pixmap = runtime.temp_pixmap().expect("temp pixmap");
    drop(runtime);
    x11.sync().expect("sync");

    assert!(
        x11.conn
            .get_geometry(window)
            .expect("request")
            .reply()
            .is_err(),
        "Drop must destroy the panel window"
    );
    assert!(
        x11.conn
            .get_geometry(temp_pixmap)
            .expect("request")
            .reply()
            .is_err(),
        "Drop must free the temp pixmap"
    );
}

#[test]
fn snapshot_reuses_the_window_temp_pixmap_and_close_frees_it() {
    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let monitor = primary_monitor(&x11);
    let config = fixture_config(&x11);

    let mut runtime = build_panel(&x11, &config, &monitor, true);
    let placement_size = (runtime.placement.width, runtime.placement.height);
    let pixmap = runtime.temp_pixmap().expect("snapshot temp pixmap");
    assert_eq!(runtime.temp_pixmap_size(), placement_size);
    assert!(
        runtime.window.temp_pixmap.is_none(),
        "PanelWindow pixmap ownership must move into PanelRuntime"
    );

    runtime
        .render(&x11, &config, true)
        .expect("snapshot render");
    assert_eq!(runtime.temp_pixmap(), Some(pixmap));
    runtime
        .render(&x11, &config, true)
        .expect("second snapshot render");
    assert_eq!(
        runtime.temp_pixmap(),
        Some(pixmap),
        "snapshot render must not allocate a second pixmap"
    );

    runtime.close();
    x11.sync().expect("sync");
    assert!(
        x11.conn
            .get_geometry(pixmap)
            .expect("request")
            .reply()
            .is_err(),
        "snapshot temp pixmap must be freed by close"
    );
    runtime.close();
}

#[test]
fn hidden_strip_pixels_match_visible_edge_for_all_positions() {
    use tint2_ui::render::hidden_strip_offset;

    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    // Let a previous panel's destroy/map requests settle before mapping a WM
    // managed dock window on the shared lab display.
    x11.sync().expect("sync before panel visibility test");
    std::thread::sleep(std::time::Duration::from_millis(50));
    let monitor = primary_monitor(&x11);

    for (position, horizontal) in [
        (Position::TOP | Position::CENTER, true),
        (Position::BOTTOM | Position::CENTER, true),
        (Position::LEFT | Position::CENTER, false),
        (Position::RIGHT | Position::CENTER, false),
    ] {
        let mut config = fixture_config(&x11);
        config.panel.horizontal = horizontal;
        config.panel.position = position;
        config.panel.margin_x = 0;
        config.panel.margin_y = 0;
        config.panel.fractional_width = false;
        config.panel.fractional_height = false;
        config.panel.shrink = false;
        config.panel.autohide = true;
        if horizontal {
            config.panel.width = 600;
            config.panel.height = 40;
        } else {
            // First token is the long side and second the thickness.
            config.panel.width = 200;
            config.panel.height = 40;
        }

        let mut runtime = build_panel(&x11, &config, &monitor, false);
        let window = runtime.window.window;
        let visible_width = runtime.placement.width;
        let visible_height = runtime.placement.height;
        runtime.render(&x11, &config, true).expect("visible render");
        x11.sync().expect("sync");
        assert!(wait_window_size(
            &x11,
            window,
            visible_width,
            visible_height
        ));
        assert!(wait_viewable(&x11, window), "visible panel is not viewable");
        // Repaint at the final mapped geometry; the WM resize clears the
        // window after the first explicit render.
        runtime
            .render(&x11, &config, true)
            .expect("visible repaint");
        x11.sync().expect("sync");
        let visible = image(&x11, window, visible_width, visible_height);

        runtime.set_hidden(&x11, true).expect("hide");
        runtime.render(&x11, &config, true).expect("hidden render");
        x11.sync().expect("sync");
        let hidden_width = runtime.placement.hidden_width;
        let hidden_height = runtime.placement.hidden_height;
        assert!(wait_window_size(&x11, window, hidden_width, hidden_height));
        // The WM applies the hidden size asynchronously; repaint once at the
        // final geometry, like an Expose after the resize.
        runtime.render(&x11, &config, true).expect("hidden repaint");
        x11.sync().expect("sync");
        assert!(wait_viewable(&x11, window), "hidden panel is not viewable");
        let hidden = image(&x11, window, hidden_width, hidden_height);

        let (offset_x, offset_y) = hidden_strip_offset(&runtime.placement);
        assert_strip_matches(
            &visible,
            visible_width,
            visible_height,
            &hidden,
            hidden_width,
            hidden_height,
            offset_x,
            offset_y,
        );

        runtime.set_hidden(&x11, false).expect("show");
        runtime.render(&x11, &config, true).expect("show render");
        x11.sync().expect("sync");
        assert!(wait_window_size(
            &x11,
            window,
            visible_width,
            visible_height
        ));
        runtime.close();
        x11.sync().expect("sync after close");
    }
}

#[test]
fn execp_panel_updates_visibility_layout_and_render() {
    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let monitor = primary_monitor(&x11);
    let (mut config, _) = parse_file(Path::new(EXECP_FIXTURE)).expect("execp fixture parses");
    config.finalize(i32::from(x11.screen_width), i32::from(x11.screen_height));
    // Exercise the cache_icon=0 path: a new decoding of the same path with
    // different pixels must dirty the panel.
    config.execps[2].cache_icon = false;
    let mut runtime = build_panel(&x11, &config, &monitor, true);

    let icon = IconImage::load_natural(Path::new(EXECP_ICON)).expect("fixture icon loads");
    let views = vec![
        ExecpView {
            config_index: 0,
            on_screen: true,
            text: "plain text".to_owned(),
            ..ExecpView::default()
        },
        ExecpView {
            config_index: 1,
            on_screen: true,
            text: "<b>bold</b> <span foreground=\"#ff0000\">red</span>".to_owned(),
            ..ExecpView::default()
        },
        ExecpView {
            config_index: 2,
            on_screen: true,
            text: "with icon".to_owned(),
            icon: Some(Arc::new(icon)),
            icon_path: Some(EXECP_ICON.to_owned()),
        },
    ];
    assert!(runtime.update_execps(&config, &views));
    runtime.layout(&config);

    assert_eq!(runtime.objects.execps.len(), 3);
    let mut previous_right = 0;
    for &id in &runtime.objects.execps {
        let area = &runtime.area[id];
        assert!(area.on_screen, "execp area {id} is visible");
        assert_eq!(area.x, previous_right);
        assert!(area.width > 0);
        assert_eq!(area.height, 40);
        previous_right = area.x + area.width;
    }
    let icon_widget = runtime
        .execps
        .iter()
        .find(|widget| widget.config_index == 2)
        .expect("icon widget");
    assert_eq!(
        (icon_widget.layout.icon_w, icon_widget.layout.icon_h),
        (20, 20)
    );
    assert_eq!(
        icon_widget.layout.text_x,
        icon_widget.layout.icon_x + 20 + 8
    );

    runtime
        .render(&x11, &config, true)
        .expect("execp panel renders");
    assert!(!runtime.is_dirty());

    // Same text and path, different decoded pixels: with cache_icon=0 the
    // frontend adopts the new image and marks the panel dirty.
    let mut recolored = views.clone();
    let icon_view = recolored
        .iter_mut()
        .find(|view| view.config_index == 2)
        .expect("icon view");
    icon_view.icon = Some(Arc::new(IconImage {
        width: 16,
        height: 16,
        pixels: [0, 0, 255, 255].repeat(16 * 16),
    }));
    assert!(runtime.update_execps(&config, &recolored));
    assert!(runtime.is_dirty());

    // Empty output hides every executor and excludes it from layout again.
    let empty = vec![
        ExecpView {
            config_index: 0,
            on_screen: true,
            ..ExecpView::default()
        },
        ExecpView {
            config_index: 1,
            on_screen: true,
            ..ExecpView::default()
        },
        ExecpView {
            config_index: 2,
            on_screen: true,
            ..ExecpView::default()
        },
    ];
    runtime.update_execps(&config, &empty);
    runtime.layout(&config);
    for &id in &runtime.objects.execps {
        assert!(!runtime.area[id].on_screen);
    }
}

#[test]
fn launcher_install_and_reload_keep_area_count_and_hide_failures() {
    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let monitor = primary_monitor(&x11);
    let (mut config, _) = parse_file(Path::new(LAUNCHER_FIXTURE)).expect("launcher fixture");
    config.finalize(i32::from(x11.screen_width), i32::from(x11.screen_height));
    let mut panel = build_panel(&x11, &config, &monitor, false);
    let spec = LauncherSpec {
        config_path: "one.desktop".to_owned(),
        source_path: PathBuf::from(OsString::from_vec(b"bad\xff.desktop".to_vec())),
        cmd: "one".to_owned(),
        icon_name: "application-x-executable".to_owned(),
        tooltip: "One".to_owned(),
        on_screen: true,
        ..LauncherSpec::default()
    };
    let second = LauncherSpec {
        config_path: "two.desktop".to_owned(),
        cmd: "two".to_owned(),
        icon_name: "application-x-executable".to_owned(),
        tooltip: "Two".to_owned(),
        on_screen: true,
        ..LauncherSpec::default()
    };
    panel.install_launcher(&config, &[spec.clone(), second.clone()], None);
    let launcher = panel.launcher.as_ref().expect("launcher installed");
    assert_eq!(launcher.icons.len(), 2);
    assert_eq!(
        launcher.icons[0].source_path,
        PathBuf::from(OsString::from_vec(b"bad\xff.desktop".to_vec()))
    );
    let launcher_area = panel.objects.launcher.expect("launcher area");
    assert!(panel.area[launcher_area].on_screen);

    panel.hide_launcher_icon(&config, 0);
    assert_eq!(
        panel.launcher.as_ref().unwrap().icons[0].cmd,
        "one",
        "click reload failure keeps the stale command"
    );

    panel.reload_launcher_icons(&config, &[None, Some(second)], None);
    let launcher = panel.launcher.as_ref().unwrap();
    assert_eq!(launcher.icons.len(), 2, "reload keeps the icon areas");
    assert!(!launcher.icons[0].on_screen);
    assert!(
        launcher.icons[0].cmd.is_empty(),
        "theme reload clears the failed icon command"
    );
    assert!(!panel.area[launcher.icons[0].area_id].on_screen);
    assert!(launcher.icons[1].on_screen);
    assert!(panel.area[launcher_area].on_screen);

    let mut empty = build_panel(&x11, &config, &monitor, false);
    empty.install_launcher(&config, &[], None);
    let launcher: &LauncherWidget = empty.launcher.as_ref().expect("empty launcher");
    assert!(!launcher.has_configured_icons());
    assert_eq!(launcher.icons.len(), 0);
    assert!(!empty.area[empty.objects.launcher.unwrap()].on_screen);
}

#[allow(clippy::too_many_arguments)]
fn assert_strip_matches(
    visible: &[u8],
    visible_width: i32,
    visible_height: i32,
    hidden: &[u8],
    hidden_width: i32,
    hidden_height: i32,
    offset_x: i32,
    offset_y: i32,
) {
    let visible_bytes = usize::try_from(visible_width * visible_height).expect("visible pixels");
    let hidden_bytes = usize::try_from(hidden_width * hidden_height).expect("hidden pixels");
    assert_eq!(visible.len() % visible_bytes, 0, "packed visible image");
    assert_eq!(hidden.len() % hidden_bytes, 0, "packed hidden image");
    let bpp = visible.len() / visible_bytes;
    assert_eq!(hidden.len() / hidden_bytes, bpp, "same bytes per pixel");
    let visible_stride = usize::try_from(visible_width).expect("width") * bpp;
    let hidden_stride = usize::try_from(hidden_width).expect("width") * bpp;
    let row_bytes = usize::try_from(hidden_width).expect("width") * bpp;
    let offset = (usize::try_from(offset_y).expect("y") * visible_stride)
        + usize::try_from(offset_x).expect("x") * bpp;
    for row in 0..usize::try_from(hidden_height).expect("height") {
        let visible_start = offset + row * visible_stride;
        let hidden_start = row * hidden_stride;
        assert_eq!(
            &hidden[hidden_start..hidden_start + row_bytes],
            &visible[visible_start..visible_start + row_bytes],
            "hidden strip row {row}"
        );
    }
}

fn taskbar_config(desktops: usize, items: &str, horizontal: bool) -> Config {
    let mut config = Config::default_tint2();
    config.panel.items = items.to_owned();
    config.panel.items_set = true;
    config.panel.width = 600;
    config.panel.height = 40;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.padding_xlr = 0;
    config.panel.padding_y = 0;
    config.panel.padding_x = 0;
    config.panel.horizontal = horizontal;
    config.panel.background = 0;
    config.taskbar.mode = tint2_config::TaskbarMode::MultiDesktop;
    config.taskbar.distribute_size = true;
    config.taskbar.alignment = tint2_config::Alignment::Left;
    config.taskbar.padding_xlr = 0;
    config.taskbar.padding_y = 0;
    config.taskbar.padding_x = 0;
    config.taskbar.background = [0, 0];
    config.taskbar.background_name = [0, 0];
    config.taskbar.name.enabled = false;
    let _ = desktops;
    config
}

fn specs(counts: &[usize], base: u32) -> Vec<Vec<tint2_ui::TaskSpec>> {
    counts
        .iter()
        .enumerate()
        .map(|(desktop, &count)| {
            (0..count)
                .map(|task| tint2_ui::TaskSpec {
                    window: base + (desktop * 100 + task) as u32,
                    title: format!("Task {base}-{desktop}-{task}"),
                    application: "test".to_owned(),
                    desktop: desktop as u32,
                    monitor: 0,
                    state: tint2_config::TaskState::Normal,
                    urgent_tick: 0,
                    rect: tint2_core::geometry::Rect::default(),
                    last_activation: None,
                    icon: None,
                    icon_sizes: Vec::new(),
                    mean_color: tint2_config::Color::TRANSPARENT,
                })
                .collect()
        })
        .collect()
}

fn build_taskbar_panel(
    x11: &Rc<X11>,
    config: &Config,
    monitor: &Monitor,
    desktops: usize,
) -> PanelRuntime {
    PanelRuntime::build(
        x11,
        config,
        0,
        std::slice::from_ref(monitor),
        desktops,
        None,
        true,
    )
    .expect("taskbar panel build")
}

#[test]
fn distribute_taskbar_apply_marks_panel_and_is_idempotent() {
    let Some(x11) = test_x11() else {
        return;
    };
    let _lock = test_lock();
    let monitor = primary_monitor(&x11);
    let config = taskbar_config(2, "T", true);
    let names = vec!["1".to_owned(), "2".to_owned()];
    let mut panel = build_taskbar_panel(&x11, &config, &monitor, 2);
    let widths = |panel: &PanelRuntime| -> Vec<i32> {
        panel
            .objects
            .taskbars
            .iter()
            .map(|&id| panel.area[id].width)
            .collect()
    };

    assert!(panel.apply_taskbars(&config, &specs(&[2, 1], 1), &names, 0, 1, 0));
    assert_eq!(widths(&panel), vec![400, 200]);

    // Add one task to desktop 0: the panel root must be marked so the
    // distribute-size pass reruns without a caller-forced relayout.
    assert!(panel.apply_taskbars(&config, &specs(&[3, 1], 1), &names, 0, 1, 0));
    assert_eq!(widths(&panel), vec![450, 150]);

    assert!(panel.apply_taskbars(&config, &specs(&[2, 1], 1), &names, 0, 1, 0));
    assert_eq!(widths(&panel), vec![400, 200]);

    // Second identical apply is a no-op and keeps the geometry.
    assert!(!panel.apply_taskbars(&config, &specs(&[2, 1], 1), &names, 0, 1, 0));
    assert_eq!(widths(&panel), vec![400, 200]);
    panel.close();
}

#[test]
fn repeated_taskbar_growth_inserts_desktops_per_t_occurrence() {
    let Some(x11) = test_x11() else {
        return;
    };
    let _lock = test_lock();
    let monitor = primary_monitor(&x11);
    let config = taskbar_config(2, "TT", true);
    let mut panel = build_taskbar_panel(&x11, &config, &monitor, 2);
    let taskbar_ids = panel.objects.taskbars.clone();
    assert_eq!(
        panel.area[panel.panel_area].children,
        vec![
            taskbar_ids[0],
            taskbar_ids[1],
            taskbar_ids[0],
            taskbar_ids[1]
        ]
    );

    let names: Vec<String> = (0..3).map(|index| (index + 1).to_string()).collect();
    panel.apply_taskbars(&config, &specs(&[1, 1, 1], 1), &names, 0, 1, 0);
    assert_eq!(panel.objects.taskbars.len(), 3);
    let new = panel.objects.taskbars[2];
    assert_eq!(
        panel.area[panel.panel_area].children,
        vec![
            taskbar_ids[0],
            taskbar_ids[1],
            new,
            taskbar_ids[0],
            taskbar_ids[1],
            new
        ]
    );

    // Shrinking hides the extra desktop taskbar without removing its area and
    // publishes the removed desktop's windows for icon-geometry deletion.
    panel.apply_taskbars(&config, &specs(&[1, 1], 1), &names[..2], 0, 1, 0);
    let state = panel.taskbars.as_ref().unwrap();
    assert_eq!(state.taskbars.len(), 2);
    assert!(!panel.area[new].on_screen);
    assert!(
        state.removed_windows.contains(&201),
        "desktop-shrink removals must be queued: {:?}",
        state.removed_windows
    );
    // The queue is cleared at the next panel apply, not by sync_tasks.
    panel.apply_taskbars(&config, &specs(&[1, 1], 1), &names[..2], 0, 1, 0);
    assert!(panel.taskbars.as_ref().unwrap().removed_windows.is_empty());
    panel.close();
}

#[test]
fn visibility_change_marks_panel_for_distribute_size() {
    let Some(x11) = test_x11() else {
        return;
    };
    let _lock = test_lock();
    let monitor = primary_monitor(&x11);
    let mut config = taskbar_config(2, "T", true);
    config.taskbar.hide_inactive_tasks = true;
    let names = vec!["1".to_owned(), "2".to_owned()];
    let mut panel = build_taskbar_panel(&x11, &config, &monitor, 2);
    let widths = |panel: &PanelRuntime| -> Vec<i32> {
        panel
            .objects
            .taskbars
            .iter()
            .map(|&id| panel.area[id].width)
            .collect()
    };

    let mut current = specs(&[2, 1], 1);
    current[0][0].state = tint2_config::TaskState::Active;
    current[1][0].state = tint2_config::TaskState::Active;
    panel.apply_taskbars(&config, &current, &names, 0, 1, 0);
    assert_eq!(widths(&panel), vec![300, 300]);

    // Hiding/filtering the second desktop-0 task changes the visible task
    // counts; apply_visibility must mark the panel so distribute reruns.
    current[0][1].state = tint2_config::TaskState::Active;
    panel.apply_taskbars(&config, &current, &names, 0, 1, 0);
    assert_eq!(widths(&panel), vec![400, 200]);

    current[0][1].state = tint2_config::TaskState::Normal;
    panel.apply_taskbars(&config, &current, &names, 0, 1, 0);
    assert_eq!(widths(&panel), vec![300, 300]);
    panel.close();
}

#[test]
fn vertical_fractional_panel_applies_task_template_geometry() {
    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/configs/taskbar-scale-padding.tint2rc"
    );
    let Some(x11) = test_x11() else {
        return;
    };
    let _lock = test_lock();
    let (mut config, _) = parse_file(Path::new(FIXTURE)).expect("scale-padding fixture");
    config.finalize(i32::from(x11.screen_width), i32::from(x11.screen_height));
    config.panel.horizontal = false;
    let monitor = primary_monitor(&x11);
    let mut panel = build_taskbar_panel(&x11, &config, &monitor, 1);
    panel.apply_taskbars(&config, &specs(&[1], 1), &["1".to_owned()], 0, 1, 0);
    let state = panel.taskbars.as_ref().unwrap();
    let task_area = *state.task_areas.values().next().expect("task area");
    let taskbar = panel.objects.taskbars[0];
    assert_eq!((panel.area[taskbar].x, panel.area[taskbar].width), (4, 52));
    assert_eq!(
        (panel.area[task_area].x, panel.area[task_area].width),
        (10, 40)
    );
    panel.close();
}

#[test]
fn task_area_churn_reuses_tombstones() {
    let Some(x11) = test_x11() else {
        return;
    };
    let _lock = test_lock();
    let monitor = primary_monitor(&x11);
    let config = taskbar_config(1, "T", true);
    let mut panel = build_taskbar_panel(&x11, &config, &monitor, 1);
    let taskbar = panel.objects.taskbars[0];
    let mut previous_area = None;
    for window in (0x5000..).take(8) {
        panel.apply_taskbars(&config, &specs(&[1], window), &["1".to_owned()], 0, 1, 0);
        let state = panel.taskbars.as_ref().unwrap();
        let area = *state.task_areas.values().next().unwrap();
        if let Some(previous) = previous_area {
            assert_eq!(area, previous, "task area should be reused");
        }
        previous_area = Some(area);
    }
    let task_areas = panel.area[taskbar]
        .children
        .iter()
        .filter(|&&child| {
            matches!(
                panel.area[child].kind,
                tint2_ui::kind::AreaKind::Task { .. }
            )
        })
        .count();
    assert_eq!(task_areas, 1, "task churn must not grow the arena");
    panel.close();
}

#[test]
fn task_buttons_render_normal_active_iconified_and_hover_states() {
    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/configs/tasks.tint2rc"
    );
    let Some(x11) = test_x11() else {
        return;
    };
    let _lock = test_lock();
    let monitor = primary_monitor(&x11);
    let (mut config, _) = parse_file(Path::new(FIXTURE)).expect("tasks fixture parses");
    config.finalize(i32::from(x11.screen_width), i32::from(x11.screen_height));
    let mut panel = build_panel(&x11, &config, &monitor, true);

    let mut normal_specs = specs(&[2], 1);
    normal_specs[0][0].title = "Normal task with a medium title".to_owned();
    normal_specs[0][1].title = "Active task with a medium title".to_owned();
    panel.apply_taskbars(&config, &normal_specs, &["1".to_owned()], 0, 1, 0);
    panel
        .render(&x11, &config, true)
        .expect("normal task render");
    x11.sync().expect("sync");
    let (width, height) = panel.temp_pixmap_size();
    let normal = image(
        &x11,
        panel.temp_pixmap().expect("temp pixmap"),
        width,
        height,
    );
    let state = panel.taskbars.as_ref().expect("taskbar state");
    assert_eq!(state.views.len(), 2);
    let areas: Vec<_> = state.task_areas.values().copied().collect();
    assert_eq!(areas.len(), 2);
    for &area in &areas {
        assert!(panel.area[area].width > 0 && panel.area[area].height > 0);
    }

    let mut active_specs = normal_specs.clone();
    active_specs[0][1].state = TaskState::Active;
    panel.apply_taskbars(&config, &active_specs, &["1".to_owned()], 0, 1, 0);
    panel
        .render(&x11, &config, true)
        .expect("active task render");
    x11.sync().expect("sync");
    let active = image(
        &x11,
        panel.temp_pixmap().expect("temp pixmap"),
        width,
        height,
    );
    assert_ne!(normal, active, "active background/font must reach pixels");

    let mut iconified_specs = normal_specs.clone();
    iconified_specs[0][1].state = TaskState::Iconified;
    panel.apply_taskbars(&config, &iconified_specs, &["1".to_owned()], 0, 1, 0);
    panel
        .render(&x11, &config, true)
        .expect("iconified task render");
    x11.sync().expect("sync");
    let iconified = image(
        &x11,
        panel.temp_pixmap().expect("temp pixmap"),
        width,
        height,
    );
    assert_ne!(normal, iconified, "iconified font color must reach pixels");

    // Hover feedback only changes pixels when mouse_effects is on (default).
    panel.apply_taskbars(&config, &normal_specs, &["1".to_owned()], 0, 1, 0);
    let area = *panel
        .taskbars
        .as_ref()
        .expect("taskbar state")
        .task_areas
        .values()
        .next()
        .expect("task area");
    let center_x = panel.area[area].x + panel.area[area].width / 2;
    let center_y = panel.area[area].y + panel.area[area].height / 2;
    assert!(panel.set_task_mouse(&config, center_x, center_y, MouseState::Over));
    panel
        .render(&x11, &config, true)
        .expect("hover task render");
    x11.sync().expect("sync");
    let hover = image(
        &x11,
        panel.temp_pixmap().expect("temp pixmap"),
        width,
        height,
    );
    assert_ne!(normal, hover, "hover background must reach pixels");
    panel.close();
}

#[test]
fn vertical_multi_task_renders_with_template_text_height() {
    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/configs/tasks.tint2rc"
    );
    let Some(x11) = test_x11() else {
        return;
    };
    let _lock = test_lock();
    let monitor = primary_monitor(&x11);
    let (mut config, _) = parse_file(Path::new(FIXTURE)).expect("tasks fixture parses");
    config.finalize(i32::from(x11.screen_width), i32::from(x11.screen_height));
    config.panel.horizontal = false;
    config.panel.position = tint2_config::Position::TOP | tint2_config::Position::LEFT;
    config.panel.width = 200;
    config.panel.height = 42;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.padding_xlr = 0;
    config.panel.padding_y = 0;
    config.panel.background = 1;
    config.taskbar.padding_xlr = 0;
    config.taskbar.padding_y = 0;
    config.taskbar.padding_x = 4;
    config.taskbar.background = [0; tint2_config::TaskbarState::COUNT];
    config.task.icon = false;
    config.task.maximum_height = 200;
    config.task.padding_y = 4;
    config.task.padding_xlr = 6;
    config.task.padding_x = 6;
    let mut panel = build_panel(&x11, &config, &monitor, true);
    panel.apply_taskbars(&config, &specs(&[3], 1), &["1".to_owned()], 0, 1, 0);
    panel
        .render(&x11, &config, true)
        .expect("vertical task render");
    x11.sync().expect("sync");
    let state = panel.taskbars.as_ref().expect("taskbar state");
    assert_eq!(state.task_text_area_height, 200);
    assert_eq!(state.task_text_height, 192);
    let mut heights = Vec::new();
    for id in &state.taskbars[0].tasks {
        let area = *state.task_areas.get(id).expect("task area");
        let view = state.view_for_area(area).expect("task view");
        heights.push(panel.area[area].height);
        assert_eq!(view.text_layout_height, 192);
        assert_eq!(view.text_y, (200 - view.text_height) / 2);
    }
    assert_eq!(heights, vec![64, 64, 64]);
    panel.close();
}
