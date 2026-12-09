//! Clock widget measurement, hysteresis, formatting and drawing tests.
//!
//! The X11 panel path is covered by the clock smoke/visual-diff run; these
//! tests use the pure layout and cairo image surfaces.

use std::path::Path;

use cairo::{Context, Format, ImageSurface};
use tint2_config::Config;
use tint2_render::{
    AreaGeom, Orientation, TextInsets, TextMetrics, TextSize, compute_available_size,
    compute_desired_size, compute_text_geometry,
};
use tint2_ui::ClockWidget;
use tint2_ui::area::Area;
use tint2_ui::layout::{LayoutCtx, WidgetCtx, compute_desired_size as compute_panel_desired_size};
use tint2_ui::panel::{assemble_panel_area, layout_panel_with_clock, panel_placement};
use tint2_x11::Monitor;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/configs/clock.tint2rc"
);

fn fixture_config() -> Config {
    let (mut config, _) = tint2_config::parse_file(Path::new(FIXTURE)).expect("fixture parses");
    config.finalize(800, 300);
    config
}

fn utc_clock(config: &Config) -> ClockWidget {
    let mut config = config.clone();
    config.clock.time1_timezone = Some("UTC".to_owned());
    config.clock.time2_timezone = Some("UTC".to_owned());
    config.clock.tooltip_timezone = Some("UTC".to_owned());
    ClockWidget::new(&config.clock, &config.backgrounds, 0)
}

fn monitor() -> Monitor {
    Monitor::new(0, 0, 800, 300, true)
}

#[test]
fn fixture_visibility_requires_time1_format() {
    let config = fixture_config();
    assert_eq!(config.clock.time1_format.as_deref(), Some("%H:%M"));
    let placement = panel_placement(&config, &monitor(), 0);
    let (tree, _panel, objects) = assemble_panel_area(&config, &placement, 1);
    let clock_id = objects.clock.expect("C creates a clock area");
    assert!(tree[clock_id].on_screen);
    assert_eq!(tree[clock_id].background, config.clock.background);
    assert_eq!(tree[clock_id].padding_xlr, config.clock.padding_xlr);

    let mut hidden = fixture_config();
    hidden.clock.time1_format = None;
    let placement = panel_placement(&hidden, &monitor(), 0);
    let (tree, panel, objects) = assemble_panel_area(&hidden, &placement, 1);
    let clock_id = objects.clock.expect("C still creates an area");
    assert!(!tree[clock_id].on_screen);
    assert!(!tree[panel].children.is_empty());
}

#[test]
fn formats_fixed_epoch_with_both_lines() {
    let config = fixture_config();
    let mut clock = utc_clock(&config);
    assert!(clock.is_visible());
    assert!(clock.has_line2());
    assert_eq!(clock.line1(), "");
    assert_eq!(clock.line2(), "");

    assert!(clock.update(0));
    assert_eq!(clock.line1(), "00:00");
    assert_eq!(clock.line2(), "1970-01-01");
    assert_eq!(
        clock.tooltip_text,
        tint2_core::timefmt::format_time(0, "%A %d %B %Y", Some("UTC"))
    );
    assert!(!clock.tooltip_text.is_empty());

    // Same epoch: nothing changed.
    assert!(!clock.update(0));
    // Next minute changes line 1, date stays the same.
    assert!(clock.update(60));
    assert_eq!(clock.line1(), "00:01");
    assert_eq!(clock.line2(), "1970-01-01");
}

#[test]
fn line2_clears_when_time2_format_is_removed() {
    let config = fixture_config();
    let mut clock = utc_clock(&config);
    assert!(clock.has_line2());
    assert!(clock.update(0));
    assert!(!clock.line2().is_empty());

    // Same epoch: only the forced clear of an already-filled line 2 can
    // change the widget, and that must clear the stale date and report it.
    clock.time2_format = None;
    assert!(clock.update(0));
    assert!(!clock.has_line2());
    assert_eq!(clock.line2(), "");
    assert!(!clock.update(0));
}

#[test]
fn time1_and_time2_timezones_are_independent() {
    let mut config = fixture_config();
    config.clock.time1_format = Some("%H".to_owned());
    config.clock.time1_timezone = Some("UTC+3".to_owned());
    config.clock.time2_format = Some("%H".to_owned());
    config.clock.time2_timezone = Some("UTC+5".to_owned());
    let mut clock = ClockWidget::new(&config.clock, &config.backgrounds, 0);

    assert!(clock.update(0));
    // POSIX UTC+3 = UTC-3 -> 21:00; UTC+5 = UTC-5 -> 19:00. Swapping the two
    // fields would fail both assertions.
    assert_eq!(clock.line1(), "21");
    assert_eq!(clock.line2(), "19");
}

#[test]
fn out_of_range_background_falls_back_to_bg0_borders() {
    let mut config = fixture_config();
    config.backgrounds[0].border_width = 2;
    config.backgrounds[0].border_mask = tint2_config::BorderSides::ALL;
    config.clock.background = usize::MAX;
    let clock = ClockWidget::new(&config.clock, &config.backgrounds, 0);
    assert_eq!(clock.border_h, 4);
    assert_eq!(clock.border_v, 4);
}

#[test]
fn tooltip_only_change_does_not_report_clock_change() {
    let mut config = fixture_config();
    // Lines are identical across this second; only `%S` in the tooltip moves.
    config.clock.time1_format = Some("%Y-%m-%d".to_owned());
    config.clock.time2_format = None;
    config.clock.tooltip_format = Some("%S".to_owned());
    let mut clock = utc_clock(&config);

    assert!(clock.update(0));
    assert_eq!(clock.line1(), "1970-01-01");
    assert_eq!(clock.tooltip_text, "00");

    assert!(
        !clock.update(1),
        "tooltip-only change must not dirty the clock"
    );
    assert_eq!(clock.line1(), "1970-01-01");
    assert_eq!(clock.tooltip_text, "01");
}

#[test]
fn update_flips_exactly_at_the_second_boundary() {
    let mut config = fixture_config();
    config.clock.time1_format = Some("%H:%M:%S".to_owned());
    config.clock.time2_format = None;
    let mut clock = utc_clock(&config);

    assert!(clock.update(59));
    assert_eq!(clock.line1(), "00:00:59");
    assert!(clock.update(60));
    assert_eq!(clock.line1(), "00:01:00");
    assert!(!clock.update(60));
}

#[test]
fn horizontal_desired_size_uses_widest_line_and_insets() {
    let mut config = fixture_config();
    config.clock.padding_xlr = 8;
    config.backgrounds[config.clock.background].border_width = 2;
    config.backgrounds[config.clock.background].border_mask = tint2_config::BorderSides::ALL;
    let mut clock = utc_clock(&config);
    clock.update(0);

    let metrics = TextMetrics::new();
    let scale = 1.0;
    let area = AreaGeom::new(0, 0, 100, 30);
    let panel = TextSize {
        width: 300,
        height: 30,
    };
    let insets = TextInsets {
        padding_xlr: config.clock.padding_xlr,
        padding_y: config.clock.padding_y,
        border_h: 4,
        border_v: 4,
    };
    let available = compute_available_size(Orientation::Horizontal, &area, panel, insets);
    let geometry = compute_text_geometry(
        &metrics,
        Some((clock.line1(), &clock.font1)),
        Some((clock.line2(), &clock.font2)),
        available,
        scale,
    );
    let expected = compute_desired_size(Orientation::Horizontal, &geometry, insets);
    assert_eq!(
        clock.desired_size(true, area, panel, &metrics, scale),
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
    config.clock.padding_y = 3;
    let mut clock = utc_clock(&config);
    clock.update(0);

    let metrics = TextMetrics::new();
    let scale = 1.0;
    let area = AreaGeom::new(0, 0, 30, 100);
    let panel = TextSize {
        width: 30,
        height: 200,
    };
    let insets = TextInsets {
        padding_xlr: config.clock.padding_xlr,
        padding_y: 3,
        border_h: 0,
        border_v: 0,
    };
    let available = compute_available_size(Orientation::Vertical, &area, panel, insets);
    let geometry = compute_text_geometry(
        &metrics,
        Some((clock.line1(), &clock.font1)),
        Some((clock.line2(), &clock.font2)),
        available,
        scale,
    );
    let expected = compute_desired_size(Orientation::Vertical, &geometry, insets);
    assert_eq!(
        clock.desired_size(false, area, panel, &metrics, scale),
        expected
    );
    assert_eq!(
        expected,
        geometry.line1_height + geometry.line2_height + 2 * 3
    );
}

#[test]
fn horizontal_resize_keeps_small_shrinks_and_applies_large_ones() {
    let config = fixture_config();
    let mut clock = utc_clock(&config);
    clock.update(0);
    let metrics = TextMetrics::new();
    let panel = TextSize {
        width: 300,
        height: 30,
    };
    let natural = clock.desired_size(true, AreaGeom::new(0, 0, 0, 30), panel, &metrics, 1.0);
    assert!(natural > 0);

    // Shrinking by fewer than 6 px is suppressed but still reports changed.
    let mut area = AreaGeom::new(0, 0, natural + 3, 30);
    let result = clock.resize(true, &mut area, panel, &metrics, 1.0);
    assert!(result.changed);
    assert_eq!(area.width, natural + 3);

    // Shrinking by 6 px or more applies.
    let mut area = AreaGeom::new(0, 0, natural + 6, 30);
    let result = clock.resize(true, &mut area, panel, &metrics, 1.0);
    assert!(result.changed);
    assert_eq!(area.width, natural);

    // Growing always applies.
    let mut area = AreaGeom::new(0, 0, natural.saturating_sub(10), 30);
    let result = clock.resize(true, &mut area, panel, &metrics, 1.0);
    assert!(result.changed);
    assert_eq!(area.width, natural);
}

#[test]
fn vertical_resize_always_applies() {
    let mut config = fixture_config();
    config.clock.padding_y = 2;
    let mut clock = utc_clock(&config);
    clock.update(0);
    let metrics = TextMetrics::new();
    let panel = TextSize {
        width: 30,
        height: 200,
    };
    let natural = clock.desired_size(false, AreaGeom::new(0, 0, 30, 0), panel, &metrics, 1.0);
    let mut area = AreaGeom::new(0, 0, 30, natural + 3);
    let result = clock.resize(false, &mut area, panel, &metrics, 1.0);
    assert!(result.changed);
    assert_eq!(area.height, natural);
}

#[test]
fn layout_assigns_clock_width_and_positions() {
    let config = fixture_config();
    let placement = panel_placement(&config, &monitor(), 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let clock_id = objects.clock.expect("clock area");
    let mut clock = utc_clock(&config);
    clock.area_id = clock_id;
    clock.update(0);

    let metrics = TextMetrics::new();
    layout_panel_with_clock(
        &mut tree,
        panel,
        &config,
        1.0,
        &metrics,
        &mut objects,
        Some(&clock),
    );
    assert!(tree[clock_id].width > 0);
    assert!(tree[clock_id].height > 0);

    clock.update_positions(
        true,
        AreaGeom::new(
            tree[clock_id].x,
            tree[clock_id].y,
            tree[clock_id].width,
            tree[clock_id].height,
        ),
        TextSize {
            width: tree[panel].width,
            height: tree[panel].height,
        },
        &metrics,
        1.0,
    );
    // Two centered lines: line 1 sits above line 2 and line 2 starts at
    // line1_posy + line1_height.
    assert!(clock.time1_posy < clock.time2_posy);
}

#[test]
fn panel_desired_size_includes_clock_text_via_widget_ctx() {
    let config = fixture_config();
    let placement = panel_placement(&config, &monitor(), 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let clock_id = objects.clock.expect("clock area");
    let mut clock = utc_clock(&config);
    clock.area_id = clock_id;
    clock.update(0);

    let metrics = TextMetrics::new();
    layout_panel_with_clock(
        &mut tree,
        panel,
        &config,
        1.0,
        &metrics,
        &mut objects,
        Some(&clock),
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
        &LayoutCtx::with_widgets(true, &config.backgrounds, &widgets).with_clock(Some(&clock)),
    );
    let clock_desired = clock.desired_size(
        true,
        AreaGeom::new(
            tree[clock_id].x,
            tree[clock_id].y,
            tree[clock_id].width,
            tree[clock_id].height,
        ),
        TextSize {
            width: tree[panel].width,
            height: tree[panel].height,
        },
        &metrics,
        1.0,
    );
    assert!(clock_desired > 0);
    assert_eq!(with - without, clock_desired);
    assert!(with > without);
}

#[test]
fn draw_produces_clock_pixels() {
    let config = fixture_config();
    let mut clock = utc_clock(&config);
    clock.update(0);
    let area = Area {
        width: 300,
        height: 30,
        ..Area::new("Clock")
    };

    let mut surface = ImageSurface::create(Format::ARgb32, 300, 30).expect("surface");
    {
        let cr = Context::new(&surface).expect("context");
        cr.set_source_rgb(0.0, 0.0, 0.0);
        cr.paint().expect("black background");
    }
    {
        let cr = Context::new(&surface).expect("context");
        clock.draw(&cr, &area, false, 1.0);
    }
    let stride = usize::try_from(surface.stride()).expect("stride");
    let data = surface.data().expect("pixels");
    let mut non_black = 0usize;
    for y in 0..30usize {
        for x in 0..300usize {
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
    assert!(non_black > 0, "clock text drew no pixels");
}
