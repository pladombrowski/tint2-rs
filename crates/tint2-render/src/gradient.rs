//! Gradient pattern construction ported from tint2 `util/area.c`.
//!
//! `compute_control_point_offset` and `compute_control_point` are a direct
//! port of the C geometry math. A [`GradientRef`] bundles a configured
//! gradient class with the geometry of the area it paints and of its parent
//! and panel; control-point offsets are resolved against those three areas.

use cairo::{Context, LinearGradient, Operator, RadialGradient};
use tint2_config::{ControlPoint, Element, Gradient, Offset, SizeVariable};
use tint2_core::geometry::{BorderSides, Rect};

use crate::background::{AreaGeom, draw_rect_on_sides};

/// One instantiated gradient: the configured class plus the geometry of the
/// area, parent and panel that relative control-point offsets refer to.
///
/// C keeps a `GradientInstance` per area and mouse state; this is the
/// X11-free equivalent. The caller decides which refs to pass to
/// [`crate::background::draw_background`].
#[derive(Clone, Copy, Debug)]
pub struct GradientRef<'a> {
    /// The configured gradient.
    pub class: &'a Gradient,
    /// The area being painted.
    pub area: AreaGeom,
    /// The area's parent geometry.
    pub parent: AreaGeom,
    /// The panel geometry (the root area in C).
    pub panel: AreaGeom,
}

/// Resolves one C `Offset` to a coordinate, following
/// `compute_control_point_offset` (`util/area.c`).
///
/// Constants return their value directly. Relative offsets pick the
/// geometry of the [`Element`] they reference (`Own` = `area`, `Parent` =
/// `parent`, `Panel` = `panel`) for width/height/radius, and the origin
/// needed to express that element's coordinates in the area's local space:
/// `Own` is `(0, 0)`, `Parent` is `parent - area` and `Panel` is `-area`
/// (C assumes the panel origin is `(0, 0)`). The selected size variable is
/// then multiplied by `offset.multiplier` and returned.
pub fn compute_control_point_offset(
    offset: &Offset,
    area: &AreaGeom,
    parent: &AreaGeom,
    panel: &AreaGeom,
) -> f64 {
    if let Some(value) = offset.constant {
        return value;
    }

    let element = match offset.element {
        Element::Own => area,
        Element::Parent => parent,
        Element::Panel => panel,
    };
    let width = f64::from(element.width);
    let height = f64::from(element.height);
    let radius = (width * width + height * height).sqrt() / 2.0;

    let (left, top) = match offset.element {
        Element::Own => (0.0, 0.0),
        Element::Parent => (f64::from(parent.x - area.x), f64::from(parent.y - area.y)),
        Element::Panel => (f64::from(-area.x), f64::from(-area.y)),
    };
    let right = left + width;
    let bottom = top + height;
    let center_x = left + 0.5 * width;
    let center_y = top + 0.5 * height;

    match offset.variable {
        SizeVariable::Width => width * offset.multiplier,
        SizeVariable::Height => height * offset.multiplier,
        SizeVariable::Radius => radius * offset.multiplier,
        SizeVariable::Left => left * offset.multiplier,
        SizeVariable::Right => right * offset.multiplier,
        SizeVariable::Top => top * offset.multiplier,
        SizeVariable::Bottom => bottom * offset.multiplier,
        SizeVariable::CenterX => center_x * offset.multiplier,
        SizeVariable::CenterY => center_y * offset.multiplier,
    }
}

/// Sums the offsets of one control point like C
/// `compute_control_point_offsets`.
fn compute_control_point_offsets(
    offsets: &[Offset],
    area: &AreaGeom,
    parent: &AreaGeom,
    panel: &AreaGeom,
) -> f64 {
    offsets
        .iter()
        .map(|offset| compute_control_point_offset(offset, area, parent, panel))
        .sum()
}

/// Resolves the `(x, y, radius)` of a control point like C
/// `compute_control_point`.
fn compute_control_point(gradient: &GradientRef<'_>, point: &ControlPoint) -> (f64, f64, f64) {
    (
        compute_control_point_offsets(
            &point.offsets_x,
            &gradient.area,
            &gradient.parent,
            &gradient.panel,
        ),
        compute_control_point_offsets(
            &point.offsets_y,
            &gradient.area,
            &gradient.parent,
            &gradient.panel,
        ),
        compute_control_point_offsets(
            &point.offsets_r,
            &gradient.area,
            &gradient.parent,
            &gradient.panel,
        ),
    )
}

/// Adds start at 0, the configured extra stops in order, and end at 1.
fn add_color_stops(pattern: &cairo::Gradient, class: &Gradient) {
    let (red, green, blue, alpha) = class.start_color.to_cairo();
    pattern.add_color_stop_rgba(0.0, red, green, blue, alpha);
    for stop in &class.stops {
        let (red, green, blue, alpha) = stop.color.to_cairo();
        pattern.add_color_stop_rgba(stop.offset, red, green, blue, alpha);
    }
    let (red, green, blue, alpha) = class.end_color.to_cairo();
    pattern.add_color_stop_rgba(1.0, red, green, blue, alpha);
}

/// Builds the gradient pattern and fills the given local rectangle with it.
///
/// The rectangle is expressed in area-local coordinates (the cairo context
/// must be translated to the area origin); `radius` is the corner radius of
/// the rounded path. All four sides participate in the path, matching C
/// `draw_rect` for gradient fills.
///
/// The function saves the cairo state, forces [`Operator::Over`], discards the
/// caller's path with `new_path`, and restores the saved state afterwards.
fn fill_gradient_path(
    cr: &Context,
    gradient: &GradientRef<'_>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
) {
    let _ = cr.save();
    cr.set_operator(Operator::Over);
    cr.new_path();

    let (from_x, from_y, from_radius) = compute_control_point(gradient, &gradient.class.from);
    let (to_x, to_y, to_radius) = compute_control_point(gradient, &gradient.class.to);

    let source_set = match gradient.class.kind {
        tint2_config::GradientKind::Vertical | tint2_config::GradientKind::Horizontal => {
            let pattern = LinearGradient::new(from_x, from_y, to_x, to_y);
            add_color_stops(&pattern, gradient.class);
            cr.set_source(&pattern).is_ok()
        }
        tint2_config::GradientKind::Radial => {
            let pattern = RadialGradient::new(from_x, from_y, from_radius, to_x, to_y, to_radius);
            add_color_stops(&pattern, gradient.class);
            cr.set_source(&pattern).is_ok()
        }
    };

    if source_set {
        draw_rect_on_sides(cr, x, y, w, h, radius, BorderSides::ALL);
        let _ = cr.fill();
    }

    let _ = cr.restore();
}

/// Draws one gradient over `rect` with corner `radius`, using the gradient
/// class, parent and panel geometry captured in `gradient`.
///
/// This is the entry point [`crate::background::draw_background`] uses so the
/// gradient is clipped to exactly the same rounded path as the fill.
///
/// State contract: drawing is forced to [`Operator::Over`] inside a
/// `save`/`restore`; the caller's operator, source, line width and clip are
/// restored on return. The context's current path is discarded with
/// `new_path` and is **not** restored, because cairo's save/restore does not
/// include the path.
pub fn draw_gradient_ref(cr: &Context, gradient: &GradientRef<'_>, rect: &Rect, radius: f64) {
    fill_gradient_path(
        cr,
        gradient,
        f64::from(rect.x),
        f64::from(rect.y),
        f64::from(rect.width),
        f64::from(rect.height),
        radius,
    );
}

/// Draws a configured gradient over the whole area with a sharp (radius 0)
/// path.
///
/// This is a standalone full-area test/convenience helper, **not** the
/// production panel path. Production panel rendering must call
/// [`crate::background::draw_background`] with the gradients for the current
/// mouse state, using a [`GradientRef`] built from the real area, parent and
/// panel geometry (this is how C draws gradients, clipped to the background
/// path). [`draw_gradient_ref`] is the shared primitive for that case.
///
/// The rectangle painted is the area-local `(0, 0, area.width, area.height)`
/// with no border inset and no rounding. Parent-relative offsets use the
/// `parent_x/y/width/height` arguments. Because this entry point predates the
/// panel geometry, [`Element::Panel`] offsets are resolved against the parent
/// geometry; supply a full [`GradientRef`] through [`draw_gradient_ref`] when
/// panel-relative offsets matter.
#[allow(clippy::too_many_arguments)]
pub fn draw_gradient(
    cr: &Context,
    area: &AreaGeom,
    class: &Gradient,
    parent_x: i32,
    parent_y: i32,
    parent_width: i32,
    parent_height: i32,
) {
    let parent = AreaGeom::new(parent_x, parent_y, parent_width, parent_height);
    let gradient = GradientRef {
        class,
        area: *area,
        parent,
        panel: parent,
    };
    fill_gradient_path(
        cr,
        &gradient,
        0.0,
        0.0,
        f64::from(area.width),
        f64::from(area.height),
        0.0,
    );
}
