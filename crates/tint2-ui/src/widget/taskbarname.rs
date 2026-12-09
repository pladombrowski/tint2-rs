//! Taskbar desktop-name label, ported from `tint2/src/taskbar/taskbarname.c`.
//!
//! The area is a fixed first child of its taskbar: its main-axis size is the
//! measured text plus padding and borders, and its cross axis fills the
//! taskbar. Text is centered, not ellipsized, and drawn with the configured
//! `taskbar_name_font` (bold default font when unset).

use cairo::Context;
use tint2_config::Color;
use tint2_render::{FontSpec, draw_text_line};

use crate::area::{AreaId, AreaTree};
use crate::layout::{LayoutCtx, ResizeOutcome};

/// Desktop label and font for one name area.
fn name_for<'a>(ctx: &'a LayoutCtx<'_>, desktop: usize) -> Option<(&'a str, &'a FontSpec)> {
    let state = ctx.taskbars?;
    let text = state.name_texts.get(desktop)?;
    Some((text.as_str(), &state.name_font))
}

/// C `taskbarname_compute_desired_size`.
pub(crate) fn desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    let area = &tree[id];
    let Some(widgets) = ctx.widgets else {
        return area.desired;
    };
    let crate::kind::AreaKind::TaskbarName { desktop } = area.kind else {
        return area.desired;
    };
    let Some((text, font)) = name_for(ctx, desktop) else {
        return area.desired;
    };
    let (name_w, name_h) = widgets.metrics.measure(
        font,
        text,
        widgets.panel_width,
        widgets.panel_height,
        false,
        widgets.scale,
    );
    let borders = ctx.border_widths(area);
    let padding = (2.0 * f64::from(area.padding_xlr) * widgets.scale) as i32;
    if ctx.horizontal {
        name_w + padding + borders.left_right()
    } else {
        name_h + padding + borders.top_bottom()
    }
}

/// C `resize_taskbarname`.
pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    let desired = desired_size(tree, id, ctx);
    let area = &mut tree[id];
    let current = if ctx.horizontal {
        area.width
    } else {
        area.height
    };
    if current == desired {
        return ResizeOutcome::Unchanged;
    }
    if ctx.horizontal {
        area.width = desired;
    } else {
        area.height = desired;
    }
    area.redraw_needed = true;
    ResizeOutcome::Changed
}

/// Draws the centered desktop name. The caller has already translated to the
/// area origin and clipped.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(
    cr: &Context,
    area: &crate::area::Area,
    text: &str,
    font: &FontSpec,
    color: Color,
    font_shadow: bool,
    metrics: &tint2_render::TextMetrics,
    scale: f64,
) {
    let (_, text_height) = metrics.measure(font, text, area.width, area.height, false, scale);
    let pos_y = (area.height - text_height) / 2;
    draw_text_line(
        cr,
        text,
        font,
        0,
        pos_y,
        area.width,
        color,
        true,
        font_shadow,
        scale,
    );
}
