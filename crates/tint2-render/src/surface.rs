//! Surface-sized cairo operations used by the area renderer.
//!
//! These helpers only touch a [`cairo::Context`]; they never reference
//! `Pixmap` or visual types. Surface creation belongs to `tint2-x11::visual`.
//!
//! Both helpers discard the context's current path with `new_path` before
//! drawing; the context's clip region and transformation matrix are honored
//! and left unchanged.

use cairo::{Context, Operator, Surface};

/// Clears the `w` x `h` rectangle at the context origin to fully transparent
/// black, replacing the destination pixels.
///
/// Ports the intent of C `clear_pixmap` (XRender `PictOpSrc` with zero alpha):
/// cairo's default `OVER` cannot erase existing pixels, so this temporarily
/// switches to [`Operator::Source`]. The current path is discarded; the fill
/// honors the context's current clip and transformation matrix.
pub fn clear_transparent(cr: &Context, w: i32, h: i32) {
    let _ = cr.save();
    cr.set_operator(Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    cr.new_path();
    cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
    let _ = cr.fill();
    let _ = cr.restore();
}

/// Copies a `w` x `h` region of `src` starting at `(sx, sy)` into the `w` x `h`
/// rectangle at the context origin.
///
/// This is the cairo equivalent of C `XCopyArea` from the panel temp pixmap to
/// an area pixmap: [`Operator::Source`] replaces destination pixels, so a
/// translucent source keeps its own alpha instead of blending with whatever
/// was underneath. Only the single `(sx, sy, w, h)` source rectangle is
/// copied; tiling (multiple source rectangles) is the caller's responsibility
/// (Task 15). The current path is discarded; the fill honors the context's
/// current clip and transformation matrix, so callers must set up the same
/// origin/CTM they expect for the destination area. If the source surface or
/// the context is already in an error state, `set_source_surface` fails: the
/// saved state is restored and nothing is painted, leaving the destination
/// untouched.
pub fn copy_background_from_panel(cr: &Context, src: &Surface, sx: i32, sy: i32, w: i32, h: i32) {
    let _ = cr.save();
    cr.set_operator(Operator::Source);
    cr.new_path();
    if cr
        .set_source_surface(src, -f64::from(sx), -f64::from(sy))
        .is_err()
    {
        let _ = cr.restore();
        return;
    }
    cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
    let _ = cr.fill();
    let _ = cr.restore();
}
