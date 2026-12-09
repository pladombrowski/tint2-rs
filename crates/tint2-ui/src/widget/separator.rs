//! Configured separator measurement and drawing, ported from
//! `tint2/src/separator/separator.c`.

use cairo::{Context, LineCap};
use tint2_config::{SeparatorConfig, SeparatorStyle};
use tint2_core::tint2_log;

use crate::area::{Area, AreaId, AreaTree, SizeMode};
use crate::kind::AreaKind;
use crate::layout::{BorderWidths, LayoutCtx, ResizeOutcome};

/// C `separator_compute_desired_size`'s whole-expression truncation:
/// `thickness + 2 * paddingxlr * scale + border` is evaluated as a double and
/// assigned to an `int` once.
fn main_size(
    area: &Area,
    config: &SeparatorConfig,
    scale: f64,
    horizontal: bool,
    borders: BorderWidths,
) -> i32 {
    let border = if horizontal {
        borders.left_right()
    } else {
        borders.top_bottom()
    };
    (f64::from(config.thickness) + 2.0 * f64::from(area.padding_xlr) * scale + f64::from(border))
        as i32
}

/// C `separator_compute_desired_size`.
pub(crate) fn desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    let area = &tree[id];
    let Some(widgets) = ctx.widgets else {
        return area.desired;
    };
    let AreaKind::Separator { index } = area.kind else {
        return area.desired;
    };
    let Some(config) = widgets.separators.get(index) else {
        return area.desired;
    };
    main_size(
        area,
        config,
        widgets.scale,
        ctx.horizontal,
        ctx.border_widths(area),
    )
}

/// C `resize_separator`'s `length` assignment.
///
/// C evaluates `area.height - 2 * paddingy * scale - border` as a double and
/// truncates once, so a fractional padding is not truncated before doubling.
pub(crate) fn length(area: &Area, scale: f64, horizontal: bool, borders: BorderWidths) -> i32 {
    if horizontal {
        (f64::from(area.height)
            - 2.0 * f64::from(area.padding_y) * scale
            - f64::from(borders.top_bottom())) as i32
    } else {
        (f64::from(area.width)
            - 2.0 * f64::from(area.padding_y) * scale
            - f64::from(borders.left_right())) as i32
    }
}

/// C `resize_separator`.
pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    let area = &tree[id];
    if area.size_mode != SizeMode::Fixed {
        return ResizeOutcome::Unchanged;
    }
    let Some(widgets) = ctx.widgets else {
        return crate::widget::resize_to_desired(tree, id, ctx);
    };
    let AreaKind::Separator { index } = area.kind else {
        return ResizeOutcome::Unchanged;
    };
    let Some(config) = widgets.separators.get(index) else {
        return ResizeOutcome::Unchanged;
    };
    let borders = ctx.border_widths(area);
    let target = main_size(area, config, widgets.scale, ctx.horizontal, borders);

    let area = &mut tree[id];
    let changed = if ctx.horizontal {
        if area.width == target {
            false
        } else {
            area.width = target;
            true
        }
    } else if area.height == target {
        false
    } else {
        area.height = target;
        true
    };
    if changed {
        ResizeOutcome::Changed
    } else {
        ResizeOutcome::Unchanged
    }
}

/// C `draw_separator` (line and dots styles).
pub(crate) fn draw(
    cr: &Context,
    area: &Area,
    config: &SeparatorConfig,
    length: i32,
    horizontal: bool,
) {
    match config.style {
        SeparatorStyle::Empty => {}
        SeparatorStyle::Line => draw_line(cr, area, config, length, horizontal),
        SeparatorStyle::Dots => draw_dots(cr, area, config, length, horizontal),
    }
}

fn set_color(cr: &Context, config: &SeparatorConfig) {
    let (red, green, blue, alpha) = config.color.to_cairo();
    cr.set_source_rgba(red, green, blue, alpha);
}

/// C `draw_separator_line`.
fn draw_line(cr: &Context, area: &Area, config: &SeparatorConfig, length: i32, horizontal: bool) {
    if config.thickness <= 0 {
        return;
    }
    let _ = cr.save();
    set_color(cr, config);
    cr.set_line_width(f64::from(config.thickness));
    cr.set_line_cap(LineCap::Round);
    let center_x = f64::from(area.width) / 2.0;
    let center_y = f64::from(area.height) / 2.0;
    let half = f64::from(length) / 2.0;
    if horizontal {
        cr.move_to(center_x, center_y - half);
        cr.line_to(center_x, center_y + half);
    } else {
        cr.move_to(center_x - half, center_y);
        cr.line_to(center_x + half, center_y);
    }
    cr.stroke().ok();
    let _ = cr.restore();
}

/// C `draw_separator_dots`, including the golden-ratio spacing formula.
fn draw_dots(cr: &Context, area: &Area, config: &SeparatorConfig, length: i32, horizontal: bool) {
    // C uses 3.14159265359; `f64::consts::PI` differs only beyond the
    // precision that matters for cairo arcs.
    const PI: f64 = std::f64::consts::PI;
    if config.thickness <= 0 {
        return;
    }
    let thickness = f64::from(config.thickness);
    let divisor = 1.618 * thickness - 1.0;
    if divisor <= 0.0 {
        tint2_log!(
            "separator thickness {} gives a non-positive dots divisor",
            config.thickness
        );
        return;
    }
    let length_f = f64::from(length);
    let mut num_circles = (length_f / divisor) as i32;
    let spacing = |circles: i32| {
        (length_f - f64::from(circles) * thickness) / 1.0f64.max(f64::from(circles) - 1.0)
    };
    let mut spacing_value = spacing(num_circles);
    if spacing_value > thickness {
        num_circles += 1;
    }
    spacing_value = spacing(num_circles);
    let mut offset = if horizontal {
        f64::from(area.height)
    } else {
        f64::from(area.width)
    } / 2.0
        - length_f / 2.0;
    if num_circles == 1 {
        offset += spacing_value / 2.0;
    }

    let _ = cr.save();
    set_color(cr, config);
    cr.set_line_width(0.0);
    for _ in 0..num_circles {
        if horizontal {
            cr.arc(
                f64::from(area.width) / 2.0,
                offset + thickness / 2.0,
                thickness / 2.0,
                0.0,
                2.0 * PI,
            );
        } else {
            cr.arc(
                offset + thickness / 2.0,
                f64::from(area.height) / 2.0,
                thickness / 2.0,
                0.0,
                2.0 * PI,
            );
        }
        cr.stroke_preserve().ok();
        cr.fill().ok();
        offset += thickness + spacing_value;
    }
    let _ = cr.restore();
}
