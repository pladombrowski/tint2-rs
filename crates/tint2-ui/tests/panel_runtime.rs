//! Pure panel geometry, `panel_items` assembly and static object sizing tests.
//!
//! These tests never open an X connection; the X11 window path is covered by
//! `scripts/smoke-static-panel.sh` and `scripts/visual-diff.sh`.

use std::path::Path;

use cairo::{Context, Format, ImageSurface};
use tint2_config::{Background, Color, Config, MouseState, Position, parse_file};
use tint2_render::{AreaGeom, FontSpec, TextMetrics, draw_background};
use tint2_ui::kind::AreaKind;
use tint2_ui::panel::{
    PanelObjects, assemble_panel_area, layout_panel, panel_placement, panel_position, panel_scale,
    shrink_placement,
};
use tint2_ui::render::{
    hidden_strip_offset, paint_repeating_pattern, tile_spans, wallpaper_origin,
};
use tint2_x11::{Monitor, PanelPosition};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/configs/panel-buttons.tint2rc"
);

fn fixture_config() -> Config {
    let (mut config, _) = parse_file(Path::new(FIXTURE)).expect("fixture config parses");
    config.finalize(800, 300);
    config
}

fn default_config() -> Config {
    let mut config = Config::default_tint2();
    config.finalize(800, 300);
    config
}

fn monitor(width: i32, height: i32) -> Monitor {
    Monitor::new(0, 0, width, height, true)
}

fn fixture_setup() -> (Config, tint2_x11::PanelPlacement) {
    let config = fixture_config();
    let placement = panel_placement(&config, &monitor(800, 300), 0);
    (config, placement)
}

fn image_pixel(surface: &mut ImageSurface, x: usize, y: usize) -> u32 {
    let stride = usize::try_from(surface.stride()).expect("stride");
    let data = surface.data().expect("pixels");
    let offset = y * stride + x * 4;
    u32::from_ne_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn filled_surface(width: i32, height: i32, pixels: &[u32]) -> ImageSurface {
    let mut surface = ImageSurface::create(Format::ARgb32, width, height).expect("surface");
    let stride = usize::try_from(surface.stride()).expect("stride");
    {
        let mut data = surface.data().expect("pixels");
        for (index, pixel) in pixels.iter().enumerate() {
            let row = index / usize::try_from(width).expect("width");
            let column = index % usize::try_from(width).expect("width");
            let offset = row * stride + column * 4;
            data[offset..offset + 4].copy_from_slice(&pixel.to_ne_bytes());
        }
    }
    surface
}

fn layout_fixture() -> (Config, tint2_ui::area::AreaTree, usize, PanelObjects) {
    let (config, placement) = fixture_setup();
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let metrics = TextMetrics::new();
    layout_panel(&mut tree, panel, &config, 1.0, &metrics, &mut objects);
    (config, tree, panel, objects)
}

#[test]
fn fixture_top_center_geometry_matches_c() {
    let (_, placement) = fixture_setup();
    assert_eq!(
        (placement.x, placement.y, placement.width, placement.height),
        (100, 0, 600, 40)
    );
    assert_eq!(placement.hidden_width, 600);
    assert_eq!(placement.hidden_height, 5);
    assert!(placement.horizontal);
    assert_eq!(
        placement.position,
        PanelPosition::TOP | PanelPosition::CENTER
    );
}

#[test]
fn vertical_left_center_geometry_transposes_size_and_centers_y() {
    let mut config = default_config();
    config.panel.horizontal = false;
    config.panel.position = Position::LEFT | Position::CENTER;
    config.panel.width = 200;
    config.panel.height = 30;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.margin_x = 10;
    config.panel.margin_y = 20;
    config.panel.autohide_height = 5;

    let placement = panel_placement(&config, &monitor(800, 300), 0);
    // Vertical: token 1 is the long side, token 2 the thickness.
    assert_eq!((placement.width, placement.height), (30, 200));
    assert_eq!((placement.x, placement.y), (10, 50));
    assert_eq!((placement.hidden_width, placement.hidden_height), (5, 200));
    assert_eq!(
        placement.position,
        PanelPosition::LEFT | PanelPosition::CENTER
    );
}

#[test]
fn bottom_right_geometry_uses_margins() {
    let mut config = default_config();
    config.panel.position = Position::BOTTOM | Position::RIGHT;
    config.panel.width = 200;
    config.panel.height = 30;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.margin_x = 7;
    config.panel.margin_y = 9;

    let placement = panel_placement(&config, &monitor(800, 300), 0);
    assert_eq!((placement.x, placement.y), (593, 261));
    assert_eq!((placement.width, placement.height), (200, 30));
    assert_eq!(placement.hidden_height, 5);
}

#[test]
fn panel_scale_matches_c_formula_and_reset_bounds() {
    let mut config = default_config();
    config.panel.scale_dpi_ref = 48.0;
    config.panel.scale_screen_ref = 150.0;
    let mut monitor = monitor(800, 300);
    monitor.dpi = 96;
    assert_eq!(panel_scale(&config, &monitor), 4.0);

    // Out of range resets to 1.0 (96 / 1 = 96).
    config.panel.scale_dpi_ref = 1.0;
    config.panel.scale_screen_ref = 0.0;
    assert_eq!(panel_scale(&config, &monitor), 1.0);

    // Screen-height-only scale is multiplied in.
    config.panel.scale_dpi_ref = 0.0;
    config.panel.scale_screen_ref = 100.0;
    assert_eq!(panel_scale(&config, &monitor), 3.0);

    // The scale multiplies the configured panel size.
    config.panel.width = 100;
    config.panel.height = 40;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.position = Position::TOP | Position::LEFT;
    config.panel.margin_x = 0;
    let placement = panel_placement(&config, &monitor, 0);
    assert_eq!((placement.width, placement.height), (300, 120));
}

#[test]
fn position_flags_map_to_x11_bits() {
    assert_eq!(
        panel_position(Position::TOP | Position::CENTER),
        PanelPosition::TOP | PanelPosition::CENTER
    );
    assert_eq!(
        panel_position(Position::BOTTOM | Position::RIGHT),
        PanelPosition::BOTTOM | PanelPosition::RIGHT
    );
    assert_eq!(
        panel_position(Position::LEFT | Position::CENTER),
        PanelPosition::LEFT | PanelPosition::CENTER
    );
}

#[test]
fn fixture_items_produce_three_buttons_separator_and_freespace() {
    let (config, placement) = fixture_setup();
    let (tree, panel, objects) = assemble_panel_area(&config, &placement, 1);

    let kinds: Vec<AreaKind> = tree.children(panel).map(|id| tree[id].kind).collect();
    assert_eq!(
        kinds,
        vec![
            AreaKind::Button { index: 0 },
            AreaKind::Separator { index: 0 },
            AreaKind::Button { index: 1 },
            AreaKind::Freespace,
            AreaKind::Button { index: 2 },
        ]
    );
    assert_eq!(objects.buttons.len(), 3);
    assert_eq!(objects.separators.len(), 1);
    assert_eq!(objects.freespaces.len(), 1);
    assert!(objects.taskbars.is_empty());
    assert!(tree.children(panel).all(|id| tree[id].on_screen));

    assert_eq!(tree[objects.buttons[0]].background, 0);
    assert_eq!(tree[objects.buttons[1]].background, 1);
    assert_eq!(tree[objects.buttons[2]].background, 0);
    assert_eq!(tree[objects.separators[0]].background, 0);
    assert_eq!(tree[objects.buttons[0]].padding_xlr, 8);
    assert_eq!(tree[objects.separators[0]].padding_xlr, 1);
}

#[test]
fn repeated_singletons_append_the_same_area_and_taskbars_repeat() {
    let mut config = default_config();
    config.panel.items = "CCT".to_owned();
    config.panel.items_set = true;
    let placement = panel_placement(&config, &monitor(800, 300), 0);
    let (tree, panel, objects) = assemble_panel_area(&config, &placement, 2);

    let children: Vec<usize> = tree.children(panel).collect();
    assert_eq!(children.len(), 4);
    assert_eq!(children[0], children[1]);
    assert_eq!(tree[children[0]].kind, AreaKind::Clock);
    assert!(!tree[children[0]].on_screen);
    assert_eq!(objects.taskbars.len(), 2);
    assert_eq!(children[2], objects.taskbars[0]);
    assert_eq!(children[3], objects.taskbars[1]);

    config.panel.items = "TT".to_owned();
    let (tree, panel, objects) = assemble_panel_area(&config, &placement, 2);
    let children: Vec<usize> = tree.children(panel).collect();
    assert_eq!(
        children,
        vec![
            objects.taskbars[0],
            objects.taskbars[1],
            objects.taskbars[0],
            objects.taskbars[1]
        ]
    );
    assert!(tree.children(panel).all(|id| !tree[id].on_screen));
}

#[test]
fn freespace_is_skipped_when_taskbars_are_present() {
    let mut config = default_config();
    config.panel.items = "FT".to_owned();
    config.panel.items_set = true;
    let placement = panel_placement(&config, &monitor(800, 300), 0);
    let (tree, panel, objects) = assemble_panel_area(&config, &placement, 1);
    assert!(objects.freespaces.is_empty());
    assert_eq!(tree.children(panel).count(), 1);

    config.panel.items = "F".to_owned();
    let (tree, panel, objects) = assemble_panel_area(&config, &placement, 1);
    assert_eq!(objects.freespaces.len(), 1);
    assert_eq!(tree.children(panel).count(), 1);
}

#[test]
fn missing_objects_and_unknown_letters_are_skipped() {
    let mut config = fixture_config();
    config.panel.items = "PPPPX:".to_owned();
    config.panel.items_set = true;
    config.separators.clear();
    let placement = panel_placement(&config, &monitor(800, 300), 0);
    let (tree, panel, objects) = assemble_panel_area(&config, &placement, 1);
    // Four P letters but only three configured buttons; the missing separator
    // config means the ':' is skipped too, and 'X' is ignored.
    assert_eq!(objects.buttons.len(), 3);
    assert!(objects.separators.is_empty());
    assert_eq!(tree.children(panel).count(), 3);
}

#[test]
fn fixture_layout_measures_button_text_and_separator() {
    let (config, tree, panel, objects) = layout_fixture();
    let metrics = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let scale = 1.0;

    let expected_width = |text: &str| {
        let (width, _) = metrics.measure(&font, text, 600, 40, false, scale);
        width + 2 * 8
    };

    for (index, text) in ["one", "two", "three"].iter().enumerate() {
        let id = objects.buttons[index];
        assert_eq!(
            tree[id].width,
            expected_width(text),
            "button {index} ({text}) width"
        );
        assert_eq!(tree[id].height, 40);
        let layout = objects.button_layouts[index];
        assert_eq!(layout.icon_w, 0);
        assert_eq!(layout.icon_h, 0);
        assert_eq!(layout.text_w, expected_width(text) - 16);
        assert_eq!(layout.text_x, 8);
        assert_eq!(layout.text_y, (40 - layout.text_h) / 2);
    }

    let separator = objects.separators[0];
    assert_eq!(tree[separator].width, 1 + 2);
    assert_eq!(objects.separator_lengths[0], 40);

    let freespace = objects.freespaces[0];
    let other_widths: i32 = objects
        .buttons
        .iter()
        .chain(objects.separators.iter())
        .map(|&id| tree[id].width)
        .sum();
    // C freespace_get_max_size: panel width minus siblings and their panel
    // spacing, minus one paddingxlr (scaled) and the panel border.
    let expected = (600.0 - (f64::from(other_widths) + 4.0 * 4.0) - 0.0 - 6.0) as i32;
    assert_eq!(tree[freespace].width, expected);
    assert!(tree[freespace].width > 0);

    // Left alignment: padding_xlr, siblings separated by padding_x, and the
    // right padding closes the panel exactly.
    let mut x = 6;
    for id in tree.children(panel) {
        assert_eq!(tree[id].x, x, "area {} x", tree[id].name);
        x += tree[id].width + config.panel.padding_x;
    }
    // `x` includes one trailing spacing value; the last child's right edge is
    // the panel width (the freespace absorbs the leftover exactly).
    assert_eq!(x - config.panel.padding_x, 600);
}

#[test]
fn separator_length_honours_cross_padding() {
    let mut config = fixture_config();
    config.panel.items = ":".to_owned();
    config.panel.items_set = true;
    config.panel.padding_xlr = 0;
    config.panel.padding_x = 0;
    config.separators[0].padding_y = 2;
    let placement = panel_placement(&config, &monitor(800, 300), 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let metrics = TextMetrics::new();
    layout_panel(&mut tree, panel, &config, 1.0, &metrics, &mut objects);
    assert_eq!(objects.separator_lengths[0], 40 - 2 * 2);
}

#[test]
fn button_with_icon_reserves_cross_axis_size() {
    let mut config = fixture_config();
    config.panel.items = "P".to_owned();
    config.panel.items_set = true;
    config.panel.padding_xlr = 0;
    config.panel.padding_x = 0;
    config.buttons[0].text = Some("x".to_owned());
    config.buttons[0].icon_name = Some("nonexistent-icon-for-test".to_owned());
    config.buttons[0].padding_y = 0;
    config.buttons[0].max_icon_size = 0;
    let placement = panel_placement(&config, &monitor(800, 300), 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let metrics = TextMetrics::new();
    layout_panel(&mut tree, panel, &config, 1.0, &metrics, &mut objects);

    let button = objects.buttons[0];
    let layout = objects.button_layouts[0];
    // Horizontal panel, no vertical padding or borders: icon is panel height.
    assert_eq!((layout.icon_w, layout.icon_h), (40, 40));
    let (text_width, _) = metrics.measure(&FontSpec::parse("Sans 10"), "x", 600, 40, false, 1.0);
    // Button padding sets both padding_xlr and the interior padding to 8.
    let interior = 8;
    assert_eq!(tree[button].width, text_width + 40 + interior + 2 * 8);
    // Centered icon+text pair.
    assert_eq!(
        layout.icon_x,
        (tree[button].width - text_width - interior - 40) / 2
    );
    assert_eq!(layout.text_x, layout.icon_x + 40 + interior);
}

#[test]
fn shrink_makes_freespace_desired_size_zero() {
    let mut config = fixture_config();
    config.panel.shrink = true;
    let placement = panel_placement(&config, &monitor(800, 300), 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let metrics = TextMetrics::new();
    layout_panel(&mut tree, panel, &config, 1.0, &metrics, &mut objects);
    assert_eq!(tree[objects.freespaces[0]].width, 0);
}

#[test]
fn shrink_placement_shrinks_and_recenters() {
    let mut config = fixture_config();
    config.panel.shrink = true;
    let monitor = monitor(800, 300);
    let mut placement = panel_placement(&config, &monitor, 0);
    assert_eq!((placement.width, placement.x), (600, 100));

    assert!(shrink_placement(
        &config,
        &monitor,
        &mut placement,
        200,
        600
    ));
    assert_eq!((placement.width, placement.x), (200, 300));
    assert_eq!(placement.hidden_width, 200);
    // Repeated call with the same desired size is stable.
    assert!(!shrink_placement(
        &config,
        &monitor,
        &mut placement,
        200,
        600
    ));
}

#[test]
fn shrink_uses_computed_desired_size_and_is_stable() {
    use tint2_ui::layout::{LayoutCtx, WidgetCtx, compute_desired_size};

    let mut config = fixture_config();
    config.panel.shrink = true;
    let monitor = monitor(800, 300);
    let mut placement = panel_placement(&config, &monitor, 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let metrics = TextMetrics::new();
    layout_panel(&mut tree, panel, &config, 1.0, &metrics, &mut objects);

    let desired = {
        let widgets = WidgetCtx {
            scale: 1.0,
            panel_width: tree[panel].width,
            panel_height: tree[panel].height,
            panel_shrink: true,
            buttons: &config.buttons,
            separators: &config.separators,
            metrics: &metrics,
        };
        let ctx = LayoutCtx::with_widgets(true, &config.backgrounds, &widgets);
        compute_desired_size(&tree, panel, &ctx)
    };
    assert!(desired > 0 && desired < 600);
    assert!(shrink_placement(
        &config,
        &monitor,
        &mut placement,
        desired,
        600
    ));
    assert_eq!(placement.width, desired);
    assert_eq!(placement.x, (800 - desired) / 2);

    // Apply the shrink and relayout: the next desired size is identical, so a
    // repeated shrink in the event loop is a no-op.
    tree[panel].width = desired;
    layout_panel(&mut tree, panel, &config, 1.0, &metrics, &mut objects);
    let again = {
        let widgets = WidgetCtx {
            scale: 1.0,
            panel_width: tree[panel].width,
            panel_height: tree[panel].height,
            panel_shrink: true,
            buttons: &config.buttons,
            separators: &config.separators,
            metrics: &metrics,
        };
        let ctx = LayoutCtx::with_widgets(true, &config.backgrounds, &widgets);
        compute_desired_size(&tree, panel, &ctx)
    };
    assert_eq!(again, desired);
    assert!(!shrink_placement(
        &config,
        &monitor,
        &mut placement,
        again,
        600
    ));
}

#[test]
fn shrink_placement_caps_at_max_size() {
    let mut config = fixture_config();
    config.panel.shrink = true;
    let monitor = monitor(800, 300);
    let mut placement = panel_placement(&config, &monitor, 0);
    placement.width = 200;
    placement.x = 300;

    assert!(shrink_placement(
        &config,
        &monitor,
        &mut placement,
        1000,
        600
    ));
    assert_eq!(placement.width, 600);
    assert_eq!(placement.x, 100);
}

#[test]
fn shrink_false_leaves_placement_unchanged() {
    let mut config = fixture_config();
    config.panel.shrink = false;
    let monitor = monitor(800, 300);
    let mut placement = panel_placement(&config, &monitor, 0);
    let before = placement.clone();
    assert!(!shrink_placement(
        &config,
        &monitor,
        &mut placement,
        200,
        600
    ));
    assert_eq!(placement, before);
}

#[test]
fn vertical_shrink_recenters_y_after_resize() {
    let mut config = default_config();
    config.panel.shrink = true;
    config.panel.horizontal = false;
    config.panel.position = Position::LEFT | Position::CENTER;
    config.panel.width = 200;
    config.panel.height = 30;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    let monitor = monitor(800, 300);
    let mut placement = panel_placement(&config, &monitor, 0);
    assert_eq!(
        (placement.width, placement.height, placement.y),
        (30, 200, 50)
    );

    assert!(shrink_placement(
        &config,
        &monitor,
        &mut placement,
        120,
        200
    ));
    assert_eq!(
        (placement.width, placement.height, placement.y),
        (30, 120, 90)
    );
}

#[test]
fn vertical_freespace_uses_padding_y_and_truncates_per_child() {
    let mut config = fixture_config();
    config.panel.items = "FPP".to_owned();
    config.panel.items_set = true;
    config.panel.horizontal = false;
    config.panel.position = Position::LEFT | Position::CENTER;
    config.panel.width = 200;
    config.panel.height = 40;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.scale_dpi_ref = 64.0;
    config.panel.padding_xlr = 3;
    config.panel.padding_y = 1;
    config.panel.padding_x = 2;
    let mut monitor = monitor(800, 300);
    monitor.dpi = 96;
    let scale = panel_scale(&config, &monitor);
    assert_eq!(scale, 1.5);
    let placement = panel_placement(&config, &monitor, 0);
    assert_eq!((placement.width, placement.height), (60, 300));

    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let metrics = TextMetrics::new();
    layout_panel(&mut tree, panel, &config, scale, &metrics, &mut objects);

    let heights: Vec<i32> = objects.buttons.iter().map(|&id| tree[id].height).collect();
    // C accumulates `int += child_size + paddingy * scale` with a per-child
    // truncation. paddingy is 1 and scale is 1.5, so each child adds 1.5 and
    // the fraction is discarded on every assignment.
    let used = ((f64::from(heights[0]) + 1.5) as i32) + ((f64::from(heights[1]) + 1.5) as i32);
    let remaining =
        (f64::from(panel_height(&tree, panel)) - f64::from(used) - 0.0 - 3.0 * 1.5) as i32;
    let freespace = objects.freespaces[0];
    assert_eq!(tree[freespace].height, remaining);
    // Double-level accumulation would have kept the extra 0.5 + 0.5 = 1 px.
    let whole_double = (f64::from(panel_height(&tree, panel))
        - (f64::from(heights[0]) + 1.5 + f64::from(heights[1]) + 1.5)
        - 0.0
        - 3.0 * 1.5) as i32;
    assert_eq!(remaining, whole_double + 1);
}

fn panel_height(tree: &tint2_ui::area::AreaTree, panel: usize) -> i32 {
    tree[panel].height
}

#[test]
fn separator_fractional_padding_truncates_once() {
    let mut config = fixture_config();
    config.panel.items = ":".to_owned();
    config.panel.items_set = true;
    config.panel.scale_dpi_ref = 64.0;
    config.separators[0].thickness = 0;
    config.separators[0].padding_xlr = 1;
    config.separators[0].padding_y = 0;
    let mut monitor = monitor(800, 300);
    monitor.dpi = 96;
    let scale = panel_scale(&config, &monitor);
    assert_eq!(scale, 1.5);
    let placement = panel_placement(&config, &monitor, 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let metrics = TextMetrics::new();
    layout_panel(&mut tree, panel, &config, scale, &metrics, &mut objects);
    // 0 + 2 * 1 * 1.5 = 3, not 0 + 2 * trunc(1 * 1.5) = 2.
    assert_eq!(tree[objects.separators[0]].width, 3);
}

#[test]
fn panel_background_radius_is_clamped_and_drawn_rounded() {
    use tint2_ui::render::{clamped_panel_background, panel_background_thickness};

    let mut background = Background::test_solid(Color::rgb8(32, 38, 52), 0);
    background.radius = 20;
    let mut config = default_config();
    config.panel.height = 20;
    config.panel.fractional_height = false;
    let thickness = panel_background_thickness(&config, &monitor(800, 300));
    assert_eq!(thickness, 20);

    let clamped = clamped_panel_background(&background, thickness).expect("clamped");
    assert_eq!(clamped.radius, 10);

    let mut surface = ImageSurface::create(Format::ARgb32, 40, 20).expect("surface");
    {
        let cr = Context::new(&surface).expect("context");
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 40, 20),
            &clamped,
            MouseState::Normal,
            None,
            &[],
        );
    }
    surface.flush();
    let stride = usize::try_from(surface.stride()).expect("stride");
    let data = surface.data().expect("pixels");
    let alpha = |x: usize, y: usize| {
        let offset = y * stride + x * 4;
        (u32::from_ne_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) >> 24) as u8
    };
    assert!(alpha(0, 0) < 128, "clamped corner must not be filled");
    assert_eq!(alpha(20, 10), 255);

    background.radius = 5;
    assert!(clamped_panel_background(&background, thickness).is_none());
}

#[test]
fn panel_background_thickness_resolves_both_orientations_and_fractions() {
    use tint2_ui::render::{clamped_panel_background, panel_background_thickness};

    let monitor = monitor(800, 300);
    let mut background = Background::test_solid(Color::rgb8(32, 38, 52), 0);
    background.radius = 30;

    // Vertical 200x40: the height token is the thickness axis (monitor width
    // after transposition); non-fractional raw 40 -> limit 20.
    let mut vertical = default_config();
    vertical.panel.horizontal = false;
    vertical.panel.width = 200;
    vertical.panel.height = 40;
    vertical.panel.fractional_width = false;
    vertical.panel.fractional_height = false;
    assert_eq!(panel_background_thickness(&vertical, &monitor), 40);
    assert_eq!(
        clamped_panel_background(&background, 40)
            .expect("vertical clamp")
            .radius,
        20
    );

    // Horizontal 100% x 10% on a 300-high monitor: resolved thickness is 30,
    // before panel scale, limit 15.
    let mut fractional = default_config();
    fractional.panel.horizontal = true;
    fractional.panel.width = 100;
    fractional.panel.height = 10;
    fractional.panel.fractional_width = true;
    fractional.panel.fractional_height = true;
    fractional.panel.margin_x = 0;
    fractional.panel.margin_y = 0;
    let thickness = panel_background_thickness(&fractional, &monitor);
    assert_eq!(thickness, 30);
    assert_eq!(
        clamped_panel_background(&background, thickness)
            .expect("fractional clamp")
            .radius,
        15
    );

    // Vertical fractional height uses the monitor width axis.
    let mut vertical_fractional = default_config();
    vertical_fractional.panel.horizontal = false;
    vertical_fractional.panel.width = 200;
    vertical_fractional.panel.height = 10;
    vertical_fractional.panel.fractional_width = false;
    vertical_fractional.panel.fractional_height = true;
    vertical_fractional.panel.margin_x = 0;
    assert_eq!(
        panel_background_thickness(&vertical_fractional, &monitor),
        80
    );
}

#[test]
fn hidden_strip_offsets_cover_all_four_positions() {
    let (config, mut placement) = fixture_setup();
    assert_eq!(hidden_strip_offset(&placement), (0, 0));

    placement.position = PanelPosition::BOTTOM | PanelPosition::CENTER;
    assert_eq!(
        hidden_strip_offset(&placement),
        (0, placement.height - placement.hidden_height)
    );

    let mut vertical = config.clone();
    vertical.panel.horizontal = false;
    vertical.panel.position = Position::LEFT | Position::CENTER;
    vertical.panel.width = 200;
    vertical.panel.height = 30;
    vertical.panel.fractional_width = false;
    vertical.panel.fractional_height = false;
    let mut placement = panel_placement(&vertical, &monitor(800, 300), 0);
    assert_eq!(hidden_strip_offset(&placement), (0, 0));

    placement.position = PanelPosition::RIGHT | PanelPosition::CENTER;
    assert_eq!(
        hidden_strip_offset(&placement),
        (placement.width - placement.hidden_width, 0)
    );
}

#[test]
fn wallpaper_origin_uses_translated_coordinates_and_hidden_offsets() {
    let (_, mut placement) = fixture_setup();
    assert_eq!(
        wallpaper_origin((-13, 7), &placement, false),
        (-13, 7),
        "negative root origins must pass through"
    );
    assert_eq!(wallpaper_origin((100, 0), &placement, true), (100, 0));

    placement.position = PanelPosition::BOTTOM | PanelPosition::CENTER;
    let diff = placement.height - placement.hidden_height;
    assert_eq!(
        wallpaper_origin((100, 35), &placement, true),
        (100, 35 - diff)
    );

    placement.horizontal = false;
    placement.position = PanelPosition::RIGHT | PanelPosition::CENTER;
    placement.width = 30;
    placement.height = 200;
    placement.hidden_width = 5;
    placement.hidden_height = 200;
    assert_eq!(
        wallpaper_origin((25, -7), &placement, true),
        (25 - (30 - 5), -7)
    );
}

#[test]
fn tile_spans_larger_root_is_one_copy() {
    let spans = tile_spans((100, 0), 600, 40, 1000, 500).expect("one span");
    assert_eq!(spans.len(), 1);
    assert_eq!((spans[0].src_x, spans[0].src_y), (100, 0));
    assert_eq!((spans[0].dest_x, spans[0].dest_y), (0, 0));
    assert_eq!((spans[0].width, spans[0].height), (600, 40));
}

#[test]
fn tile_spans_smaller_root_wraps_with_modulo_and_covers_panel() {
    let spans = tile_spans((100, 0), 600, 40, 64, 64).expect("tiled spans");
    assert!(spans.len() > 1);
    assert_eq!((spans[0].src_x, spans[0].src_y), (100 % 64, 0));
    for span in &spans {
        assert!(span.src_x >= 0 && span.src_x + span.width <= 64);
        assert!(span.src_y >= 0 && span.src_y + span.height <= 64);
        assert!(span.dest_x >= 0 && span.dest_x + span.width <= 600);
        assert!(span.dest_y >= 0 && span.dest_y + span.height <= 40);
    }
    let mut row_coverage = [0i32; 40];
    for span in &spans {
        for y in span.dest_y..span.dest_y + span.height {
            row_coverage[usize::try_from(y).expect("row")] += span.width;
        }
    }
    assert!(row_coverage.iter().all(|&covered| covered == 600));
}

#[test]
fn tile_spans_handles_negative_and_odd_origins() {
    let spans = tile_spans((-3, -5), 20, 10, 64, 64).expect("spans");
    assert_eq!((spans[0].src_x, spans[0].src_y), (61, 59));
    assert_eq!((spans[0].width, spans[0].height), (3, 5));
}

#[test]
fn tile_spans_caps_pathological_wallpapers() {
    assert!(tile_spans((0, 0), 600, 40, 1, 1).is_none());
    assert!(tile_spans((0, 0), 600, 40, 64, 64).is_some());
    assert!(tile_spans((0, 0), 0, 40, 64, 64).is_none());
    assert!(tile_spans((0, 0), 600, 40, 0, 64).is_none());
}

#[test]
fn repeating_pattern_handles_1x1_and_2x2_wallpapers() {
    // 1x1 opaque red: every destination pixel is red, never black.
    let red = filled_surface(1, 1, &[0xffff_0000]);
    let mut destination = ImageSurface::create(Format::ARgb32, 8, 8).expect("destination");
    {
        let cr = Context::new(&destination).expect("context");
        paint_repeating_pattern(&cr, &red, (0, 0), 1, 1, 8, 8);
    }
    destination.flush();
    for y in 0..8 {
        for x in 0..8 {
            assert_eq!(image_pixel(&mut destination, x, y), 0xffff_0000);
        }
    }

    // 2x2 checker: red, green / blue, white repeats without interpolation.
    let checker = filled_surface(2, 2, &[0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0xffff_ffff]);
    let mut destination = ImageSurface::create(Format::ARgb32, 4, 4).expect("destination");
    {
        let cr = Context::new(&destination).expect("context");
        paint_repeating_pattern(&cr, &checker, (0, 0), 2, 2, 4, 4);
    }
    destination.flush();
    assert_eq!(image_pixel(&mut destination, 0, 0), 0xffff_0000);
    assert_eq!(image_pixel(&mut destination, 1, 0), 0xff00_ff00);
    assert_eq!(image_pixel(&mut destination, 0, 1), 0xff00_00ff);
    assert_eq!(image_pixel(&mut destination, 1, 1), 0xffff_ffff);
    assert_eq!(image_pixel(&mut destination, 2, 2), 0xffff_0000);
    assert_eq!(image_pixel(&mut destination, 3, 3), 0xffff_ffff);

    // A non-zero origin shifts the pattern: (1,1) starts at the white pixel.
    let mut destination = ImageSurface::create(Format::ARgb32, 2, 2).expect("destination");
    {
        let cr = Context::new(&destination).expect("context");
        paint_repeating_pattern(&cr, &checker, (1, 1), 2, 2, 2, 2);
    }
    destination.flush();
    assert_eq!(image_pixel(&mut destination, 0, 0), 0xffff_ffff);
    assert_eq!(image_pixel(&mut destination, 1, 0), 0xff00_00ff);

    // Negative origins wrap with rem_euclid: (-1,-1) selects the same (1,1)
    // source pixel as a 2x2 pattern origin.
    let mut destination = ImageSurface::create(Format::ARgb32, 2, 2).expect("destination");
    {
        let cr = Context::new(&destination).expect("context");
        paint_repeating_pattern(&cr, &checker, (-1, -1), 2, 2, 2, 2);
    }
    destination.flush();
    assert_eq!(image_pixel(&mut destination, 0, 0), 0xffff_ffff);
    assert_eq!(image_pixel(&mut destination, 1, 0), 0xff00_00ff);
}

#[test]
fn two_freespaces_split_the_leftover() {
    let mut config = fixture_config();
    config.panel.items = "PFFP".to_owned();
    config.panel.items_set = true;
    let placement = panel_placement(&config, &monitor(800, 300), 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let metrics = TextMetrics::new();
    layout_panel(&mut tree, panel, &config, 1.0, &metrics, &mut objects);

    let widths: Vec<i32> = objects
        .freespaces
        .iter()
        .map(|&id| tree[id].width)
        .collect();
    assert!(widths[0] > 0);

    // C `freespace_get_max_size`: siblings count with their panel spacing,
    // freespace areas do not, and only one `paddingxlr` is reserved.
    let button_widths: Vec<i32> = objects.buttons.iter().map(|&id| tree[id].width).collect();
    let used =
        (button_widths[0] + config.panel.padding_x) + (button_widths[1] + config.panel.padding_x);
    let leftover = 600 - used - config.panel.padding_xlr;
    assert_eq!(widths, vec![leftover / 2, leftover / 2]);
}
