//! Tooltip geometry and override-redirect window tests.
//!
//! The pure metrics/position tests always run. The X11 test skips unless
//! `TINT2_TEST_DISPLAY` (or a non-`:0` `$DISPLAY`) points at the Xephyr lab.

use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tint2_config::{Background, Color};
use tint2_render::FontSpec;
use tint2_ui::{
    TooltipMetrics, TooltipStyle, TooltipWindow, tooltip_clamp, tooltip_geometry, tooltip_position,
};
use tint2_x11::{Monitor, PanelPlacement, PanelPosition, X11, create_colormap, is_live_display};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{Colormap, ConnectionExt as _, ImageFormat, MapState};

#[test]
fn wrap_width_is_capped_at_two_thirds_of_monitor() {
    let m = TooltipMetrics::test_with_sample_width(50, 24); // "1234567890abcdef" at scale 1
    assert_eq!(m.max_width(1920, None), 250); // min(sample*5, 2/3 monitor)
    assert_eq!(m.max_width(1920, Some(300)), 300); // image width wins when larger
    assert_eq!(m.max_width(300, None), 200, "2/3 of a narrow monitor wins");
}

#[test]
fn position_above_bottom_panel_and_below_top_panel() {
    let p = PanelPlacement::test_bottom(1920, 1080, 30);
    let (_, y) = tooltip_position(&p, 100, 1040, 200, 30, 120, 40, true, false);
    assert_eq!(y, 1080 - 30 - 40);
    let p = PanelPlacement::test_top(1920, 1080, 30);
    let (_, y) = tooltip_position(&p, 100, 0, 200, 30, 120, 40, true, false);
    assert_eq!(y, 30);
}

#[test]
fn horizontal_position_starts_at_the_area_third_capped_at_22() {
    let p = PanelPlacement::test_top(1920, 1080, 30);
    let (x, _) = tooltip_position(&p, 100, 0, 200, 30, 120, 40, true, false);
    assert_eq!(x, 100 + 22);
    let (x, _) = tooltip_position(&p, 100, 0, 30, 30, 120, 40, true, false);
    assert_eq!(x, 100 + 10);
}

#[test]
fn vertical_panels_flip_side_and_center_on_first_show() {
    let mut p = PanelPlacement::test_top(800, 600, 30);
    p.horizontal = false;
    p.width = 30;
    p.height = 600;
    p.position = PanelPosition::LEFT | PanelPosition::TOP;

    let (x, y) = tooltip_position(&p, 0, 100, 30, 200, 120, 40, false, false);
    assert_eq!(x, 30, "left panel places the tooltip to its right");
    assert_eq!(y, 200);
    let (_, y) = tooltip_position(&p, 0, 100, 30, 200, 120, 40, false, true);
    assert_eq!(y, 180, "first show centers the tooltip vertically");

    p.x = 770;
    p.position = PanelPosition::RIGHT | PanelPosition::TOP;
    let (x, _) = tooltip_position(&p, 0, 100, 30, 200, 120, 40, false, false);
    assert_eq!(x, 650, "right panel places the tooltip to its left");
}

#[test]
fn clamp_uses_the_monitor_origin_and_panel_thickness() {
    let mut p = PanelPlacement::test_bottom(1920, 1080, 30);
    p.x = 1000;
    let monitor = Monitor::new(1000, 0, 920, 1080, false);
    // Too far right: clamp to the monitor's right edge.
    let (x, _, _, _) = tooltip_clamp(&p, &monitor, 2000, 100, 200, 50);
    assert_eq!(
        x,
        1920 - 200 + 1000 - 1000,
        "right clamp is monitor-relative"
    );
    // Too far left: the monitor origin is the minimum, not 0.
    let (x, _, _, _) = tooltip_clamp(&p, &monitor, 900, 100, 200, 50);
    assert_eq!(x, 1000);
    // Bottom panel: the tooltip may not go below the panel top.
    let (_, y, _, _) = tooltip_clamp(&p, &monitor, 1100, 1070, 200, 50);
    assert_eq!(y, 1080 - 50);
}

#[test]
fn geometry_adds_borders_padding_and_image_height() {
    let mut metrics = TooltipMetrics::test_with_sample_width(50, 24);
    metrics.padding_x = 4;
    metrics.padding_y = 2;
    metrics.border_h = 2;
    metrics.border_v = 4;

    let text = metrics.content_size("short", metrics.max_width(1920, None), None);
    assert_eq!(text.0, 2 + 2 * 4 + metrics.text_size("short", 250).0);
    assert_eq!(text.1, 4 + 2 * 2 + metrics.text_size("short", 250).1);

    let with_image = metrics.content_size("short", 250, Some((80, 40)));
    assert_eq!(with_image.0, 2 + 2 * 4 + 80);
    assert_eq!(with_image.1, text.1 + 2 + 40);
}

#[test]
fn zero_width_image_falls_back_to_the_text_limit() {
    let metrics = TooltipMetrics::test_with_sample_width(50, 24);
    assert_eq!(metrics.max_width(1920, Some(0)), 250);
    assert_eq!(metrics.max_width(1920, Some(-20)), 250);
    let text = metrics.content_size("short", 250, None);
    assert_eq!(
        metrics.content_size("short", 250, Some((0, 40))),
        text,
        "a zero-width image is ignored, including its height"
    );
}

#[test]
fn huge_text_is_clamped_to_the_monitor() {
    let metrics = TooltipMetrics::test_with_sample_width(50, 24);
    let panel = PanelPlacement::test_top(800, 600, 30);
    let monitor = Monitor::new(0, 0, 800, 600, true);
    let text = "word ".repeat(5_000);
    let geometry = tooltip_geometry(
        &metrics, &panel, &monitor, 0, 0, 100, 30, &text, None, false,
    );
    assert!(geometry.width > 0 && geometry.width <= 800);
    assert!(geometry.height > 0 && geometry.height <= 570);
}

#[test]
fn huge_border_width_does_not_overflow() {
    let font = FontSpec::parse("sans 10");
    let background = Background::test_solid(
        Color {
            rgb: [0.2, 0.2, 0.2],
            alpha: 1.0,
        },
        2_000_000_000,
    );
    let style = TooltipStyle {
        font: &font,
        font_color: Color {
            rgb: [1.0, 1.0, 1.0],
            alpha: 1.0,
        },
        background: &background,
        padding_x: 2,
        padding_y: 2,
        scale: 1.0,
        real_transparency: false,
    };
    let metrics = style.metrics();
    let (width, height) = metrics.content_size("border", metrics.max_width(800, None), None);
    assert!(width >= 0 && height >= 0);
    let panel = PanelPlacement::test_top(800, 600, 30);
    let monitor = Monitor::new(0, 0, 800, 600, true);
    let geometry = tooltip_geometry(
        &metrics, &panel, &monitor, 0, 0, 100, 30, "border", None, false,
    );
    assert!(geometry.width > 0 && geometry.width <= 800);
    assert!(geometry.height > 0 && geometry.height <= 570);
}

#[test]
fn zero_width_measured_text_produces_an_undrawable_size() {
    let font = FontSpec::parse("sans 10");
    let zero_size = TooltipMetrics::new(&font, 1.0, 0, 0, 0, 0);
    // Pango keeps the font line height for empty/newline text, so only the
    // width can become zero; one zero dimension is enough for ConfigureWindow
    // to reject the request.
    assert_eq!(zero_size.content_size("", 250, None).0, 0);
    assert_eq!(zero_size.content_size("\n", 250, None).0, 0);
    assert!(zero_size.content_size("\n", 250, None).1 > 0);

    // Hostile negative paddings clamp to an undrawable zero size instead of
    // producing negative ConfigureWindow values.
    let negative = TooltipMetrics::new(&font, 1.0, -200, -200, 0, 0);
    assert_eq!(negative.content_size("x", 250, None), (0, 0));
}

#[test]
fn geometry_uses_the_trigger_area_and_monitor() {
    let metrics = TooltipMetrics::test_with_sample_width(50, 24);
    let panel = PanelPlacement::test_top(1920, 1080, 30);
    let monitor = Monitor::new(0, 0, 1920, 1080, true);
    let geometry = tooltip_geometry(
        &metrics, &panel, &monitor, 100, 0, 200, 30, "hello", None, false,
    );
    assert_eq!(geometry.x, 122);
    assert_eq!(geometry.y, 30);
    assert!(geometry.width > 0 && geometry.height > 0);
}

fn test_x11() -> Option<Rc<X11>> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping X11 tooltip test: refusing display '{display}'");
        return None;
    }
    let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
    match X11::connect_to_display(&display) {
        Ok(x11) => Some(Rc::new(x11)),
        Err(error) if explicit => panic!("TINT2_TEST_DISPLAY={display} failed: {error}"),
        Err(error) => {
            eprintln!("skipping X11 tooltip test on {display}: {error}");
            None
        }
    }
}

/// Serializes X11 tests: two windows at (0, 0) can otherwise obscure each
/// other and make a `get_image` readback return the wrong pixels.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn test_lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn create_test_window(x11: &Rc<X11>) -> (TooltipWindow, bool, Colormap) {
    let real_transparency = x11.real_transparency();
    let (depth, visual) = if real_transparency {
        (32, x11.argb_visual.expect("real transparency needs ARGB"))
    } else {
        (x11.screen_depth, x11.default_visual)
    };
    let colormap = create_colormap(x11, real_transparency.then_some(&visual)).expect("colormap");
    let window = TooltipWindow::create(x11, depth, &visual, colormap).expect("tooltip window");
    (window, real_transparency, colormap)
}

fn assert_no_x_errors(x11: &X11) {
    // Sync the request stream, then drain any asynchronous errors. Structure
    // events are expected; only X protocol errors are a failure.
    let _ = x11.conn.get_input_focus().expect("sync request").reply();
    while let Some(event) = x11.conn.poll_for_event().expect("poll event") {
        assert!(
            !matches!(event, Event::Error(_)),
            "unexpected X error: {event:?}"
        );
    }
}

#[test]
fn zero_sized_tooltip_is_not_configured() {
    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let (mut window, real_transparency, colormap) = create_test_window(&x11);
    window.map(&x11).expect("map");
    x11.flush().expect("flush");

    let font = FontSpec::parse("sans 10");
    let background = Background::test_solid(
        Color {
            rgb: [0.2, 0.2, 0.2],
            alpha: 1.0,
        },
        0,
    );
    let style = TooltipStyle {
        font: &font,
        font_color: Color {
            rgb: [1.0, 1.0, 1.0],
            alpha: 1.0,
        },
        background: &background,
        padding_x: 0,
        padding_y: 0,
        scale: 1.0,
        real_transparency,
    };
    let metrics = style.metrics();
    let panel = PanelPlacement::test_top(800, 600, 30);
    let monitor = Monitor::new(0, 0, 800, 600, true);
    let drawn = window
        .update(
            &x11, &style, "\n", None, &metrics, &panel, &monitor, 0, 0, 20, 20, false, false,
        )
        .expect("zero-size update must not configure the window");
    assert!(!drawn, "zero-width text has no drawable tooltip area");

    let geometry = x11
        .conn
        .get_geometry(window.window)
        .expect("geometry request")
        .reply()
        .expect("geometry reply");
    assert_eq!(
        (geometry.width, geometry.height),
        (100, 20),
        "the window must stay at its initial geometry, not be resized to 0"
    );
    assert_no_x_errors(&x11);

    window.unmap(&x11).expect("unmap");
    window.destroy(&x11);
    if real_transparency {
        let _ = x11.conn.free_colormap(colormap);
    }
}

#[test]
fn huge_border_width_draws_without_error() {
    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let (mut window, real_transparency, colormap) = create_test_window(&x11);
    window.map(&x11).expect("map");
    x11.flush().expect("flush");
    let font = FontSpec::parse("sans 10");
    let background = Background::test_solid(
        Color {
            rgb: [0.2, 0.2, 0.2],
            alpha: 1.0,
        },
        2_000_000_000,
    );
    let style = TooltipStyle {
        font: &font,
        font_color: Color {
            rgb: [1.0, 1.0, 1.0],
            alpha: 1.0,
        },
        background: &background,
        padding_x: 2,
        padding_y: 2,
        scale: 1.0,
        real_transparency,
    };
    let metrics = style.metrics();
    let panel = PanelPlacement::test_top(800, 600, 30);
    let monitor = Monitor::new(0, 0, 800, 600, true);
    let drawn = window
        .update(
            &x11, &style, "border", None, &metrics, &panel, &monitor, 0, 0, 20, 20, false, false,
        )
        .expect("huge border must not panic or error");
    assert!(drawn);
    assert_no_x_errors(&x11);

    window.unmap(&x11).expect("unmap");
    window.destroy(&x11);
    if real_transparency {
        let _ = x11.conn.free_colormap(colormap);
    }
}

#[test]
fn tooltip_window_is_override_redirect_and_draws() {
    let _guard = test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let real_transparency = x11.real_transparency();
    let (depth, visual) = if real_transparency {
        (32, x11.argb_visual.expect("real transparency needs ARGB"))
    } else {
        (x11.screen_depth, x11.default_visual)
    };
    let colormap = create_colormap(&x11, real_transparency.then_some(&visual)).expect("colormap");
    let mut window = TooltipWindow::create(&x11, depth, &visual, colormap).expect("tooltip window");

    let attributes = x11
        .conn
        .get_window_attributes(window.window)
        .expect("attributes request")
        .reply()
        .expect("attributes reply");
    assert!(attributes.override_redirect);
    assert_eq!(attributes.map_state, MapState::UNMAPPED);
    let geometry = x11
        .conn
        .get_geometry(window.window)
        .expect("geometry request")
        .reply()
        .expect("geometry reply");
    assert_eq!((geometry.width, geometry.height), (100, 20));

    window.map(&x11).expect("map");
    x11.flush().expect("flush");
    let attributes = x11
        .conn
        .get_window_attributes(window.window)
        .expect("attributes request")
        .reply()
        .expect("attributes reply");
    assert_eq!(attributes.map_state, MapState::VIEWABLE);

    let font = FontSpec::parse("sans 10");
    // On the ARGB path use a half-transparent fill so the readback proves the
    // window was cleared and the fill kept its alpha.
    let fill_alpha = if real_transparency { 0.5 } else { 1.0 };
    let background = Background::test_solid(
        Color {
            rgb: [1.0, 0.0, 0.0],
            alpha: fill_alpha,
        },
        0,
    );
    let style = TooltipStyle {
        font: &font,
        font_color: Color {
            rgb: [1.0, 1.0, 1.0],
            alpha: 1.0,
        },
        background: &background,
        padding_x: 2,
        padding_y: 2,
        scale: 1.0,
        real_transparency,
    };
    let metrics = style.metrics();
    let panel = PanelPlacement::test_top(800, 600, 30);
    let monitor = Monitor::new(0, 0, 800, 600, true);
    window
        .update(
            &x11, &style, "tooltip", None, &metrics, &panel, &monitor, 10, 0, 40, 30, false, false,
        )
        .expect("tooltip update");

    let image = x11
        .conn
        .get_image(ImageFormat::Z_PIXMAP, window.window, 0, 0, 4, 4, !0)
        .expect("get_image request")
        .reply()
        .expect("get_image reply");
    assert!(image.data.len() >= 16);
    assert_eq!(image.data[0], 0, "blue channel of the red fill");
    assert_eq!(image.data[1], 0, "green channel of the red fill");
    if real_transparency {
        assert!(
            (127..=128).contains(&image.data[3]),
            "half-transparent ARGB fill, got alpha {}",
            image.data[3]
        );
        assert!(image.data[2] > 100, "premultiplied red channel");
    } else {
        assert_eq!(image.data[2], 255, "red channel of the opaque fill");
    }

    window.unmap(&x11).expect("unmap");
    window.destroy(&x11);
    if real_transparency {
        let _ = x11.conn.free_colormap(colormap);
    }
}
