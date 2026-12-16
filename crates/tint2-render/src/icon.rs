//! Icon image loading, scaling, XPM decoding and ASB adjustment.
//!
//! Ports the icon-relevant parts of tint2 `util/common.c` (`load_image`,
//! `adjust_asb`, `get_image_mean_color`) and `launcher/launcher.c`
//! (`scale_icon`). Raster formats are decoded by the `image` crate, SVG by
//! librsvg exactly like Imlib2's SVG loader (after a resvg preflight), XPM by
//! [`crate::xpm`], and panel/launcher/task/executor icon resizes use Imlib2
//! `imlib_create_cropped_scaled_image` when the `imlib2` feature is enabled.
//! Task thumbnails keep [`IconImage::scaled`]'s Triangle filter, matching the
//! non-Imlib2 thumbnail path.
//!
//! Declared divergences from C:
//! - a raster that fails to decode returns `None` instead of imlib's
//!   white-square fallback, so callers can decide what to draw;
//! - `size <= 0` yields the 1x1 opaque white image the task specifies (the C
//!   `!icon_size` branch creates a 1x1 image and fills a 0x0 rectangle, which
//!   leaves it transparent);
//! - SVG documents whose intrinsic size exceeds the icon budget keep resvg's
//!   direct target-size render instead of making librsvg allocate an
//!   oversized pixbuf; the resulting pixels can differ from C for such
//!   pathological documents (C has no such bound).

use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tint2_config::Color;
use tint2_core::log::DEBUG_ICONS;
use tint2_core::tint2_log;

use crate::xpm;

/// Largest icon file, in bytes, accepted by [`IconImage::load`] before any
/// decode or XML parsing.
const MAX_ICON_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Largest SVG document, in bytes, parsed by [`IconImage::load`].
const MAX_SVG_BYTES: u64 = 1024 * 1024;

/// Maximum SVG/XML nesting depth passed to usvg.
const MAX_SVG_DEPTH: u32 = 64;

/// Maximum number of local-name `<use>` tags accepted before SVG parsing.
const MAX_SVG_USE_TAGS: usize = 16;

/// Maximum recursion depth for the SVG bounding-box preflight. This is larger
/// than [`MAX_SVG_DEPTH`] because clip/mask/pattern subroots add levels, but
/// small enough to keep the walk off the stack limit.
const MAX_SVG_TRAVERSAL_DEPTH: usize = 256;

/// Maximum absolute device-space SVG coordinate or bounding-box extent.
const MAX_SVG_DEVICE_COORD: f64 = 1e7;

/// Allocation budget for raster decoders (`image::Limits::max_alloc`).
const MAX_RASTER_DECODE_BYTES: u64 = 128 * 1024 * 1024;

/// Hard limit on one side of an icon target accepted by [`IconImage::load`]
/// or [`IconImage::scaled`]. Far above any panel icon; 8192 pixels allows a
/// 8192x1 strip while keeping single allocations bounded.
pub const MAX_ICON_SIDE: i32 = 8192;

/// Hard limit on `width * height` for an icon target or decoded source
/// accepted by [`IconImage`] and by the XPM reader. 16 * 1024 * 1024 =
/// 16,777,216 pixels is 64 MiB of RGBA8; a 4096x4096 square is the largest
/// accepted square.
pub const MAX_ICON_PIXELS: u64 = 16 * 1024 * 1024;

/// True when a square `size` x `size` target is within the icon budget.
///
/// Non-positive sizes use the 1x1 sentinel and are always allowed.
fn size_within_icon_budget(size: i32) -> bool {
    size <= 0 || dimensions_within_icon_budget(size, size)
}

/// Alpha semantics for [`IconImage::scaled_imlib`].
///
/// Imlib2's scaler treats ARGB data as premultiplied internally only when the
/// image's alpha flag is set, and C tint2 sets that flag differently per call
/// site:
///
/// * Launcher, button and executor icons come from `imlib_load_image`, whose
///   PNG loader clears `has_alpha` when every pixel is opaque
///   (`__imlib_ImageCheckAlpha`). [`ImlibAlpha::Auto`] matches that.
/// * Task icons come from `_NET_WM_ICON` data and C
///   `task_update_icon` forces `imlib_image_set_has_alpha(1)` before scaling,
///   even for fully opaque icons. [`ImlibAlpha::Force`] matches that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImlibAlpha {
    /// Alpha is used only when at least one source pixel is non-opaque.
    Auto,
    /// Alpha blending semantics are forced, like C task icons.
    Force,
}

/// Imlib2 `loader_svg.c`'s `_sig_check` content signature.
///
/// The loader rejects files shorter than 32 bytes, accepts a `<svg` prefix,
/// and otherwise needs an XML declaration, comment or SVG DOCTYPE prefix plus
/// `<svg` within the first 4096 bytes. SVGZ (gzip magic) is always rejected.
fn looks_like_svg(data: &[u8]) -> bool {
    const SIGNATURE_WINDOW: usize = 4096;
    if data.len() < 32 || data.starts_with(&[0x1f, 0x8b]) {
        return false;
    }
    let window = &data[..data.len().min(SIGNATURE_WINDOW)];
    if window.starts_with(b"<svg") {
        return true;
    }
    if !(window.starts_with(b"<?xml version=")
        || window.starts_with(b"<!--")
        || window.starts_with(b"<!DOCTYPE svg"))
    {
        return false;
    }
    window.windows(4).any(|bytes| bytes == b"<svg")
}

/// Intrinsic SVG pixel count at the natural size.
///
/// Sides are rounded up like the fallback render; an unrepresentable size has
/// no pixel count.
fn svg_intrinsic_pixels(tree: &resvg::usvg::Tree) -> Option<u64> {
    let size = tree.size();
    let width = intrinsic_svg_side(size.width())?;
    let height = intrinsic_svg_side(size.height())?;
    (width as u64).checked_mul(height as u64)
}

/// True when librsvg may allocate the document's intrinsic pixmap.
fn svg_intrinsic_within_librsvg_cap(tree: &resvg::usvg::Tree) -> bool {
    svg_intrinsic_pixels(tree).is_some_and(|pixels| pixels <= crate::rsvg::MAX_LIBRSVG_PIXELS)
}

/// Rounds one intrinsic SVG side up to whole pixels.
///
/// Used by the resvg fallback for SVG intrinsic sizes: SVG intrinsic sizes are
/// floats and resvg renders the ceiling. Values that do not fit `i32` or are
/// not positive return `None`.
fn intrinsic_svg_side(value: f32) -> Option<i32> {
    let value = f64::from(value).ceil();
    if !value.is_finite() || value < 1.0 || value > f64::from(i32::MAX) {
        return None;
    }
    Some(value as i32)
}

/// True when a `width` x `height` target is within the icon budget.
///
/// Non-positive dimensions are handled by the caller's sentinel and are
/// treated as allowed here. Positive targets must satisfy both
/// [`MAX_ICON_SIDE`] and [`MAX_ICON_PIXELS`]; the pixel product uses checked
/// multiplication.
pub(crate) fn dimensions_within_icon_budget(width: i32, height: i32) -> bool {
    if width <= 0 || height <= 0 {
        return true;
    }
    if width > MAX_ICON_SIDE || height > MAX_ICON_SIDE {
        return false;
    }
    (width as u64)
        .checked_mul(height as u64)
        .is_some_and(|pixels| pixels <= MAX_ICON_PIXELS)
}

/// True when decoded source dimensions fit the same budget as icon targets.
///
/// Raster headers report `u32`; values that do not fit `i32` and zero-sized
/// sources are rejected. The pixel product uses checked multiplication via
/// [`dimensions_within_icon_budget`].
fn source_dimensions_within_budget(width: u32, height: u32) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let Ok(width) = i32::try_from(width) else {
        return false;
    };
    let Ok(height) = i32::try_from(height) else {
        return false;
    };
    dimensions_within_icon_budget(width, height)
}

/// Number of RGBA bytes for `width` x `height`, using checked multiplication.
///
/// Callers pass only the 1x1 sentinel or budget-checked dimensions, so the
/// result stays far below the overflow and allocation limits; negative
/// dimensions contribute zero.
fn pixel_buffer_len(width: i32, height: i32) -> usize {
    let width = width.max(0) as u64;
    let height = height.max(0) as u64;
    width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .and_then(|bytes| usize::try_from(bytes).ok())
        .unwrap_or(0)
}

/// Returns metadata for a regular icon file within the file-size budget.
fn icon_file_metadata(path: &Path) -> Option<std::fs::Metadata> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_ICON_FILE_BYTES {
        return None;
    }
    Some(metadata)
}

/// Opens `path`, requires a regular file, and reads at most `limit` bytes.
///
/// The length check is repeated on the opened handle and the read is capped at
/// `limit + 1`, so a file growing between `metadata` and the read cannot force
/// an unbounded allocation.
fn read_file_limited(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 > limit {
        return None;
    }
    Some(data)
}

/// A decoded icon in Imlib2-style RGBA8.
///
/// Raster, XPM and librsvg-loaded data is straight (non-premultiplied) alpha,
/// like Imlib2 `DATA32`. SVG data reproduced from Imlib2's loader keeps its
/// documented premultiplied-as-straight quirk (see the `rsvg` module), so callers
/// must treat the buffer exactly like C treats the Imlib2 image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconImage {
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Row-major RGBA8, `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

impl IconImage {
    /// Loads `path` and fits it into a `size` x `size` square.
    ///
    /// `.svg` (case-insensitive) is rasterized like Imlib2's SVG loader
    /// (librsvg at the intrinsic size, see the `rsvg` module) and then scaled,
    /// `.xpm` is parsed by [`crate::xpm`], and everything else goes through
    /// [`image::ImageReader`] with content-format guessing and decoder limits.
    /// Like Imlib2's loader loop, XPM and SVG content is recognized by its
    /// signature when raster decoding fails, so those files load under any or
    /// no extension.
    ///
    /// `size > 0` resizes with [`IconImage::scaled_imlib`] and distorts the
    /// aspect ratio, like the C cropped square scaling. `size <= 0` returns a
    /// 1x1 opaque white image. Positive sizes above
    /// [`MAX_ICON_SIDE`] or [`MAX_ICON_PIXELS`] return `None` before the file
    /// is read or decoded.
    ///
    /// Only regular files up to 8 MiB are accepted. SVG input is additionally
    /// capped at 1 MiB, SVGZ (gzip magic) is rejected, external image
    /// references are denied, and device-space bounds are preflighted before
    /// rendering. Raster decoding uses `image::ImageReader` limits and
    /// re-checks the decoded dimensions.
    pub fn load(path: &Path, size: i32) -> Option<Self> {
        if !size_within_icon_budget(size) {
            return None;
        }
        let metadata = icon_file_metadata(path)?;

        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);

        if extension.as_deref() == Some("svg") {
            if metadata.len() > MAX_SVG_BYTES {
                return None;
            }
            let data = read_file_limited(path, MAX_SVG_BYTES)?;
            return Self::from_svg(&data, size);
        }

        if extension.as_deref() == Some("xpm") {
            let data = read_file_limited(path, MAX_ICON_FILE_BYTES)?;
            if let Ok(text) = String::from_utf8(data)
                && let Some(image) = Self::from_xpm(&text)
            {
                return Some(image.fit_icon_size(size));
            }
            // Imlib2 keeps trying other loaders when the XPM loader fails, so
            // fall through to raster decoding and the content fallbacks.
        }

        let mut reader = image::ImageReader::open(path)
            .ok()?
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_ICON_SIDE as u32);
        limits.max_image_height = Some(MAX_ICON_SIDE as u32);
        limits.max_alloc = Some(MAX_RASTER_DECODE_BYTES);
        reader.limits(limits);

        match reader.decode() {
            Ok(image) => {
                if !source_dimensions_within_budget(image.width(), image.height()) {
                    return None;
                }
                Some(Self::from_rgba8(image.to_rgba8())?.fit_icon_size(size))
            }
            Err(_) => Self::load_content_fallback(path, size),
        }
    }

    /// Decodes an in-memory raster image (PNG/JPEG/GIF/WebP) without touching
    /// the filesystem. The same decoder limits and RGBA conversion as
    /// [`IconImage::load`] apply; SVG and XPM are not accepted because their
    /// decode needs a target size or text parser.
    ///
    /// Used by the embedded default-icon assets (Task 37).
    pub fn from_encoded(data: &[u8]) -> Option<Self> {
        let mut reader = image::ImageReader::new(std::io::Cursor::new(data))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_ICON_SIDE as u32);
        limits.max_image_height = Some(MAX_ICON_SIDE as u32);
        limits.max_alloc = Some(MAX_RASTER_DECODE_BYTES);
        reader.limits(limits);
        let image = reader.decode().ok()?;
        if !source_dimensions_within_budget(image.width(), image.height()) {
            return None;
        }
        Self::from_rgba8(image.to_rgba8())
    }

    /// Loads `path` at its natural size, for callers that scale it themselves
    /// (C `load_image` + `imlib_image_get_width/height`).
    ///
    /// Raster and XPM inputs keep their decoded dimensions. SVG inputs render
    /// at librsvg's intrinsic pixbuf size (C's `HAVE_RSVG` fallback) instead of
    /// a square target, so the aspect ratio survives. The same file, SVG,
    /// raster and budget rules as [`IconImage::load`] apply.
    pub fn load_natural(path: &Path) -> Option<Self> {
        let metadata = icon_file_metadata(path)?;

        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);

        if extension.as_deref() == Some("svg") {
            if metadata.len() > MAX_SVG_BYTES {
                return None;
            }
            let data = read_file_limited(path, MAX_SVG_BYTES)?;
            return Self::from_svg_natural(&data);
        }

        if extension.as_deref() == Some("xpm") {
            let data = read_file_limited(path, MAX_ICON_FILE_BYTES)?;
            if let Ok(text) = String::from_utf8(data)
                && let Some(image) = Self::from_xpm(&text)
            {
                return Some(image);
            }
        }

        let mut reader = image::ImageReader::open(path)
            .ok()?
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_ICON_SIDE as u32);
        limits.max_image_height = Some(MAX_ICON_SIDE as u32);
        limits.max_alloc = Some(MAX_RASTER_DECODE_BYTES);
        reader.limits(limits);

        match reader.decode() {
            Ok(image) => {
                if !source_dimensions_within_budget(image.width(), image.height()) {
                    return None;
                }
                Self::from_rgba8(image.to_rgba8())
            }
            Err(_) => Self::load_content_fallback_natural(path),
        }
    }

    /// Tries the non-raster content formats Imlib2 would fall back to.
    ///
    /// Imlib2's loader loop tries every loader after the extension's best
    /// guess fails, so XPM content and SVG content load under any (or no)
    /// extension. XPM is checked first because its marker test is cheap.
    fn load_content_fallback(path: &Path, size: i32) -> Option<Self> {
        if let Some(image) = Self::load_xpm_fallback(path, size) {
            return Some(image);
        }
        Self::load_svg_fallback(path, size)
    }

    /// [`IconImage::load_content_fallback`] without scaling.
    fn load_content_fallback_natural(path: &Path) -> Option<Self> {
        if let Some(image) = Self::load_xpm_fallback_natural(path) {
            return Some(image);
        }
        Self::load_svg_fallback_natural(path)
    }

    /// Recognizes SVG content by signature when raster decoding fails.
    ///
    /// This mirrors Imlib2 `loader_svg.c`'s `_sig_check`: at least 32 bytes,
    /// a `<svg` prefix, or an XML declaration, comment or SVG DOCTYPE prefix
    /// followed by `<svg` within the first 4096 bytes. SVGZ is rejected here
    /// even though the loader accepts `.svgz` names, because this port never
    /// inflates compressed input. The normal SVG preflight runs in
    /// [`IconImage::from_svg`].
    fn load_svg_fallback(path: &Path, size: i32) -> Option<Self> {
        let data = read_file_limited(path, MAX_SVG_BYTES)?;
        if !looks_like_svg(&data) {
            return None;
        }
        Self::from_svg(&data, size)
    }

    /// [`IconImage::load_svg_fallback`] without scaling.
    fn load_svg_fallback_natural(path: &Path) -> Option<Self> {
        let data = read_file_limited(path, MAX_SVG_BYTES)?;
        if !looks_like_svg(&data) {
            return None;
        }
        Self::from_svg_natural(&data)
    }

    /// Recognizes XPM content by its marker when raster decoding fails, so XPM
    /// files with another extension still load.
    fn load_xpm_fallback(path: &Path, size: i32) -> Option<Self> {
        let data = read_file_limited(path, MAX_ICON_FILE_BYTES)?;
        let text = String::from_utf8(data).ok()?;
        if !text.trim_start().starts_with("/* XPM */") {
            return None;
        }
        Some(Self::from_xpm(&text)?.fit_icon_size(size))
    }

    /// [`IconImage::load_xpm_fallback`] without scaling.
    fn load_xpm_fallback_natural(path: &Path) -> Option<Self> {
        let data = read_file_limited(path, MAX_ICON_FILE_BYTES)?;
        let text = String::from_utf8(data).ok()?;
        if !text.trim_start().starts_with("/* XPM */") {
            return None;
        }
        Self::from_xpm(&text)
    }

    /// Converts imlib-style ARGB words (`0xAARRGGBB`) to RGBA8.
    ///
    /// `w * h` must equal `data.len()` and fit [`MAX_ICON_SIDE`] /
    /// [`MAX_ICON_PIXELS`], otherwise `None` is returned. The budget is
    /// checked after the checked `u32` -> `i32` conversion and before the
    /// output buffer is allocated.
    pub fn from_argb(data: &[u32], w: u32, h: u32) -> Option<Self> {
        let width = i32::try_from(w).ok()?;
        let height = i32::try_from(h).ok()?;
        if !dimensions_within_icon_budget(width, height) {
            return None;
        }
        let count = (w as usize).checked_mul(h as usize)?;
        if count != data.len() {
            return None;
        }
        let mut pixels = Vec::with_capacity(count.checked_mul(4)?);
        for &word in data {
            pixels.push(((word >> 16) & 0xff) as u8);
            pixels.push(((word >> 8) & 0xff) as u8);
            pixels.push((word & 0xff) as u8);
            pixels.push(((word >> 24) & 0xff) as u8);
        }
        Some(Self {
            width,
            height,
            pixels,
        })
    }

    /// Decodes XPM text, see [`crate::xpm::parse_xpm`].
    pub fn from_xpm(text: &str) -> Option<Self> {
        let image = xpm::parse_xpm(text)?;
        Some(Self {
            width: i32::try_from(image.width).ok()?,
            height: i32::try_from(image.height).ok()?,
            pixels: image.pixels,
        })
    }

    /// Scales to exactly `width` x `height`, distorting the aspect ratio with
    /// [`image::imageops::FilterType::Triangle`].
    ///
    /// This is the non-C scaler used by task thumbnails and as the fallback of
    /// [`IconImage::scaled_imlib`]. Non-positive target dimensions return a
    /// 1x1 opaque white image, the same rule [`IconImage::load`] uses for a
    /// non-positive icon size. Positive targets above [`MAX_ICON_SIDE`] or
    /// [`MAX_ICON_PIXELS`] return a 1x1 fully transparent image without
    /// allocating the target. A source with malformed dimensions yields a
    /// fully transparent target.
    pub fn scaled(&self, width: i32, height: i32) -> Self {
        if width <= 0 || height <= 0 {
            return Self::opaque_white(1, 1);
        }
        if !dimensions_within_icon_budget(width, height) {
            return Self::transparent(1, 1);
        }
        let source_width = self.width.max(0) as u32;
        let source_height = self.height.max(0) as u32;
        if let Some(source) =
            image::RgbaImage::from_raw(source_width, source_height, self.pixels.clone())
        {
            let scaled = image::imageops::resize(
                &source,
                width as u32,
                height as u32,
                image::imageops::FilterType::Triangle,
            );
            if let Some(image) = Self::from_rgba8(scaled) {
                return image;
            }
        }
        Self::transparent(width, height)
    }

    /// Scales to exactly `width` x `height` with Imlib2, like C
    /// `imlib_create_cropped_scaled_image`.
    ///
    /// This is the C-compatible scaler used by launcher/button icons
    /// ([`IconImage::load`]), executor icons and task icons. The non-positive,
    /// over-budget and malformed-source rules are the same as
    /// [`IconImage::scaled`]: a non-positive target returns the 1x1 opaque
    /// white sentinel, a target above [`MAX_ICON_SIDE`]/[`MAX_ICON_PIXELS`]
    /// returns a 1x1 transparent image, and a malformed source yields a
    /// transparent target.
    ///
    /// When the `imlib2` feature is disabled or Imlib2 fails, this falls back
    /// to [`IconImage::scaled`]'s Triangle filter and logs under
    /// `DEBUG_ICONS`.
    ///
    /// `alpha` selects the source alpha flag Imlib2 sees; see [`ImlibAlpha`].
    pub fn scaled_imlib(&self, width: i32, height: i32, alpha: ImlibAlpha) -> Self {
        if width <= 0 || height <= 0 {
            return Self::opaque_white(1, 1);
        }
        if !dimensions_within_icon_budget(width, height) {
            return Self::transparent(1, 1);
        }
        match crate::imlib::scale(self, width, height, alpha) {
            Some(image) => image,
            None => {
                if DEBUG_ICONS.load(Ordering::Relaxed) {
                    tint2_log!(
                        "imlib2 scaling unavailable for {}x{} -> {width}x{height}; using Triangle",
                        self.width,
                        self.height
                    );
                }
                self.scaled(width, height)
            }
        }
    }

    /// Converts a decoded raster to an [`IconImage`].
    fn from_rgba8(image: image::RgbaImage) -> Option<Self> {
        Some(Self {
            width: i32::try_from(image.width()).ok()?,
            height: i32::try_from(image.height()).ok()?,
            pixels: image.into_raw(),
        })
    }

    /// Renders SVG data at `size` x `size`, see [`IconImage::load`].
    ///
    /// C's Imlib2 SVG loader rasterizes at the document's intrinsic size and
    /// lets Imlib2 scale the result, so this path does the same. resvg's
    /// direct target-size render is only the fallback for documents librsvg
    /// cannot rasterize within the icon budget.
    fn from_svg(data: &[u8], size: i32) -> Option<Self> {
        let tree = Self::svg_tree(data)?;
        let librsvg_fits = svg_intrinsic_within_librsvg_cap(&tree);
        // The librsvg path renders at the natural size, so it also needs the
        // device-space coordinate cap at scale 1. Documents with an oversized
        // intrinsic pixmap or coordinates keep the bounded resvg target-size
        // render, whose own scaled checks run below.
        if librsvg_fits
            && svg_tree_within_device_limit(&tree, 1.0, 1.0)
            && let Some(image) = crate::rsvg::render_svg(data)
        {
            return Some(image.fit_icon_size(size));
        }
        if librsvg_fits {
            crate::rsvg::log_resvg_fallback();
        } else {
            crate::rsvg::log_intrinsic_cap();
        }
        Self::render_svg(&tree, size, size)
    }

    /// Renders SVG data at its intrinsic size, see
    /// [`IconImage::load_natural`].
    fn from_svg_natural(data: &[u8]) -> Option<Self> {
        let tree = Self::svg_tree(data)?;
        if !svg_intrinsic_within_librsvg_cap(&tree) {
            // A natural-size load cannot be bounded by scaling down; reject the
            // oversized pixmap instead of allocating it.
            crate::rsvg::log_intrinsic_cap();
            return None;
        }
        if !svg_tree_within_device_limit(&tree, 1.0, 1.0) {
            return None;
        }
        if let Some(image) = crate::rsvg::render_svg(data) {
            return Some(image);
        }
        crate::rsvg::log_resvg_fallback();
        let size = tree.size();
        let width = intrinsic_svg_side(size.width())?;
        let height = intrinsic_svg_side(size.height())?;
        Self::render_svg(&tree, width, height)
    }

    /// Parses and validates SVG bytes for rendering.
    ///
    /// Fails closed for SVGZ, DTD/declarations, oversized documents, more than
    /// [`MAX_SVG_USE_TAGS`] local-name `<use>` tags, any external or embedded
    /// data image, and non-finite/zero intrinsic sizes.
    fn svg_tree(data: &[u8]) -> Option<resvg::usvg::Tree> {
        if data.len() as u64 > MAX_SVG_BYTES {
            return None;
        }
        // SVGZ is gzip-compressed XML. Inflation is deliberately unsupported:
        // reject the magic before any parser sees it.
        if data.starts_with(&[0x1f, 0x8b]) {
            return None;
        }
        // Deny external references from the raw bytes before any renderer (or
        // XML entity expansion) can act on them. Only local #fragments pass.
        if !svg_references_are_local(data) {
            return None;
        }
        let use_count = count_svg_use_tags(data)?;
        if use_count > MAX_SVG_USE_TAGS {
            return None;
        }

        // Any external `<image>` reference or embedded data image makes the
        // whole icon fail closed; the resolvers never touch the file system,
        // network or an image decoder.
        let denied_image = Arc::new(AtomicBool::new(false));
        let options = resvg::usvg::Options {
            max_depth: MAX_SVG_DEPTH,
            ..Default::default()
        };
        let resolvers = resvg::usvg::Resolvers {
            image_href: svg_image_href_resolver(Arc::clone(&denied_image)),
            ..Default::default()
        };

        let tree = resvg::usvg::Tree::from_data(data, &options, &resolvers).ok()?;
        if denied_image.load(Ordering::Relaxed) {
            return None;
        }

        let size = tree.size();
        let width = size.width();
        let height = size.height();
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return None;
        }
        Some(tree)
    }

    /// Renders a parsed SVG tree at an exact target size.
    fn render_svg(tree: &resvg::usvg::Tree, width: i32, height: i32) -> Option<Self> {
        if !dimensions_within_icon_budget(width, height) {
            return None;
        }
        if width <= 0 || height <= 0 {
            return Some(Self::opaque_white(1, 1));
        }

        let tree_size = tree.size();
        let tree_width = tree_size.width();
        let tree_height = tree_size.height();
        let scale_x = f64::from(width) / f64::from(tree_width);
        let scale_y = f64::from(height) / f64::from(tree_height);
        if !scale_x.is_finite() || !scale_y.is_finite() || scale_x <= 0.0 || scale_y <= 0.0 {
            return None;
        }

        // tiny-skia 0.12.0 can still abort the process on some extreme
        // coordinate/path combinations. This device-space preflight rejects
        // the known large-coordinate cases before `resvg::render`; a subprocess
        // renderer with OS resource limits is a later hardening option.
        if !svg_tree_within_device_limit(tree, scale_x, scale_y) {
            return None;
        }
        let render_scale_x = scale_x as f32;
        let render_scale_y = scale_y as f32;
        if !render_scale_x.is_finite() || !render_scale_y.is_finite() {
            return None;
        }

        let target_width = u32::try_from(width).ok()?;
        let target_height = u32::try_from(height).ok()?;
        let mut pixmap = tiny_skia::Pixmap::new(target_width, target_height)?;
        let transform = tiny_skia::Transform::from_scale(render_scale_x, render_scale_y);
        resvg::render(tree, transform, &mut pixmap.as_mut());

        let capacity = (target_width as usize)
            .checked_mul(target_height as usize)
            .and_then(|pixels| pixels.checked_mul(4))?;
        let mut pixels = Vec::with_capacity(capacity);
        for pixel in pixmap.pixels() {
            let color = pixel.demultiply();
            pixels.extend_from_slice(&[color.red(), color.green(), color.blue(), color.alpha()]);
        }
        Some(Self {
            width,
            height,
            pixels,
        })
    }

    /// Fits a decoded image into the icon square.
    ///
    /// Uses the Imlib2 scaler with file-loaded alpha semantics, like C
    /// `load_image` followed by `scale_icon`/`imlib_create_cropped_scaled_image`.
    fn fit_icon_size(self, size: i32) -> Self {
        if size <= 0 {
            Self::opaque_white(1, 1)
        } else {
            self.scaled_imlib(size, size, ImlibAlpha::Auto)
        }
    }

    /// An opaque white image.
    ///
    /// The buffer length uses checked multiplication; callers pass only the
    /// 1x1 sentinel or budget-checked dimensions.
    fn opaque_white(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            pixels: vec![255; pixel_buffer_len(width, height)],
        }
    }

    /// A fully transparent image.
    ///
    /// The buffer length uses checked multiplication; callers pass only the
    /// 1x1 sentinel or budget-checked dimensions.
    fn transparent(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; pixel_buffer_len(width, height)],
        }
    }
}

/// True when the SVG contains only local `#fragment` resource references.
///
/// This is a renderer-independent denial layer on top of the resvg preflight:
/// every `href`/`xlink:href` value and every CSS `url(...)` in tags, attribute
/// values and text content must be a non-empty local fragment (`#id`);
/// `@import`, `<?xml-stylesheet` and XInclude elements are rejected outright.
/// External schemes (`http:`, `https:`, `ftp:`, `file:`, `data:`), relative
/// paths, absolute paths and entity-encoded values therefore fail closed.
///
/// Comments, CDATA and other processing instructions are skipped so
/// documentation URLs inside comments do not produce false positives. A
/// construct that cannot be scanned to its terminator is rejected.
fn svg_references_are_local(data: &[u8]) -> bool {
    let mut index = 0;
    let mut text_start = 0;
    while index < data.len() {
        if data[index] != b'<' {
            index += 1;
            continue;
        }
        if !css_has_only_local_urls(&data[text_start..index]) {
            return false;
        }
        if data[index..].starts_with(b"<!--") {
            let Some(end) = find_bytes(&data[index + 4..], b"-->") else {
                return false;
            };
            index += 4 + end + 3;
            text_start = index;
            continue;
        }
        if data[index..].starts_with(b"<![CDATA[") {
            let Some(end) = find_bytes(&data[index + 9..], b"]]>") else {
                return false;
            };
            // CDATA is often used for <style> content, so it must be scanned
            // like text rather than skipped: `@import url(http://...)` must not
            // hide behind a CDATA section.
            if !css_has_only_local_urls(&data[index + 9..index + 9 + end]) {
                return false;
            }
            index += 9 + end + 3;
            text_start = index;
            continue;
        }
        if data[index..].starts_with(b"<?") {
            let Some(end) = find_bytes(&data[index + 2..], b"?>") else {
                return false;
            };
            let instruction = trim_ascii(&data[index + 2..index + 2 + end]);
            if starts_with_ascii_case(instruction, b"xml-stylesheet") {
                return false;
            }
            // Defense in depth: a non-stylesheet PI cannot legitimately need
            // an external CSS URL or @import either.
            if !css_has_only_local_urls(instruction) {
                return false;
            }
            index += 2 + end + 2;
            text_start = index;
            continue;
        }
        if data[index..].starts_with(b"</") {
            let Some(end) = find_bytes(&data[index + 2..], b">") else {
                return false;
            };
            index += 2 + end + 1;
            text_start = index;
            continue;
        }
        if data[index..].starts_with(b"<!") {
            // DOCTYPE/ENTITY and other declarations fail closed. The use
            // scanner repeats this check, but the raw reference scan runs
            // first and must not let declarations through.
            return false;
        }

        let name_start = index + 1;
        let mut cursor = name_start;
        while cursor < data.len() && !is_svg_tag_name_end(data[cursor]) {
            cursor += 1;
        }
        if cursor == name_start {
            return false;
        }
        let name = &data[name_start..cursor];
        let local = name.rsplit(|byte| *byte == b':').next().unwrap_or(name);
        if local.eq_ignore_ascii_case(b"include") {
            // XInclude (any prefix) is never needed by an icon.
            return false;
        }

        loop {
            while cursor < data.len() && data[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor >= data.len() {
                return false;
            }
            if data[cursor] == b'>' {
                cursor += 1;
                break;
            }
            if data[cursor] == b'/' {
                if data.get(cursor + 1) == Some(&b'>') {
                    cursor += 2;
                    break;
                }
                return false;
            }
            let attribute_start = cursor;
            while cursor < data.len()
                && !matches!(data[cursor], b'=' | b'>' | b'/')
                && !data[cursor].is_ascii_whitespace()
            {
                cursor += 1;
            }
            if cursor == attribute_start {
                return false;
            }
            let attribute_name = &data[attribute_start..cursor];
            while cursor < data.len() && data[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if data.get(cursor) != Some(&b'=') {
                return false;
            }
            cursor += 1;
            while cursor < data.len() && data[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            let Some(&quote) = data.get(cursor) else {
                return false;
            };
            if quote != b'\'' && quote != b'"' {
                return false;
            }
            cursor += 1;
            let value_start = cursor;
            while cursor < data.len() && data[cursor] != quote {
                cursor += 1;
            }
            if cursor >= data.len() {
                return false;
            }
            let value = &data[value_start..cursor];
            cursor += 1;

            let attribute_local = attribute_name
                .rsplit(|byte| *byte == b':')
                .next()
                .unwrap_or(attribute_name);
            if attribute_local.eq_ignore_ascii_case(b"href") && !is_local_fragment(value) {
                return false;
            }
            if !css_has_only_local_urls(value) {
                return false;
            }
        }
        index = cursor;
        text_start = index;
    }
    css_has_only_local_urls(&data[text_start..])
}

/// True when every CSS `url(...)` in `value` is a local fragment and no
/// `@import` appears. Used for attribute values and text/`<style>` content.
fn css_has_only_local_urls(value: &[u8]) -> bool {
    let mut index = 0;
    while index < value.len() {
        if starts_with_ascii_case(&value[index..], b"@import") {
            return false;
        }
        if !starts_with_ascii_case(&value[index..], b"url(") {
            index += 1;
            continue;
        }
        let start = index + 4;
        let mut cursor = start;
        let mut quote = None;
        while cursor < value.len() {
            match value[cursor] {
                b'\'' | b'"' if quote.is_none() => quote = Some(value[cursor]),
                byte if Some(byte) == quote => quote = None,
                b')' if quote.is_none() => break,
                _ => {}
            }
            cursor += 1;
        }
        if cursor >= value.len() {
            return false;
        }
        if !is_local_fragment(&value[start..cursor]) {
            return false;
        }
        index = cursor + 1;
    }
    true
}

/// True when `value` is a non-empty local `#fragment`, optionally quoted.
fn is_local_fragment(value: &[u8]) -> bool {
    let value = trim_ascii(value);
    let value = match (value.first(), value.last()) {
        (Some(b'\''), Some(b'\'')) | (Some(b'"'), Some(b'"')) if value.len() >= 2 => {
            trim_ascii(&value[1..value.len() - 1])
        }
        _ => value,
    };
    let Some((&b'#', fragment)) = value.split_first() else {
        return false;
    };
    !fragment.is_empty()
        && fragment
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

/// Case-insensitive byte-prefix test.
fn starts_with_ascii_case(data: &[u8], needle: &[u8]) -> bool {
    data.len() >= needle.len() && data[..needle.len()].eq_ignore_ascii_case(needle)
}

/// Trims ASCII whitespace from both ends.
fn trim_ascii(data: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = data.len();
    while start < end && data[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && data[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    &data[start..end]
}

/// Counts local-name `<use>` start tags in SVG bytes.
///
/// The scanner skips comments, CDATA, processing instructions and closing
/// tags, rejects every other `<!` declaration (DOCTYPE/ENTITY and friends),
/// and strips an optional namespace prefix before comparing the local name.
/// It returns `None` when a construct cannot be scanned to its terminator or
/// when a declaration is present, so malformed or entity-expanded markup fails
/// closed.
fn count_svg_use_tags(data: &[u8]) -> Option<usize> {
    let mut count = 0;
    let mut index = 0;
    while index < data.len() {
        if data[index] != b'<' {
            index += 1;
            continue;
        }
        if data[index..].starts_with(b"<!--") {
            let end = find_bytes(&data[index + 4..], b"-->")?;
            index += 4 + end + 3;
            continue;
        }
        if data[index..].starts_with(b"<![CDATA[") {
            let end = find_bytes(&data[index + 9..], b"]]>")?;
            index += 9 + end + 3;
            continue;
        }
        if data[index..].starts_with(b"<?") {
            let end = find_bytes(&data[index + 2..], b"?>")?;
            index += 2 + end + 2;
            continue;
        }
        if data[index..].starts_with(b"</") {
            // Closing tags are not counted as uses.
            let end = find_bytes(&data[index + 2..], b">")?;
            index += 2 + end + 1;
            continue;
        }
        if data[index..].starts_with(b"<!") {
            // Any remaining `<!...>` is a declaration: DOCTYPE, ENTITY,
            // ELEMENT, ATTLIST, NOTATION, and so on. Icons do not need DTDs,
            // and an XML entity can expand to markup that this scanner cannot
            // see (for example `<!ENTITY u "<use href='#g'/>">` followed by
            // `&u;`). Reject every declaration instead of trying to parse it.
            return None;
        }

        let name_start = index + 1;
        let mut name_end = name_start;
        while name_end < data.len() && !is_svg_tag_name_end(data[name_end]) {
            name_end += 1;
        }
        if name_end == name_start {
            return None;
        }
        let name = &data[name_start..name_end];
        let local = name.rsplit(|byte| *byte == b':').next().unwrap_or(name);
        if local.eq_ignore_ascii_case(b"use") {
            count += 1;
        }
        index = find_svg_tag_end(data, name_end)?;
    }
    Some(count)
}

/// Finds `needle` in `haystack`, returning its start offset.
fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// True for bytes that terminate an XML tag name.
fn is_svg_tag_name_end(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>')
}

/// Finds the end of an opening tag, respecting quoted attributes, and returns
/// the index after `>`.
fn find_svg_tag_end(data: &[u8], mut index: usize) -> Option<usize> {
    let mut quote = None;
    while index < data.len() {
        match data[index] {
            b'\'' | b'"' => {
                if quote == Some(data[index]) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(data[index]);
                }
            }
            b'>' if quote.is_none() => return Some(index + 1),
            _ => {}
        }
        index += 1;
    }
    None
}

/// True when the whole SVG tree's device-space bounds are finite and within
/// [`MAX_SVG_DEVICE_COORD`].
fn svg_tree_within_device_limit(tree: &resvg::usvg::Tree, sx: f64, sy: f64) -> bool {
    if let Some(rect) = tree.root().abs_layer_bounding_box()
        && !svg_rect_within_device_limit(rect.x(), rect.y(), rect.width(), rect.height(), sx, sy)
    {
        return false;
    }
    svg_group_within_device_limit(tree.root(), sx, sy, 0)
}

/// Recursively checks a group's stroke bounding boxes, including clip, mask
/// and pattern subroots, with a bounded recursion depth.
fn svg_group_within_device_limit(
    group: &resvg::usvg::Group,
    sx: f64,
    sy: f64,
    depth: usize,
) -> bool {
    if depth > MAX_SVG_TRAVERSAL_DEPTH {
        return false;
    }
    for node in group.children() {
        if let Some(rect) = node.abs_stroke_bounding_box()
            && !svg_rect_within_device_limit(
                rect.x(),
                rect.y(),
                rect.width(),
                rect.height(),
                sx,
                sy,
            )
        {
            return false;
        }
        if let resvg::usvg::Node::Group(child) = node
            && !svg_group_within_device_limit(child, sx, sy, depth + 1)
        {
            return false;
        }
        let mut subroots_ok = true;
        node.subroots(|subroot| {
            if subroots_ok && !svg_group_within_device_limit(subroot, sx, sy, depth + 1) {
                subroots_ok = false;
            }
        });
        if !subroots_ok {
            return false;
        }
    }
    true
}

/// Scales a canvas-space rectangle into device space and checks every
/// coordinate and extent.
fn svg_rect_within_device_limit(x: f32, y: f32, width: f32, height: f32, sx: f64, sy: f64) -> bool {
    let x = f64::from(x) * sx;
    let y = f64::from(y) * sy;
    let width = f64::from(width) * sx;
    let height = f64::from(height) * sy;
    let finite = |value: f64| value.is_finite() && value.abs() <= MAX_SVG_DEVICE_COORD;
    finite(x) && finite(y) && finite(width) && finite(height)
}

/// Builds image resolvers that deny all external references and embedded
/// data images.
///
/// `denied` is set whenever a resolver would otherwise read a file, a URL or
/// decode embedded data, so `from_svg` can reject the whole icon instead of
/// rendering a partial one.
fn svg_image_href_resolver(denied: Arc<AtomicBool>) -> resvg::usvg::ImageHrefResolver<'static> {
    let denied_for_string = Arc::clone(&denied);
    let resolve_string: resvg::usvg::ImageHrefStringResolverFn<'static> =
        Box::new(move |_, _, _| {
            denied_for_string.store(true, Ordering::Relaxed);
            None
        });
    let denied_for_data = Arc::clone(&denied);
    let resolve_data: resvg::usvg::ImageHrefDataResolverFn<'static> =
        Box::new(move |_, _, _, _| {
            denied_for_data.store(true, Ordering::Relaxed);
            None
        });
    resvg::usvg::ImageHrefResolver {
        resolve_string,
        resolve_data,
    }
}

impl IconImage {
    /// Applies C `adjust_asb` to every pixel.
    ///
    /// Fully transparent pixels are left untouched. Saturation is added in
    /// `[-1, 1]` and clamped, alpha is multiplied by `alpha / 100` and
    /// clamped, and the brightness offset `brightness / 100 * 255` is added to
    /// each RGB channel, exactly like the C function. `brightness` in C's HSV
    /// conversion is the pixel's own value and is not changed.
    pub fn adjust_asb(&self, alpha: i32, saturation: i32, brightness: i32) -> Self {
        let mut adjusted = self.clone();
        for pixel in adjusted.pixels.chunks_exact_mut(4) {
            let out = adjust_pixel(
                [pixel[0], pixel[1], pixel[2], pixel[3]],
                alpha,
                saturation,
                brightness,
            );
            pixel.copy_from_slice(&out);
        }
        adjusted
    }

    /// Returns the pixel at `(x, y)` as `(r, g, b, a)`.
    ///
    /// Coordinates outside the image, including negative ones, are reported
    /// as fully transparent `(0, 0, 0, 0)`, like reading a cleared surface. A
    /// malformed buffer also reports transparent instead of panicking.
    pub fn pixel(&self, x: i32, y: i32) -> (u8, u8, u8, u8) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return (0, 0, 0, 0);
        }
        let offset = (y as usize * self.width as usize + x as usize) * 4;
        match self.pixels.get(offset..offset + 4) {
            Some(pixel) => (pixel[0], pixel[1], pixel[2], pixel[3]),
            None => (0, 0, 0, 0),
        }
    }

    /// Mean color of the non-transparent pixels, like C
    /// `get_image_mean_color`.
    ///
    /// Fully transparent pixels do not contribute. The result is always
    /// opaque, and an image without visible pixels yields black with alpha 1,
    /// matching the C bzero-then-`alpha = 1.0` behavior.
    pub fn mean_color(&self) -> Color {
        let mut sum = [0u64; 3];
        let mut count = 0u64;
        for pixel in self.pixels.chunks_exact(4) {
            if pixel[3] == 0 {
                continue;
            }
            sum[0] += u64::from(pixel[0]);
            sum[1] += u64::from(pixel[1]);
            sum[2] += u64::from(pixel[2]);
            count += 1;
        }
        let count = count.max(1) as f64;
        Color {
            rgb: [
                sum[0] as f64 / 255.0 / count,
                sum[1] as f64 / 255.0 / count,
                sum[2] as f64 / 255.0 / count,
            ],
            alpha: 1.0,
        }
    }
}

/// C `adjust_asb` for one straight RGBA8 pixel.
fn adjust_pixel(
    [red, green, blue, alpha]: [u8; 4],
    alpha_adjust: i32,
    saturation_adjust: i32,
    brightness_adjust: i32,
) -> [u8; 4] {
    let mut a = i32::from(alpha);
    if a == 0 {
        return [red, green, blue, alpha];
    }
    let mut r = i32::from(red);
    let mut g = i32::from(green);
    let mut b = i32::from(blue);

    // RGB -> HSV, in f32 like the C code.
    let cmax = r.max(g).max(b);
    let cmin = r.min(g).min(b);
    let delta = cmax - cmin;
    let value = cmax as f32 / 255.0;
    let mut saturation = if cmax != 0 {
        delta as f32 / cmax as f32
    } else {
        0.0
    };
    let hue = if saturation == 0.0 {
        0.0
    } else {
        let redc = (cmax - r) as f32 / delta as f32;
        let greenc = (cmax - g) as f32 / delta as f32;
        let bluec = (cmax - b) as f32 / delta as f32;
        let hue = if r == cmax {
            bluec - greenc
        } else if g == cmax {
            2.0 + redc - bluec
        } else {
            4.0 + greenc - redc
        };
        let hue = hue / 6.0;
        if hue < 0.0 { hue + 1.0 } else { hue }
    };

    // Adjust H, S and A.
    saturation += saturation_adjust as f32 / 100.0;
    saturation = saturation.clamp(0.0, 1.0);
    a = ((a as f32) * (alpha_adjust as f32 / 100.0)) as i32;
    a = a.clamp(0, 255);

    // HSV -> RGB with C's `+ 0.5` rounding.
    let round = |channel: f32| (channel * 255.0 + 0.5) as i32;
    if saturation == 0.0 {
        let gray = round(value);
        r = gray;
        g = gray;
        b = gray;
    } else {
        let h2 = (hue - hue.trunc()) * 6.0;
        let f = h2 - h2.trunc();
        let p = value * (1.0 - saturation);
        let q = value * (1.0 - saturation * f);
        let t = value * (1.0 - saturation * (1.0 - f));
        match h2 as i32 {
            0 => {
                r = round(value);
                g = round(t);
                b = round(p);
            }
            1 => {
                r = round(q);
                g = round(value);
                b = round(p);
            }
            2 => {
                r = round(p);
                g = round(value);
                b = round(t);
            }
            3 => {
                r = round(p);
                g = round(q);
                b = round(value);
            }
            4 => {
                r = round(t);
                g = round(p);
                b = round(value);
            }
            5 => {
                r = round(value);
                g = round(p);
                b = round(q);
            }
            _ => {}
        }
    }

    // C applies the brightness offset here, after the HSV round trip.
    let offset = brightness_adjust as f32 / 100.0 * 255.0;
    r = ((r as f32 + offset) as i32).clamp(0, 255);
    g = ((g as f32 + offset) as i32).clamp(0, 255);
    b = ((b as f32 + offset) as i32).clamp(0, 255);

    [r as u8, g as u8, b as u8, a as u8]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_budget_boundaries() {
        // Non-positive sizes use the 1x1 sentinel and are always allowed.
        assert!(size_within_icon_budget(0));
        assert!(size_within_icon_budget(-5));

        // 4096x4096 is exactly MAX_ICON_PIXELS; 4097x4097 is just over.
        assert!(size_within_icon_budget(4096));
        assert!(!size_within_icon_budget(4097));

        // A square at the side cap is over the pixel cap; a strip is not.
        assert!(!size_within_icon_budget(MAX_ICON_SIDE));
        assert!(dimensions_within_icon_budget(MAX_ICON_SIDE, 1));
        assert!(!dimensions_within_icon_budget(MAX_ICON_SIDE + 1, 1));
        assert!(dimensions_within_icon_budget(
            MAX_ICON_SIDE,
            MAX_ICON_SIDE / 4
        ));
        assert!(!dimensions_within_icon_budget(
            MAX_ICON_SIDE,
            MAX_ICON_SIDE / 4 + 1
        ));
        assert!(!dimensions_within_icon_budget(4096, 4097));

        // Source raster dimensions use the same budgets but reject zero.
        assert!(source_dimensions_within_budget(4096, 4096));
        assert!(!source_dimensions_within_budget(4096, 4097));
        assert!(!source_dimensions_within_budget(8193, 1));
        assert!(!source_dimensions_within_budget(0, 1));
        assert!(!source_dimensions_within_budget(1, 0));

        // Non-positive dimensions are the caller's sentinel, not a budget
        // failure.
        assert!(dimensions_within_icon_budget(0, 10));
        assert!(dimensions_within_icon_budget(10, 0));
    }

    #[test]
    fn pixel_buffer_len_uses_checked_multiplication() {
        assert_eq!(pixel_buffer_len(2, 3), 24);
        assert_eq!(pixel_buffer_len(0, 3), 0);
        assert_eq!(pixel_buffer_len(-4, 10), 0);
    }

    #[test]
    fn librsvg_allocation_cap_rejects_oversized_intrinsic_pixmaps() {
        let cap_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2048" height="2048"><rect width="2048" height="2048"/></svg>"#;
        let over_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2049" height="2048"><rect width="2049" height="2048"/></svg>"#;
        let cap_tree = IconImage::svg_tree(cap_svg).expect("cap tree");
        let over_tree = IconImage::svg_tree(over_svg).expect("over tree");
        assert!(svg_intrinsic_within_librsvg_cap(&cap_tree));
        assert!(!svg_intrinsic_within_librsvg_cap(&over_tree));
    }

    #[test]
    fn svg_signature_matches_the_imlib_loader_rules() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8"/></svg>"#;
        assert!(looks_like_svg(svg));
        // The loader rejects files shorter than 32 bytes.
        assert!(!looks_like_svg(&svg[..31]));
        // XML declaration, comment and SVG DOCTYPE prefixes need <svg in the
        // first 4096 bytes.
        assert!(looks_like_svg(
            format!("<?xml version=\"1.0\"?>\n{}", String::from_utf8_lossy(svg)).as_bytes()
        ));
        assert!(looks_like_svg(
            format!("<!-- leading -->{}", String::from_utf8_lossy(svg)).as_bytes()
        ));
        assert!(looks_like_svg(
            format!(
                "<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"x\">\n{}",
                String::from_utf8_lossy(svg)
            )
            .as_bytes()
        ));
        assert!(!looks_like_svg(
            format!("<?xml version=\"1.0\"?>\n{}<svg/>", " ".repeat(5000)).as_bytes()
        ));
        assert!(!looks_like_svg(
            format!("<html>{}</html>", String::from_utf8_lossy(svg)).as_bytes()
        ));
        // Gzip magic (SVGZ) is always denied.
        let mut gzip = vec![0x1f, 0x8b];
        gzip.extend_from_slice(svg);
        assert!(!looks_like_svg(&gzip));
    }

    #[test]
    fn svg_use_scanner_handles_prefixes_comments_and_closing_tags() {
        assert_eq!(count_svg_use_tags(b"<svg><use/></svg>"), Some(1));
        assert_eq!(count_svg_use_tags(b"<svg><s:use/></svg>"), Some(1));
        assert_eq!(count_svg_use_tags(b"<svg></use></svg>"), Some(0));
        assert_eq!(count_svg_use_tags(b"<svg><!-- <use/> --></svg>"), Some(0));
        assert_eq!(
            count_svg_use_tags(b"<svg><![CDATA[<use/>]]></svg>"),
            Some(0)
        );
        assert_eq!(count_svg_use_tags(b"<svg><use"), None);
        assert_eq!(count_svg_use_tags(b"<!-- unterminated"), None);
        assert_eq!(count_svg_use_tags(b"<!DOCTYPE svg>"), None);
        assert_eq!(count_svg_use_tags(b"<!ENTITY u \"<use/>\">"), None);
    }
}
