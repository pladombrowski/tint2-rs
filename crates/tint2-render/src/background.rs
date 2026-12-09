//! Background and border rendering ported from tint2 `util/area.c` and
//! `util/common.c`.
//!
//! The cairo context is expected to be translated to the area origin: paths
//! use area-local coordinates (`0..width`, `0..height`), while [`AreaGeom::x`]
//! and [`AreaGeom::y`] are panel coordinates used only by gradient
//! control-point math.

use cairo::{Context, Operator};
pub use tint2_config::MouseState;
use tint2_config::{Background, Color};
use tint2_core::geometry::{BorderSides, Rect};

use crate::gradient::{self, GradientRef};

/// Integer geometry of an area, in the same terms as C `Area::posx/posy`,
/// `width` and `height`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AreaGeom {
    /// Left edge in panel coordinates.
    pub x: i32,
    /// Top edge in panel coordinates.
    pub y: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
}

impl AreaGeom {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> AreaGeom {
        AreaGeom {
            x,
            y,
            width,
            height,
        }
    }
}

/// Appends a closed rectangle path with corner radius `r` to the current path,
/// like C `draw_rect` (`util/common.c`).
///
/// A radius of 0 or less produces a sharp rectangle. No radius clamping is
/// performed, matching the C caller.
pub fn draw_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    draw_rect_on_sides(cr, x, y, w, h, r, BorderSides::ALL);
}

/// Appends a rounded rectangle path that only includes the border sides in
/// `mask`, like C `draw_rect_on_sides` (`util/common.c`).
///
/// A corner is curved only when both adjacent sides are selected; otherwise
/// the path is moved past it. Negative or zero radii never panic: the four
/// corner arcs are skipped (C's `if (r > 0)` checks). The C `rel_move_to` for
/// a missing top side moves by `(w - 2r, y)` rather than `(w - 2r, 0)`; that
/// quirk is preserved because it affects the path for partial masks.
pub fn draw_rect_on_sides(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64, mask: BorderSides) {
    let c1 = 0.552_284_75 * r;
    cr.move_to(x + r, y);

    // Top line.
    if mask.contains(BorderSides::TOP) {
        cr.rel_line_to(w - 2.0 * r, 0.0);
    } else {
        // C moves by y, not 0; kept for path parity.
        cr.rel_move_to(w - 2.0 * r, y);
    }
    // Top right corner.
    if r > 0.0 {
        if mask.contains(BorderSides::TOP) && mask.contains(BorderSides::RIGHT) {
            cr.rel_curve_to(c1, 0.0, r, c1, r, r);
        } else {
            cr.rel_move_to(r, r);
        }
    }

    // Right line.
    if mask.contains(BorderSides::RIGHT) {
        cr.rel_line_to(0.0, h - 2.0 * r);
    } else {
        cr.rel_move_to(0.0, h - 2.0 * r);
    }
    // Bottom right corner.
    if r > 0.0 {
        if mask.contains(BorderSides::RIGHT) && mask.contains(BorderSides::BOTTOM) {
            cr.rel_curve_to(0.0, c1, c1 - r, r, -r, r);
        } else {
            cr.rel_move_to(-r, r);
        }
    }

    // Bottom line.
    if mask.contains(BorderSides::BOTTOM) {
        cr.rel_line_to(-w + 2.0 * r, 0.0);
    } else {
        cr.rel_move_to(-w + 2.0 * r, 0.0);
    }
    // Bottom left corner.
    if r > 0.0 {
        if mask.contains(BorderSides::LEFT) && mask.contains(BorderSides::BOTTOM) {
            cr.rel_curve_to(-c1, 0.0, -r, -c1, -r, -r);
        } else {
            cr.rel_move_to(-r, -r);
        }
    }

    // Left line.
    if mask.contains(BorderSides::LEFT) {
        cr.rel_line_to(0.0, -h + 2.0 * r);
    } else {
        cr.rel_move_to(0.0, -h + 2.0 * r);
    }
    // Top left corner.
    if r > 0.0 {
        if mask.contains(BorderSides::LEFT) && mask.contains(BorderSides::TOP) {
            cr.rel_curve_to(0.0, -c1, r - c1, -r, r, -r);
        } else {
            cr.rel_move_to(r, -r);
        }
    }
}

/// Divisor C uses to tuck the fill radius under the border (`border.width /
/// 1.571`, approximately `width / (pi / 2)`).
const FILL_RADIUS_DIVISOR: f64 = 1.571;

/// Draws the background of `area` like C `draw_background` (`util/area.c`):
/// the inset rounded fill, then each gradient over the same path, then the
/// border stroke on the selected sides.
///
/// `state` selects the normal/hover/pressed fill and border colors.
/// `content_color` is the color supplied by the area's `_get_content_color`
/// callback; `None` corresponds to C's zeroed (transparent) color. Each
/// gradient reference is drawn over the fill path regardless of `state`; the
/// caller is responsible for passing the refs belonging to the current mouse
/// state (C indexes `gradient_instances_by_state[mouse_state]`).
///
/// Like C, whether the fill is painted is gated on the **normal**
/// `bg.fill.alpha`, not on the color selected by `state`: a transparent normal
/// fill suppresses the hover/pressed color too, because C tests
/// `a->bg->fill_color.alpha > 0.0` (area.c:543) before choosing the source.
/// The state color only supplies the source and tint once the gate passes.
///
/// C also fills when transparent fills are used together with panel mouse
/// effects; that path needs the panel flags and is exposed through
/// [`draw_background_with_effects`]. This wrapper disables the effect flags,
/// so its fill gate is exactly `bg.fill.alpha > 0.0`. It never clears the
/// destination surface.
///
/// State contract: the context is expected to be translated to the area
/// origin and clipped to the area by the caller. Drawing is forced to
/// [`Operator::Over`] inside a `save`/`restore`, so the caller's operator,
/// source, line width and clip are restored on return. The current path is
/// discarded with `new_path`; cairo's `save`/`restore` does **not** save the
/// path, so an existing caller path is lost rather than restored.
pub fn draw_background(
    cr: &Context,
    area: &AreaGeom,
    bg: &Background,
    state: MouseState,
    content_color: Option<Color>,
    gradients: &[GradientRef<'_>],
) {
    draw_background_with_effects(
        cr,
        area,
        bg,
        state,
        content_color,
        gradients,
        false,
        false,
        false,
    );
}

/// Extended variant of [`draw_background`] that also models C's panel mouse
/// effects.
///
/// C draws the fill when either the **normal** fill alpha is positive or
/// `panel_config.mouse_effects && (area->has_mouse_over_effect ||
/// area->has_mouse_press_effect)` (`util/area.c:543`). The three flags map
/// one-to-one to those conditions. Note that the gate always uses
/// `bg.fill.alpha`, never the state-selected `fill_hover`/`fill_pressed`
/// alpha; those colors only become the source once the gate passes.
///
/// Like [`draw_background`], this uses `save`/`restore`: it forces
/// [`Operator::Over`] and calls `new_path` while the caller's operator,
/// source, line width and clip are restored on return. The path is not part of
/// the saved cairo state, so a caller path is discarded and not restored.
#[allow(clippy::too_many_arguments)]
pub fn draw_background_with_effects(
    cr: &Context,
    area: &AreaGeom,
    bg: &Background,
    state: MouseState,
    content_color: Option<Color>,
    gradients: &[GradientRef<'_>],
    mouse_effects: bool,
    has_hover_effect: bool,
    has_press_effect: bool,
) {
    let _ = cr.save();
    cr.set_operator(Operator::Over);
    cr.new_path();

    let left = side_width(bg, BorderSides::LEFT);
    let right = side_width(bg, BorderSides::RIGHT);
    let top = side_width(bg, BorderSides::TOP);
    let bottom = side_width(bg, BorderSides::BOTTOM);
    let left_right = left + right;
    let top_bottom = top + bottom;

    let fill_color = fill_for_state(bg, state);
    let border_color = border_for_state(bg, state);
    let content = content_color.unwrap_or(Color::TRANSPARENT);

    // C uses this radius verbatim. It is negative when the border is wider
    // than the radius, which makes the fill expand under the border stroke.
    // We clamp it at 0 so the fill stays inside the border inset, matching
    // the `solid_fill_and_border_are_drawn_inside` contract (pixels outside
    // the inset stay transparent). With an opaque border the visible result
    // is identical; with a translucent border C shows the fill under the
    // stroke and we do not.
    let fill_radius =
        (f64::from(bg.radius) - f64::from(bg.border_width) / FILL_RADIUS_DIVISOR).max(0.0);
    let fill_width = f64::from(area.width - left_right);
    let fill_height = f64::from(area.height - top_bottom);

    // C gates the fill on the normal fill alpha, not on the state-selected
    // color (util/area.c:543); hover/pressed colors only supply the source.
    if bg.fill.alpha > 0.0 || (mouse_effects && (has_hover_effect || has_press_effect)) {
        draw_rect(
            cr,
            f64::from(left),
            f64::from(top),
            fill_width,
            fill_height,
            fill_radius,
        );
        set_source(cr, fill_color.tint(&content, bg.fill_content_tint_weight));
        let _ = cr.fill();
    }

    let rect = Rect {
        x: left,
        y: top,
        width: area.width - left_right,
        height: area.height - top_bottom,
    };
    for gradient in gradients {
        gradient::draw_gradient_ref(cr, gradient, &rect, fill_radius);
    }

    if bg.border_width > 0 {
        cr.set_line_width(f64::from(bg.border_width));
        // Draw the border inside the area: C halves the side offsets so the
        // stroke is centered on the fill edge.
        draw_rect_on_sides(
            cr,
            f64::from(left) / 2.0,
            f64::from(top) / 2.0,
            f64::from(area.width) - f64::from(left_right) / 2.0,
            f64::from(area.height) - f64::from(top_bottom) / 2.0,
            f64::from(bg.radius),
            bg.border_mask,
        );
        set_source(
            cr,
            border_color.tint(&content, bg.border_content_tint_weight),
        );
        let _ = cr.stroke();
    }

    let _ = cr.restore();
}

/// C `left_border_width`/`right_border_width`/...: the configured width when
/// the side is enabled, otherwise 0.
fn side_width(bg: &Background, side: BorderSides) -> i32 {
    if bg.border_mask.contains(side) {
        bg.border_width
    } else {
        0
    }
}

/// C `set_cairo_source_bg_color` color selection.
fn fill_for_state(bg: &Background, state: MouseState) -> Color {
    match state {
        MouseState::Normal => bg.fill,
        MouseState::Over => bg.fill_hover,
        MouseState::Down => bg.fill_pressed,
    }
}

/// C `set_cairo_source_border_color` color selection.
fn border_for_state(bg: &Background, state: MouseState) -> Color {
    match state {
        MouseState::Normal => bg.border,
        MouseState::Over => bg.border_hover,
        MouseState::Down => bg.border_pressed,
    }
}

/// `cairo_set_source_rgba` from a tint2 [`Color`].
fn set_source(cr: &Context, color: Color) {
    let (red, green, blue, alpha) = color.to_cairo();
    cr.set_source_rgba(red, green, blue, alpha);
}
