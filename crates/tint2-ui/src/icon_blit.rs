//! C-compatible software compositing for panel icons.
//!
//! C draws launcher, button, task, executor and tray icons with
//! `imlib_render_image_on_drawable`. In fake-transparency mode Imlib2 renders
//! in software: it reads the destination drawable into memory, blends every
//! icon pixel with its own fixed-point formula, and writes the result back.
//! That formula is not cairo's `OVER` rounding, so blending with cairo leaves
//! occasional ±1 channel differences on anti-aliased icon edges.
//!
//! To match C exactly this module reads the destination panel pixmap for the
//! icon rectangle, applies Imlib2's blend, and paints the opaque result with
//! `Operator::Source`. The blitter is attached as cairo user data to the panel
//! surface only; tooltips always composite with cairo, like C
//! `tooltip_update`, which uses `cairo_set_source_surface`.
//!
//! Real transparency keeps cairo's normal `OVER` path: C switches to
//! `XRenderComposite` there, not to the Imlib2 software blender.

use std::rc::Rc;

use cairo::{Context, Filter, Format, ImageSurface, Matrix, Operator, Surface, SurfacePattern};
use tint2_render::IconImage;
use tint2_x11::{VisualInfo, X11, read_rgba_region};
use x11rb::protocol::xproto::Pixmap;

/// Cairo user-data key marking a surface whose icons need C's Imlib2 blend.
static ICON_BLITTER: cairo::UserDataKey<IconBlitter> = cairo::UserDataKey::new();

/// Destination state needed to read, blend and repaint one icon.
pub(crate) struct IconBlitter {
    x11: Rc<X11>,
    pixmap: Pixmap,
    width: i32,
    height: i32,
    depth: u8,
    visual: VisualInfo,
}

impl IconBlitter {
    pub(crate) fn new(
        x11: &Rc<X11>,
        pixmap: Pixmap,
        width: i32,
        height: i32,
        depth: u8,
        visual: &VisualInfo,
    ) -> Self {
        Self {
            x11: Rc::clone(x11),
            pixmap,
            width,
            height,
            depth,
            visual: *visual,
        }
    }

    /// Composites `image` at the context's current device position.
    ///
    /// Returns `false` when the destination cannot be read back safely (a
    /// non-integral position, an out-of-pixmap rectangle or a failed X
    /// request); the caller then falls back to cairo's normal painting.
    pub(crate) fn draw(&self, cr: &Context, image: &IconImage, x: f64, y: f64) -> bool {
        if image.width <= 0
            || image.height <= 0
            || image.width > self.width
            || image.height > self.height
            || image.pixels.len() != image.width as usize * image.height as usize * 4
        {
            return false;
        }
        // Device space must land on whole pixels; otherwise a Source paint
        // would filter and the software blend could not be placed exactly.
        let (device_x, device_y) = cr.user_to_device(x, y);
        if !device_x.is_finite() || !device_y.is_finite() {
            return false;
        }
        let rounded_x = device_x.round();
        let rounded_y = device_y.round();
        if (rounded_x - device_x).abs() > 1e-6 || (rounded_y - device_y).abs() > 1e-6 {
            return false;
        }
        let left = rounded_x as i32;
        let top = rounded_y as i32;
        if left < 0
            || top < 0
            || i64::from(left) + i64::from(image.width) > i64::from(self.width)
            || i64::from(top) + i64::from(image.height) > i64::from(self.height)
        {
            return false;
        }

        // Send cairo's pending drawing on the shared connection, then read the
        // destination; the reply also proves the server processed those
        // requests before the blend reads them.
        cr.target().flush();
        let Ok(destination) = read_rgba_region(
            &self.x11,
            self.pixmap,
            left as i16,
            top as i16,
            image.width as u16,
            image.height as u16,
            self.depth,
            &self.visual,
        ) else {
            return false;
        };

        let Ok(mut surface) = ImageSurface::create(Format::ARgb32, image.width, image.height)
        else {
            return false;
        };
        let stride = surface.stride() as usize;
        let Ok(mut data) = surface.data() else {
            return false;
        };
        for row in 0..image.height as usize {
            for column in 0..image.width as usize {
                let source = (row * image.width as usize + column) * 4;
                let target = row * stride + column * 4;
                let Some(src) = image.pixels.get(source..source + 4) else {
                    return false;
                };
                let Some(dst) = destination.get(source..source + 4) else {
                    return false;
                };
                let blended =
                    blend_imlib([src[0], src[1], src[2], src[3]], [dst[0], dst[1], dst[2]]);
                // Opaque: premultiplied ARGB32 equals straight RGB here.
                let pixel = 0xff00_0000
                    | (u32::from(blended[0]) << 16)
                    | (u32::from(blended[1]) << 8)
                    | u32::from(blended[2]);
                data[target..target + 4].copy_from_slice(&pixel.to_ne_bytes());
            }
        }
        drop(data);

        let pattern = SurfacePattern::create(&surface);
        pattern.set_filter(Filter::Nearest);
        let _ = cr.save();
        // Paint in device space so the opaque result copies exactly, whatever
        // translation the area renderer installed. Translating the context
        // also anchors the pattern at the icon origin.
        cr.set_matrix(Matrix::identity());
        cr.translate(rounded_x, rounded_y);
        cr.new_path();
        cr.rectangle(0.0, 0.0, f64::from(image.width), f64::from(image.height));
        cr.clip();
        cr.set_operator(Operator::Source);
        if cr.set_source(&pattern).is_ok() {
            cr.paint().ok();
        }
        let _ = cr.restore();
        // `restore` does not clear the current path; a caller that builds a
        // path without `new_path` must not inherit our clip rectangle.
        cr.new_path();
        true
    }
}

/// Attaches a blitter to the panel surface that cairo contexts will inherit.
pub(crate) fn install(surface: &Surface, blitter: IconBlitter) {
    let _ = surface.set_user_data(&ICON_BLITTER, Rc::new(blitter));
}

/// The blitter attached to `cr`'s target surface, when there is one.
pub(crate) fn current(cr: &Context) -> Option<Rc<IconBlitter>> {
    cr.target().user_data(&ICON_BLITTER)
}

/// Imlib2's software `BlendRGBAToRGB` for one straight RGBA source pixel over
/// an RGB destination pixel.
///
/// The x86-64 assembly path (`amd64_blend.S`) premultiplies with a 15-bit
/// fixed-point alpha `a * 128 + a / 2` and rounds through `pmulhw`, which is
/// an arithmetic shift (floor toward negative infinity) of
/// `(2 * (src - dst) + 1) * alpha_fixed`. Fully transparent pixels keep the
/// destination and fully opaque pixels replace it, exactly like the C code.
pub(crate) fn blend_imlib(source: [u8; 4], destination: [u8; 3]) -> [u8; 3] {
    let alpha = u32::from(source[3]);
    match alpha {
        0 => destination,
        255 => [source[0], source[1], source[2]],
        _ => {
            let scale = (alpha * 128 + alpha / 2) as i32;
            let mut blended = [0u8; 3];
            for channel in 0..3 {
                let difference =
                    2 * (i32::from(source[channel]) - i32::from(destination[channel])) + 1;
                let delta = (difference * scale) >> 16;
                blended[channel] = (i32::from(destination[channel]) + delta).clamp(0, 255) as u8;
            }
            blended
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Golden values measured from the frozen C binary and from an Imlib2
    // `imlib_render_image_on_drawable` probe on the same display.
    #[test]
    fn matches_imlib2_fixed_point_blend() {
        // Firefox icon pixel (255, 241, 77, 16) over the theme background
        // (9, 16, 16): C renders (24, 30, 19).
        assert_eq!(blend_imlib([255, 241, 77, 16], [9, 16, 16]), [24, 30, 19]);
        // Icon pixel (9, 32, 77, 6) over the same background: C gives
        // (9, 16, 17).
        assert_eq!(blend_imlib([9, 32, 77, 6], [9, 16, 16]), [9, 16, 17]);
        // Half-transparent red over black: dst 0, alpha 128 →
        // (2 * 255 + 1) * (128*128+64) >> 16 = 128.
        assert_eq!(blend_imlib([255, 0, 0, 128], [0, 0, 0]), [128, 0, 0]);
    }

    #[test]
    fn pattern_paint_copies_pixels() {
        let mut source = ImageSurface::create(Format::ARgb32, 2, 2).unwrap();
        {
            let stride = source.stride() as usize;
            let mut data = source.data().unwrap();
            for row in 0..2 {
                for column in 0..2 {
                    let offset = row * stride + column * 4;
                    data[offset..offset + 4].copy_from_slice(&0xffff0000u32.to_ne_bytes());
                }
            }
        }
        let mut destination = ImageSurface::create(Format::ARgb32, 4, 4).unwrap();
        {
            let cr = Context::new(&destination).unwrap();
            let pattern = SurfacePattern::create(&source);
            pattern.set_filter(Filter::Nearest);
            cr.set_matrix(Matrix::identity());
            cr.set_operator(Operator::Source);
            cr.set_source(&pattern).unwrap();
            cr.paint().unwrap();
        }
        destination.flush();
        let stride = destination.stride() as usize;
        let data = destination.data().unwrap();
        for row in 0..4 {
            for column in 0..4 {
                let offset = row * stride + column * 4;
                let word = u32::from_ne_bytes([
                    data[offset],
                    data[offset + 1],
                    data[offset + 2],
                    data[offset + 3],
                ]);
                if row < 2 && column < 2 {
                    assert_eq!(word, 0xffff0000, "pixel {column},{row}");
                } else {
                    assert_eq!(word, 0, "outside the pattern: {column},{row}");
                }
            }
        }
    }

    #[test]
    fn transparent_and_opaque_pixels_are_exact() {
        assert_eq!(blend_imlib([10, 20, 30, 0], [1, 2, 3]), [1, 2, 3]);
        assert_eq!(blend_imlib([10, 20, 30, 255], [1, 2, 3]), [10, 20, 30]);
    }

    #[test]
    fn negative_differences_floor_like_imlib() {
        // 2*(0-255)+1 = -509; scale for alpha 1 is 128+0=128; -65152 >> 16
        // floors to -1, so the destination drops by one.
        assert_eq!(blend_imlib([0, 0, 0, 1], [255, 255, 255]), [254, 254, 254]);
    }
}
