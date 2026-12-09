//! SVG rasterization matching Imlib2's `svg.so` loader.
//!
//! C tint2 loads SVG files with Imlib2. The installed Imlib2 build ships an
//! SVG loader (`loader_svg.c`) backed by librsvg, so `imlib_load_image` never
//! fails for SVG and the C `HAVE_RSVG` fallback is not reached in practice.
//! That loader:
//!
//! 1. reads the intrinsic width/height (PX/EM/EX as user units, absolute units
//!    at 96 DPI, percentages ignored), then the viewBox, then the element ink
//!    rectangle, rounding each with `lrint`;
//! 2. allocates that pixmap as a zeroed cairo ARGB32 image surface;
//! 3. calls `rsvg_handle_render_document` with the whole image as viewport;
//! 4. **leaves the surface's premultiplied pixels in place** and marks the
//!    image as possibly having alpha, so Imlib2 treats cairo's premultiplied
//!    values as straight ARGB data.
//!
//! Step 4 is an Imlib2 quirk, but it is observable: a semi-transparent pixel
//! with straight `(51, 51, 51, 10)` is stored as `(2, 2, 2, 10)`. Reproducing
//! it is required for C pixel parity, so this module renders into a cairo
//! image surface and copies the premultiplied words out unchanged.
//!
//! The document is rasterized from the bytes that already passed
//! [`crate::icon`]'s resvg preflight (file size, SVGZ/DTD, external/data
//! references, `<use>` and coordinate caps). `rsvg_handle_new_from_data` uses
//! those exact bytes instead of re-reading the file, which closes the
//! time-of-check/time-of-use window. GObjects are released with
//! `g_object_unref` after the pixels are copied.

use std::ffi::{c_char, c_int, c_void};
use std::os::raw::c_double;

use cairo::{Context, Format, ImageSurface};
use tint2_core::log::DEBUG_ICONS;
use tint2_core::tint2_log;

use crate::icon::{IconImage, MAX_ICON_PIXELS, MAX_ICON_SIDE};

/// Largest intrinsic pixmap this module will ask librsvg to allocate.
///
/// 2048x2048 pixels is 16 MiB of ARGB32, far above any panel icon (tint2 uses
/// 16-256 px) but small enough that a hostile SVG cannot make the renderer
/// allocate a huge surface before the target-size fallback can reject it. The
/// cap is bounded by [`MAX_ICON_PIXELS`], the project-wide icon budget.
pub(crate) const MAX_LIBRSVG_PIXELS: u64 = 4_194_304;

const _: () = assert!(MAX_LIBRSVG_PIXELS <= MAX_ICON_PIXELS);

/// `RsvgHandle`, an opaque GObject.
type RsvgHandle = *mut c_void;
/// `gboolean` is a C `int`.
type GBool = c_int;

/// DPI used by Imlib2's SVG loader for absolute units.
const SVG_DPI: f64 = 96.0;

/// `RsvgLength` from `rsvg.h` (`double length; RsvgUnit unit;`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RsvgLength {
    length: c_double,
    unit: c_int,
}

/// `RsvgRectangle` from `rsvg.h` (`double x, y, width, height`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RsvgRectangle {
    x: c_double,
    y: c_double,
    width: c_double,
    height: c_double,
}

// `RsvgUnit` values used by the loader's unit conversion.
const RSVG_UNIT_PERCENT: c_int = 0;
const RSVG_UNIT_IN: c_int = 4;
const RSVG_UNIT_CM: c_int = 5;
const RSVG_UNIT_MM: c_int = 6;
const RSVG_UNIT_PT: c_int = 7;
const RSVG_UNIT_PC: c_int = 8;

// SAFETY: these declarations mirror the installed librsvg header (`rsvg.h`):
// `gsize` is `size_t`, `gboolean` is `int`, and the rectangle/length records
// are `#[repr(C)]` mirrors. The system librsvg is the same library the C
// reference dynamically links.
#[link(name = "rsvg-2")]
unsafe extern "C" {
    fn rsvg_handle_new_from_data(
        data: *const u8,
        data_len: usize,
        error: *mut *mut c_void,
    ) -> RsvgHandle;
    fn rsvg_handle_get_intrinsic_dimensions(
        handle: RsvgHandle,
        out_has_width: *mut GBool,
        out_width: *mut RsvgLength,
        out_has_height: *mut GBool,
        out_height: *mut RsvgLength,
        out_has_viewbox: *mut GBool,
        out_viewbox: *mut RsvgRectangle,
    );
    fn rsvg_handle_get_geometry_for_element(
        handle: RsvgHandle,
        id: *const c_char,
        out_ink_rect: *mut RsvgRectangle,
        out_logical_rect: *mut RsvgRectangle,
        error: *mut *mut c_void,
    ) -> GBool;
    fn rsvg_handle_render_document(
        handle: RsvgHandle,
        cr: *mut cairo::ffi::cairo_t,
        viewport: *const RsvgRectangle,
        error: *mut *mut c_void,
    ) -> GBool;
}

// SAFETY: `g_object_unref` takes any GObject pointer and drops one reference.
#[link(name = "gobject-2.0")]
unsafe extern "C" {
    fn g_object_unref(object: *mut c_void);
}

/// Rasterizes SVG bytes at the Imlib2 loader's intrinsic size.
///
/// Returns `None` for invalid XML, a librsvg render error, or dimensions that
/// are non-positive or outside the icon budget. The caller owns the preflight:
/// this function must only receive bytes that already passed the size,
/// SVGZ/DTD, external-reference and coordinate checks.
pub(crate) fn render_svg(data: &[u8]) -> Option<IconImage> {
    if data.is_empty() {
        return None;
    }
    // SAFETY: `data` is valid for `data.len()` bytes; a null error pointer
    // makes librsvg skip GError allocation.
    let handle =
        unsafe { rsvg_handle_new_from_data(data.as_ptr(), data.len(), std::ptr::null_mut()) };
    if handle.is_null() {
        return None;
    }
    let image = render_handle(handle);
    // SAFETY: `handle` is live, owned by this function, and no longer used.
    unsafe { g_object_unref(handle) };
    image
}

fn render_handle(handle: RsvgHandle) -> Option<IconImage> {
    let (width, height) = intrinsic_size(handle)?;
    if width > MAX_ICON_SIDE || height > MAX_ICON_SIDE {
        return None;
    }
    if (width as u64).checked_mul(height as u64)? > MAX_LIBRSVG_PIXELS {
        return None;
    }

    let mut surface = ImageSurface::create(Format::ARgb32, width, height).ok()?;
    let viewport = RsvgRectangle {
        x: 0.0,
        y: 0.0,
        width: f64::from(width),
        height: f64::from(height),
    };
    let rendered = {
        let cr = Context::new(&surface).ok()?;
        // The imlib loader memsets the pixmap and renders with cairo's default
        // OVER operator. Clear under Source, then restore OVER explicitly:
        // leaving Source in place would make overlapping translucent shapes
        // replace each other instead of compositing.
        cr.set_operator(cairo::Operator::Source);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
        cr.paint().ok()?;
        cr.set_operator(cairo::Operator::Over);
        // SAFETY: `handle` is a live, fully-loaded RsvgHandle and `cr` points
        // at a live cairo context. The viewport is a valid rectangle.
        unsafe {
            rsvg_handle_render_document(handle, cr.to_raw_none(), &viewport, std::ptr::null_mut())
        }
    };
    if rendered == 0 {
        return None;
    }

    surface.flush();
    let stride = surface.stride() as usize;
    let mut pixels = Vec::with_capacity((width as usize) * (height as usize) * 4);
    {
        let data = surface.data().ok()?;
        for row in 0..height as usize {
            let start = row.checked_mul(stride)?;
            let end = start.checked_add((width as usize) * 4)?;
            let row_data = data.get(start..end)?;
            // cairo ARGB32 is a native-endian 0xAARRGGBB word. The imlib SVG
            // loader stores those premultiplied words as Imlib2's straight
            // ARGB data, so the channels are copied without unpremultiplying.
            for word in row_data.chunks_exact(4) {
                let word = u32::from_ne_bytes([word[0], word[1], word[2], word[3]]);
                pixels.push(((word >> 16) & 0xff) as u8);
                pixels.push(((word >> 8) & 0xff) as u8);
                pixels.push((word & 0xff) as u8);
                pixels.push(((word >> 24) & 0xff) as u8);
            }
        }
    }
    Some(IconImage {
        width,
        height,
        pixels,
    })
}

/// Imlib2 `loader_svg.c`'s intrinsic-size selection.
fn intrinsic_size(handle: RsvgHandle) -> Option<(i32, i32)> {
    let mut has_width: GBool = 0;
    let mut width = RsvgLength::default();
    let mut has_height: GBool = 0;
    let mut height = RsvgLength::default();
    let mut has_viewbox: GBool = 0;
    let mut viewbox = RsvgRectangle::default();
    // SAFETY: all out-pointers address live locals and `handle` is live.
    unsafe {
        rsvg_handle_get_intrinsic_dimensions(
            handle,
            &mut has_width,
            &mut width,
            &mut has_height,
            &mut height,
            &mut has_viewbox,
            &mut viewbox,
        );
    }

    let mut pixel_width = 0;
    let mut pixel_height = 0;
    if has_width != 0 && has_height != 0 {
        pixel_width = lrint(unit_to_pixels(width));
        pixel_height = lrint(unit_to_pixels(height));
    }
    if has_viewbox != 0 && (pixel_width <= 0 || pixel_height <= 0) {
        pixel_width = lrint(viewbox.width);
        pixel_height = lrint(viewbox.height);
    }
    if pixel_width <= 0 || pixel_height <= 0 {
        let mut ink = RsvgRectangle::default();
        let mut logical = RsvgRectangle::default();
        // SAFETY: out-pointers are live locals; a null error pointer skips
        // GError allocation.
        let ok = unsafe {
            rsvg_handle_get_geometry_for_element(
                handle,
                std::ptr::null(),
                &mut ink,
                &mut logical,
                std::ptr::null_mut(),
            )
        };
        if ok != 0 {
            pixel_width = lrint(ink.width);
            pixel_height = lrint(ink.height);
        }
    }
    if pixel_width <= 0 || pixel_height <= 0 {
        return None;
    }
    Some((pixel_width, pixel_height))
}

/// Imlib2 `u2pix`: absolute units at 96 DPI, percentages ignored.
fn unit_to_pixels(length: RsvgLength) -> f64 {
    let value = length.length;
    match length.unit {
        RSVG_UNIT_PERCENT => 0.0,
        RSVG_UNIT_IN => value * SVG_DPI,
        RSVG_UNIT_CM => value * SVG_DPI / 2.54,
        RSVG_UNIT_MM => value * SVG_DPI / 25.4,
        RSVG_UNIT_PT => value * SVG_DPI / 72.0,
        RSVG_UNIT_PC => value * SVG_DPI / 6.0,
        // PX, EM and EX are used as-is by the loader.
        _ => value,
    }
}

/// C `lrint` under the default round-to-nearest-even mode.
fn lrint(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let rounded = value.round_ties_even();
    rounded.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Logs the resvg fallback when `DEBUG_ICONS` is enabled.
pub(crate) fn log_resvg_fallback() {
    if DEBUG_ICONS.load(std::sync::atomic::Ordering::Relaxed) {
        tint2_log!("librsvg could not rasterize SVG; using resvg");
    }
}

/// Logs the allocation-cap fallback/rejection when `DEBUG_ICONS` is enabled.
pub(crate) fn log_intrinsic_cap() {
    if DEBUG_ICONS.load(std::sync::atomic::Ordering::Relaxed) {
        tint2_log!(
            "SVG intrinsic size exceeds the librsvg allocation cap ({MAX_LIBRSVG_PIXELS} pixels)"
        );
    }
}
