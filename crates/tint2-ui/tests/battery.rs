//! Battery widget measurement/drawing tests. The X11 panel visibility test
//! runs only when `TINT2_TEST_DISPLAY` points at the Xephyr lab.

use std::path::Path;
use std::rc::Rc;

use cairo::{Context, Format, ImageSurface};
use tint2_config::Config;
use tint2_render::{
    AreaGeom, Orientation, TextInsets, TextMetrics, TextSize, compute_available_size,
    compute_desired_size, compute_text_geometry,
};
use tint2_ui::area::Area;
use tint2_ui::layout::{
    LayoutCtx, WidgetCtx, area_is_under_mouse, compute_desired_size as compute_panel_desired_size,
    full_width_area_is_under_mouse,
};
use tint2_ui::panel::{
    PanelRuntime, assemble_panel_area, layout_panel_with_widgets, panel_placement,
};
use tint2_ui::{BatteryView, BatteryWidget};
use tint2_x11::{Monitor, X11, is_live_display};
use x11rb::protocol::xproto::ConnectionExt as _;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/configs/battery.tint2rc"
);

fn fixture_config() -> Config {
    let (mut config, _) = tint2_config::parse_file(Path::new(FIXTURE)).expect("fixture parses");
    config.finalize(800, 300);
    config
}

fn monitor() -> Monitor {
    Monitor::new(0, 0, 800, 300, true)
}

fn view(line1: &str, line2: &str) -> BatteryView {
    BatteryView {
        line1: line1.to_owned(),
        line2: line2.to_owned(),
        visible: true,
        ..BatteryView::default()
    }
}

fn widget_for(config: &Config, id: usize) -> BatteryWidget {
    let mut widget = BatteryWidget::new(&config.battery, &config.backgrounds, id);
    widget.apply(&view("50%", "00:30"));
    widget
}

#[test]
fn fixture_assembles_a_battery_area() {
    let config = fixture_config();
    assert_eq!(config.panel.items, "B");
    assert_eq!(config.battery.bat1_format.as_deref(), Some("%p"));
    assert_eq!(config.battery.bat2_format.as_deref(), Some("%h:%m"));

    let placement = panel_placement(&config, &monitor(), 0);
    let (tree, _panel, objects) = assemble_panel_area(&config, &placement, 1);
    let id = objects.battery.expect("B creates a battery area");
    assert_eq!(tree[id].background, config.battery.background);
    assert_eq!(tree[id].padding_xlr, config.battery.padding_xlr);
    assert!(!tree[id].on_screen, "the first poll decides visibility");
}

#[test]
fn battery_hit_test_ignores_the_cross_axis_like_c() {
    let mut tree = tint2_ui::area::AreaTree::default();
    let panel = tree.add(Area {
        width: 200,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let battery = tree.add_child(
        panel,
        Area {
            kind: tint2_ui::kind::AreaKind::Battery,
            x: 10,
            y: 5,
            width: 50,
            height: 20,
            on_screen: true,
            ..Area::new("Battery")
        },
    );
    let ctx = LayoutCtx::new(true);
    // Horizontal battery: x inside the span, y outside the cross axis.
    assert!(area_is_under_mouse(&tree, battery, 20, 100, &ctx));
    assert!(full_width_area_is_under_mouse(
        &tree, battery, 20, -100, &ctx
    ));
    // Outside the main axis stays a miss.
    assert!(!area_is_under_mouse(&tree, battery, 9, 10, &ctx));
    assert!(!full_width_area_is_under_mouse(
        &tree, battery, 61, 10, &ctx
    ));

    let vertical = LayoutCtx::new(false);
    assert!(area_is_under_mouse(&tree, battery, 500, 10, &vertical));
    assert!(!area_is_under_mouse(&tree, battery, 10, 26, &vertical));

    tree[battery].on_screen = false;
    assert!(!area_is_under_mouse(&tree, battery, 20, 10, &ctx));
}

#[test]
fn horizontal_desired_size_uses_widest_line_and_insets() {
    let mut config = fixture_config();
    config.battery.padding_xlr = 8;
    config.backgrounds[config.battery.background].border_width = 2;
    config.backgrounds[config.battery.background].border_mask = tint2_config::BorderSides::ALL;
    let widget = widget_for(&config, 0);

    let metrics = TextMetrics::new();
    let area = AreaGeom::new(0, 0, 100, 30);
    let panel = TextSize {
        width: 300,
        height: 30,
    };
    let insets = TextInsets {
        padding_xlr: 8,
        padding_y: config.battery.padding_y,
        border_h: 4,
        border_v: 4,
    };
    let available = compute_available_size(Orientation::Horizontal, &area, panel, insets);
    let geometry = compute_text_geometry(
        &metrics,
        Some((widget.line1(), &widget.font1)),
        Some((widget.line2(), &widget.font2)),
        available,
        1.0,
    );
    let expected = compute_desired_size(Orientation::Horizontal, &geometry, insets);
    assert_eq!(
        widget.desired_size(true, area, panel, &metrics, 1.0),
        expected
    );
    assert_eq!(
        expected,
        geometry.line1_width.max(geometry.line2_width) + 2 * 8 + 4
    );
}

#[test]
fn vertical_desired_size_sums_line_heights() {
    let mut config = fixture_config();
    config.battery.padding_y = 3;
    let widget = widget_for(&config, 0);

    let metrics = TextMetrics::new();
    let area = AreaGeom::new(0, 0, 30, 100);
    let panel = TextSize {
        width: 30,
        height: 200,
    };
    let insets = TextInsets {
        padding_xlr: config.battery.padding_xlr,
        padding_y: 3,
        border_h: 0,
        border_v: 0,
    };
    let available = compute_available_size(Orientation::Vertical, &area, panel, insets);
    let geometry = compute_text_geometry(
        &metrics,
        Some((widget.line1(), &widget.font1)),
        Some((widget.line2(), &widget.font2)),
        available,
        1.0,
    );
    let expected = compute_desired_size(Orientation::Vertical, &geometry, insets);
    assert_eq!(
        widget.desired_size(false, area, panel, &metrics, 1.0),
        expected
    );
    assert_eq!(
        expected,
        geometry.line1_height + geometry.line2_height + 2 * 3
    );
}

#[test]
fn two_line_positions_center_the_pair() {
    let config = fixture_config();
    let mut widget = widget_for(&config, 0);
    let metrics = TextMetrics::new();
    widget.update_positions(
        true,
        AreaGeom::new(0, 0, 100, 30),
        TextSize {
            width: 200,
            height: 30,
        },
        &metrics,
        1.0,
    );
    assert!(widget.bat1_posy < widget.bat2_posy);
    assert!(widget.bat2_posy > 0);
}

#[test]
fn empty_second_format_hides_line_two() {
    let mut config = fixture_config();
    config.battery.bat2_format = None;
    let mut widget = BatteryWidget::new(&config.battery, &config.backgrounds, 0);
    let mut snapshot = view("50%", "00:30");
    snapshot.line2 = "ignored".to_owned();
    widget.apply(&snapshot);
    assert!(!widget.has_line2());
    assert_eq!(widget.line2(), "");
    assert_eq!(widget.buf_bat_line2, "");

    let metrics = TextMetrics::new();
    let area = AreaGeom::new(0, 0, 100, 30);
    let panel = TextSize {
        width: 200,
        height: 30,
    };
    let insets = TextInsets {
        padding_xlr: config.battery.padding_xlr,
        padding_y: config.battery.padding_y,
        border_h: widget.border_h,
        border_v: widget.border_v,
    };
    let available = compute_available_size(Orientation::Horizontal, &area, panel, insets);
    let geometry = compute_text_geometry(
        &metrics,
        Some((widget.line1(), &widget.font1)),
        None,
        available,
        1.0,
    );
    assert_eq!(
        widget.desired_size(true, area, panel, &metrics, 1.0),
        compute_desired_size(Orientation::Horizontal, &geometry, insets)
    );
}

#[test]
fn draw_produces_text_pixels_and_warning_red() {
    let config = fixture_config();
    let mut widget = widget_for(&config, 0);
    let metrics = TextMetrics::new();
    widget.update_positions(
        true,
        AreaGeom::new(0, 0, 120, 30),
        TextSize {
            width: 200,
            height: 30,
        },
        &metrics,
        1.0,
    );
    let area = Area {
        width: 120,
        height: 30,
        ..Area::new("Battery")
    };

    let mut surface = ImageSurface::create(Format::ARgb32, 120, 30).expect("surface");
    {
        let cr = Context::new(&surface).expect("context");
        cr.set_source_rgb(0.0, 0.0, 0.0);
        cr.paint().expect("black background");
    }
    {
        let cr = Context::new(&surface).expect("context");
        widget.draw(&cr, &area, false, 1.0);
    }
    let stride = usize::try_from(surface.stride()).expect("stride");
    let data = surface.data().expect("pixels");
    let mut non_black = 0usize;
    for y in 0..30usize {
        for x in 0..120usize {
            let offset = y * stride + x * 4;
            let pixel = u32::from_ne_bytes([
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ]);
            if pixel != 0xff00_0000 {
                non_black += 1;
            }
        }
    }
    assert!(non_black > 0, "battery text drew no pixels");

    // A warning tick overlays the entire area in solid red.
    let mut warning = widget.clone();
    warning.warn_red = true;
    let mut surface = ImageSurface::create(Format::ARgb32, 120, 30).expect("surface");
    {
        let cr = Context::new(&surface).expect("context");
        warning.draw(&cr, &area, false, 1.0);
    }
    let data = surface.data().expect("pixels");
    let pixel = u32::from_ne_bytes([data[0], data[1], data[2], data[3]]);
    assert_eq!(pixel, 0xffff_0000, "warning overlay must be opaque red");
}

#[test]
fn layout_assigns_battery_width_and_positions() {
    let config = fixture_config();
    let placement = panel_placement(&config, &monitor(), 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let id = objects.battery.expect("battery area");
    tree[id].on_screen = true;

    let mut battery = BatteryWidget::new(&config.battery, &config.backgrounds, id);
    battery.apply(&view("50%", "00:30"));
    let metrics = TextMetrics::new();
    layout_panel_with_widgets(
        &mut tree,
        panel,
        &config,
        1.0,
        &metrics,
        &mut objects,
        None,
        &[],
        Some(&battery),
    );
    assert!(tree[id].width > 0);
    assert!(tree[id].height > 0);

    battery.update_positions(
        true,
        AreaGeom::new(tree[id].x, tree[id].y, tree[id].width, tree[id].height),
        TextSize {
            width: tree[panel].width,
            height: tree[panel].height,
        },
        &metrics,
        1.0,
    );
    assert!(battery.bat1_posy < battery.bat2_posy);
}

#[test]
fn panel_desired_size_includes_battery_text_via_widget_ctx() {
    let config = fixture_config();
    let placement = panel_placement(&config, &monitor(), 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let id = objects.battery.expect("battery area");
    tree[id].on_screen = true;

    let mut battery = BatteryWidget::new(&config.battery, &config.backgrounds, id);
    battery.apply(&view("50%", "00:30"));
    let metrics = TextMetrics::new();
    layout_panel_with_widgets(
        &mut tree,
        panel,
        &config,
        1.0,
        &metrics,
        &mut objects,
        None,
        &[],
        Some(&battery),
    );
    let widgets = WidgetCtx {
        scale: 1.0,
        panel_width: tree[panel].width,
        panel_height: tree[panel].height,
        panel_shrink: false,
        buttons: &config.buttons,
        separators: &config.separators,
        metrics: &metrics,
    };
    let without = compute_panel_desired_size(
        &tree,
        panel,
        &LayoutCtx::with_widgets(true, &config.backgrounds, &widgets),
    );
    let with = compute_panel_desired_size(
        &tree,
        panel,
        &LayoutCtx::with_widgets(true, &config.backgrounds, &widgets).with_battery(Some(&battery)),
    );
    let battery_desired = battery.desired_size(
        true,
        AreaGeom::new(tree[id].x, tree[id].y, tree[id].width, tree[id].height),
        TextSize {
            width: tree[panel].width,
            height: tree[panel].height,
        },
        &metrics,
        1.0,
    );
    assert!(battery_desired > 0);
    assert_eq!(with - without, battery_desired);
}

// --- X11 panel visibility ---------------------------------------------------

fn test_display() -> Option<String> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping X11 battery test: refusing display '{display}'");
        return None;
    }
    Some(display)
}

fn test_x11() -> Option<Rc<X11>> {
    let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
    let display = test_display()?;
    match X11::connect_to_display(&display) {
        Ok(x11) => Some(Rc::new(x11)),
        Err(error) if explicit => panic!("TINT2_TEST_DISPLAY={display} failed: {error}"),
        Err(error) => {
            eprintln!("skipping X11 battery test on {display}: {error}");
            None
        }
    }
}

fn image(x11: &X11, drawable: u32, width: i32, height: i32) -> Vec<u8> {
    x11.conn
        .get_image(
            x11rb::protocol::xproto::ImageFormat::Z_PIXMAP,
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
fn x11_panel_shows_and_hides_battery_area() {
    let Some(x11) = test_x11() else {
        return;
    };
    let monitor = Monitor::new(
        0,
        0,
        i32::from(x11.screen_width),
        i32::from(x11.screen_height),
        true,
    );
    let mut config = fixture_config();
    config.finalize(i32::from(x11.screen_width), i32::from(x11.screen_height));
    let mut runtime = PanelRuntime::build(
        &x11,
        &config,
        0,
        std::slice::from_ref(&monitor),
        1,
        None,
        true,
    )
    .expect("panel build");
    let id = runtime.objects.battery.expect("battery area");

    let mut visible = view("50%", "00:30");
    visible.tooltip = "BAT0".to_owned();
    assert!(runtime.update_battery(&visible));
    runtime.layout(&config);
    assert!(runtime.area[id].on_screen);
    assert!(runtime.area[id].width > 0);
    runtime.render(&x11, &config, true).expect("battery render");
    x11.sync().expect("sync");
    let pixmap = runtime.temp_pixmap().expect("temp pixmap");
    let (width, height) = runtime.temp_pixmap_size();
    let shown = image(&x11, pixmap, width, height);

    let mut hidden = visible.clone();
    hidden.visible = false;
    assert!(runtime.update_battery(&hidden));
    runtime.layout(&config);
    assert!(!runtime.area[id].on_screen);
    runtime.render(&x11, &config, true).expect("hidden render");
    x11.sync().expect("sync");
    let hidden_pixels = image(&x11, pixmap, width, height);
    assert_ne!(shown, hidden_pixels, "hiding the battery must repaint");

    // Re-showing keeps the same formatted text.
    assert!(runtime.update_battery(&visible));
    runtime.layout(&config);
    assert!(runtime.area[id].on_screen);
    assert_eq!(runtime.battery.as_ref().expect("widget").line1(), "50%");
    runtime.close();
}
