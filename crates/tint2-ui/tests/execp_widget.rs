//! Executor widget geometry, visibility and markup tests, ported from C
//! `execplugin.c::execp_compute_icon_text_geometry` / `resize_execp`.

use std::sync::Arc;

use tint2_config::{Config, ExecpConfig};
use tint2_render::{FontSpec, IconImage, TextMetrics};
use tint2_ui::layout::{LayoutCtx, ResizeOutcome, WidgetCtx, compute_desired_size};
use tint2_ui::panel::{assemble_panel_area, layout_panel_with_widgets, panel_placement};
use tint2_ui::{ExecpView, ExecpWidget};
use tint2_x11::Monitor;

fn execp_config() -> ExecpConfig {
    ExecpConfig {
        command: Some("printf text".to_owned()),
        font: Some("Sans 10".to_owned()),
        padding_xlr: 8,
        padding_y: 0,
        padding_x: 8,
        background: 0,
        ..Default::default()
    }
}

fn panel(execps: Vec<ExecpConfig>, horizontal: bool) -> Config {
    let mut config = Config::default_tint2();
    config.panel.items = "E".repeat(execps.len());
    // For vertical panels token 1 is the long axis and token 2 the thickness.
    config.panel.width = 520;
    config.panel.height = 40;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.horizontal = horizontal;
    config.panel.background = 0;
    config.execps = execps;
    config
}

fn red_icon(width: i32, height: i32) -> IconImage {
    IconImage {
        width,
        height,
        pixels: [255, 0, 0, 255].repeat((width * height) as usize),
    }
}

fn blue_icon(width: i32, height: i32) -> IconImage {
    IconImage {
        width,
        height,
        pixels: [0, 0, 255, 255].repeat((width * height) as usize),
    }
}

struct LaidOut {
    tree: tint2_ui::area::AreaTree,
    widgets: Vec<ExecpWidget>,
}

/// Assembles the panel, applies one view per executor, relayouts and refreshes
/// the stored icon/text rectangles.
fn layout(config: &Config, views: &[ExecpView]) -> LaidOut {
    let monitor = Monitor::new(0, 0, 800, 600, true);
    let placement = panel_placement(config, &monitor, 0);
    let (mut tree, panel_id, objects) = assemble_panel_area(config, &placement, 1);
    let mut widgets: Vec<ExecpWidget> = objects
        .execps
        .iter()
        .enumerate()
        .map(|(index, &area_id)| {
            ExecpWidget::new(index, &config.execps[index], &config.backgrounds, area_id)
        })
        .collect();
    for widget in &mut widgets {
        let view = views
            .iter()
            .find(|view| view.config_index == widget.config_index)
            .expect("view for executor");
        let id = widget.area_id;
        widget.apply(&config.execps[widget.config_index], &mut tree[id], view);
        tree[id].on_screen = view.on_screen && widget.has_display();
    }
    let metrics = TextMetrics::new();
    layout_panel_with_widgets(
        &mut tree,
        panel_id,
        config,
        1.0,
        &metrics,
        &mut tint2_ui::panel::PanelObjects::default(),
        None,
        &widgets,
        None,
    );
    // `layout_panel_with_widgets` only refreshes `PanelObjects`; the test owns
    // the widgets, so recompute their rectangles with the final area geometry.
    let (panel_width, panel_height) = (tree[panel_id].width, tree[panel_id].height);
    for widget in &mut widgets {
        widget.refresh_layout(
            &tree[widget.area_id],
            panel_width,
            panel_height,
            &metrics,
            1.0,
            config.panel.horizontal,
        );
    }
    LaidOut { tree, widgets }
}

fn view(index: usize, text: &str) -> ExecpView {
    ExecpView {
        config_index: index,
        on_screen: true,
        text: text.to_owned(),
        ..ExecpView::default()
    }
}

#[test]
fn horizontal_text_width_adds_padding_and_borders() {
    let config = panel(vec![execp_config()], true);
    let out = layout(&config, &[view(0, "plain text")]);
    let widget = &out.widgets[0];
    let area = &out.tree[widget.area_id];
    let metrics = TextMetrics::new();
    let (text_w, _) = metrics.measure(
        &FontSpec::parse("Sans 10"),
        "plain text",
        520,
        40,
        false,
        1.0,
    );
    assert_eq!(widget.layout.text_w, text_w);
    assert_eq!(area.width, text_w + 2 * 8);
    assert_eq!(area.height, 40);
    // Centered by default: C `execp_centered = TRUE`.
    assert_eq!(widget.layout.text_x, (area.width - text_w) / 2);
}

#[test]
fn icon_is_scaled_and_placed_before_centered_text() {
    let mut execp = execp_config();
    execp.has_icon = true;
    execp.icon_w = 20;
    execp.icon_h = 20;
    let config = panel(vec![execp], true);
    let mut view = view(0, "with icon");
    view.icon = Some(Arc::new(red_icon(16, 16)));
    view.icon_path = Some("/tmp/icon.png".to_owned());
    let out = layout(&config, &[view]);
    let widget = &out.widgets[0];
    let area = &out.tree[widget.area_id];
    assert_eq!((widget.layout.icon_w, widget.layout.icon_h), (20, 20));
    let expected = widget.layout.text_w + 8 + 20 + 2 * 8;
    assert_eq!(area.width, expected);
    assert_eq!(
        widget.layout.icon_x,
        (area.width - widget.layout.text_w - 8 - 20) / 2
    );
    assert_eq!(widget.layout.text_x, widget.layout.icon_x + 20 + 8);
    assert_eq!(widget.layout.icon_y, (area.height - 20) / 2);
}

#[test]
fn icon_only_when_text_empty_still_draws_and_sizes() {
    let mut execp = execp_config();
    execp.has_icon = true;
    execp.icon_w = 20;
    execp.icon_h = 20;
    let config = panel(vec![execp], true);
    let mut view = view(0, "");
    view.icon = Some(Arc::new(red_icon(16, 16)));
    let out = layout(&config, &[view]);
    let widget = &out.widgets[0];
    let area = &out.tree[widget.area_id];
    assert!(out.tree[widget.area_id].on_screen);
    assert_eq!(widget.layout.text_w, 0);
    // C adds the interior spacing even when the text is empty.
    assert_eq!(area.width, 20 + 8 + 2 * 8);
    assert_eq!(widget.layout.icon_x, (area.width - 8 - 20) / 2);
}

#[test]
fn empty_text_without_icon_is_hidden() {
    let config = panel(vec![execp_config()], true);
    let out = layout(&config, &[view(0, "")]);
    let widget = &out.widgets[0];
    assert!(!widget.has_display());
    assert!(!out.tree[widget.area_id].on_screen);
}

#[test]
fn one_icon_dimension_preserves_aspect_ratio() {
    let mut execp = execp_config();
    execp.has_icon = true;
    execp.icon_w = 32;
    let config = panel(vec![execp], true);
    let mut view = view(0, "icon");
    view.icon = Some(Arc::new(red_icon(16, 8)));
    let out = layout(&config, &[view]);
    let widget = &out.widgets[0];
    assert_eq!((widget.layout.icon_w, widget.layout.icon_h), (32, 16));
}

#[test]
fn markup_renders_tags_instead_of_literal_text() {
    let mut markup = execp_config();
    markup.has_markup = true;
    let mut plain = execp_config();
    plain.has_markup = false;
    let markup_config = panel(vec![markup], true);
    let plain_config = panel(vec![plain], true);
    let markup_out = layout(&markup_config, &[view(0, "<b>bold</b>")]);
    let plain_out = layout(&plain_config, &[view(0, "<b>bold</b>")]);
    let markup_width = markup_out.widgets[0].layout.text_w;
    let plain_width = plain_out.widgets[0].layout.text_w;
    assert!(markup_width > 0);
    assert!(
        markup_width < plain_width,
        "markup width {markup_width} should ignore the literal tags (plain {plain_width})"
    );
}

#[test]
fn vertical_panel_puts_text_on_a_second_line_when_icon_is_wide() {
    let mut execp = execp_config();
    execp.has_icon = true;
    execp.icon_w = 30;
    execp.icon_h = 30;
    let config = panel(vec![execp], false);
    let mut view = view(0, "below");
    view.icon = Some(Arc::new(red_icon(16, 16)));
    let out = layout(&config, &[view]);
    let widget = &out.widgets[0];
    let area = &out.tree[widget.area_id];
    assert!(
        widget.layout.icon_w > area.width / 2,
        "icon {} area width {}",
        widget.layout.icon_w,
        area.width
    );
    assert!(widget.layout.text_w > 0);
    assert_eq!(
        widget.layout.text_y,
        widget.layout.icon_y + widget.layout.icon_h + 8
    );
    assert_eq!(
        area.height,
        widget.layout.icon_h + 8 + widget.layout.text_h + 2 * 8,
        "two-line height must place the text below the icon"
    );
    assert_eq!(
        widget.layout.text_x,
        (area.width - widget.layout.text_w) / 2
    );
}

#[test]
fn non_centered_text_starts_after_padding() {
    let mut execp = execp_config();
    execp.centered = false;
    let config = panel(vec![execp], true);
    let out = layout(&config, &[view(0, "left")]);
    let widget = &out.widgets[0];
    assert_eq!(widget.layout.text_x, 8);
}

#[test]
fn horizontal_hysteresis_keeps_small_shrinks_but_reports_resized() {
    let config = panel(vec![execp_config()], true);
    let mut out = layout(&config, &[view(0, "plain text")]);
    let id = out.widgets[0].area_id;
    let natural = out.tree[id].width;
    assert!(natural > 20);
    let metrics = TextMetrics::new();
    let widget_ctx = WidgetCtx {
        scale: 1.0,
        panel_width: config.panel.width,
        panel_height: config.panel.height,
        panel_shrink: false,
        buttons: &config.buttons,
        separators: &config.separators,
        metrics: &metrics,
    };
    let ctx =
        LayoutCtx::with_widgets(true, &config.backgrounds, &widget_ctx).with_execps(&out.widgets);

    // A shrink shorter than 6 px keeps the current width but C still reports
    // `resized = TRUE`.
    out.tree[id].width = natural + 3;
    assert_eq!(compute_desired_size(&out.tree, id, &ctx), natural + 3);
    out.tree[id].resize_needed = true;
    assert_eq!(ctx.resize_widget(&mut out.tree, id), ResizeOutcome::Changed);
    assert_eq!(out.tree[id].width, natural + 3);

    // A shrink of 6 px or more applies.
    out.tree[id].width = natural + 10;
    assert_eq!(compute_desired_size(&out.tree, id, &ctx), natural);
    out.tree[id].resize_needed = true;
    assert_eq!(ctx.resize_widget(&mut out.tree, id), ResizeOutcome::Changed);
    assert_eq!(out.tree[id].width, natural);

    // Growth always applies.
    out.tree[id].width = natural - 10;
    assert_eq!(compute_desired_size(&out.tree, id, &ctx), natural);
    out.tree[id].resize_needed = true;
    assert_eq!(ctx.resize_widget(&mut out.tree, id), ResizeOutcome::Changed);
    assert_eq!(out.tree[id].width, natural);
}

#[test]
fn vertical_icon_only_height_uses_the_empty_line_height() {
    let mut execp = execp_config();
    execp.has_icon = true;
    execp.icon_w = 10;
    execp.icon_h = 10;
    let config = panel(vec![execp], false);
    let mut icon_view = view(0, "");
    icon_view.icon = Some(Arc::new(red_icon(16, 16)));
    let out = layout(&config, &[icon_view]);
    let widget = &out.widgets[0];
    let line_height = TextMetrics::new().measure_empty_height(&FontSpec::parse("Sans 10"), 1.0);
    assert!(line_height > 0);
    assert_eq!(widget.layout.text_h, line_height);
    assert_eq!(widget.layout.text_w, 0);
    // Vertical padding comes from `padding_xlr` (8), so the icon-only area is
    // max(line height, icon height) + 16.
    let expected = (line_height + 2 * 8).max(10 + 2 * 8);
    assert_eq!(out.tree[widget.area_id].height, expected);
}

#[test]
fn changed_icon_pixels_mark_apply_changed() {
    let mut execp = execp_config();
    execp.has_icon = true;
    execp.icon_w = 20;
    execp.icon_h = 20;
    let config = panel(vec![execp], true);
    let mut widget = ExecpWidget::new(0, &config.execps[0], &config.backgrounds, 0);
    let mut area = tint2_ui::area::Area::new("execp");
    let mut first = view(0, "same");
    first.icon = Some(Arc::new(red_icon(16, 16)));
    first.icon_path = Some("/tmp/icon.png".to_owned());
    assert!(widget.apply(&config.execps[0], &mut area, &first));

    let mut second = first.clone();
    second.icon = Some(Arc::new(blue_icon(16, 16)));
    assert!(widget.apply(&config.execps[0], &mut area, &second));
    assert_eq!(
        widget.icon.as_ref().map(|icon| icon.pixel(0, 0)),
        Some((0, 0, 255, 255))
    );
}
