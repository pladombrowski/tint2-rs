//! Imlib2-backed icon scaling, matching C `imlib_create_cropped_scaled_image`.
//!
//! C tint2 scales every launcher, button, task and executor icon with Imlib2,
//! whose area-box/bicubic resampler differs from the `image` crate's Triangle
//! filter. This module performs the same sequence on already-decoded RGBA:
//!
//! 1. RGBA8 is packed into Imlib2's `DATA32` `0xAARRGGBB` words.
//! 2. `imlib_create_image_using_copied_data` creates a source image. Imlib2
//!    copies the buffer, so the Rust vector can be dropped immediately.
//! 3. `imlib_image_set_has_alpha` reproduces imlib's loaded-image alpha flag
//!    (see [`crate::icon::ImlibAlpha`] and C `__imlib_ImageCheckAlpha`).
//! 4. `imlib_create_cropped_scaled_image` resizes the whole source into the
//!    exact target, with the default anti-alias flag C leaves enabled.
//! 5. The scaled data is read with `imlib_image_get_data_for_reading_only` and
//!    converted back to straight RGBA8; both images are freed.
//!
//! Security: Imlib2 never loads or decodes a file here. It receives only
//! already-decoded pixels whose source and target dimensions have passed the
//! [`crate::icon`] budgets, so its allocations are bounded by
//! [`crate::icon::MAX_ICON_PIXELS`].
//!
//! Every call is serialized by [`IMLIB_LOCK`] because Imlib2 keeps the current
//! image and rendering flags in one process-global context.

#[cfg(feature = "imlib2")]
use std::ffi::{c_char, c_int};
#[cfg(feature = "imlib2")]
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::icon::{IconImage, ImlibAlpha, dimensions_within_icon_budget};

/// Serializes access to Imlib2's process-global context.
#[cfg(feature = "imlib2")]
static IMLIB_LOCK: Mutex<()> = Mutex::new(());

/// Scales `source` to exactly `width` x `height` with Imlib2.
///
/// Returns `None` when the source buffer is malformed, a dimension is outside
/// the icon budget, Imlib2 fails, or the `imlib2` feature is disabled. The
/// caller then falls back to [`IconImage::scaled`].
pub(crate) fn scale(
    source: &IconImage,
    width: i32,
    height: i32,
    alpha: ImlibAlpha,
) -> Option<IconImage> {
    let source_width = source.width;
    let source_height = source.height;
    if source_width <= 0 || source_height <= 0 || width <= 0 || height <= 0 {
        return None;
    }
    if !dimensions_within_icon_budget(source_width, source_height)
        || !dimensions_within_icon_budget(width, height)
    {
        return None;
    }
    let source_pixels = usize::try_from(source_width)
        .ok()?
        .checked_mul(usize::try_from(source_height).ok()?)?;
    if source.pixels.len() != source_pixels.checked_mul(4)? {
        return None;
    }
    scale_impl(source, width, height, alpha)
}

#[cfg(not(feature = "imlib2"))]
fn scale_impl(
    _source: &IconImage,
    _width: i32,
    _height: i32,
    _alpha: ImlibAlpha,
) -> Option<IconImage> {
    None
}

#[cfg(feature = "imlib2")]
fn scale_impl(source: &IconImage, width: i32, height: i32, alpha: ImlibAlpha) -> Option<IconImage> {
    use std::os::raw::c_void;

    type ImlibImage = *mut c_void;

    // SAFETY: these declarations mirror `<Imlib2.h>` exactly: `Imlib_Image` is
    // `void *`, `DATA32` is `uint32_t`, and `char`/`int` are the C types used
    // by the library. The library is linked from the system (pkg-config
    // `Imlib2`), which the rest of the renderer already requires.
    #[link(name = "Imlib2")]
    unsafe extern "C" {
        fn imlib_create_image_using_copied_data(
            width: c_int,
            height: c_int,
            data: *mut u32,
        ) -> ImlibImage;
        fn imlib_context_set_image(image: ImlibImage);
        fn imlib_image_set_has_alpha(has_alpha: c_char);
        fn imlib_create_cropped_scaled_image(
            src_x: c_int,
            src_y: c_int,
            src_width: c_int,
            src_height: c_int,
            dst_width: c_int,
            dst_height: c_int,
        ) -> ImlibImage;
        fn imlib_image_get_data_for_reading_only() -> *mut u32;
        fn imlib_free_image();
    }

    let pixel_count = source.pixels.len() / 4;
    let target_count = (width as usize) * (height as usize);
    let has_alpha = match alpha {
        ImlibAlpha::Auto => source.pixels.chunks_exact(4).any(|pixel| pixel[3] != 255),
        ImlibAlpha::Force => true,
    };
    let has_alpha_flag: c_char = if has_alpha { 1 } else { 0 };

    // Pack straight RGBA into Imlib2's DATA32 layout. The source is bounded by
    // `MAX_ICON_PIXELS`, so this allocation is at most 64 MiB.
    let mut words = Vec::with_capacity(pixel_count);
    for pixel in source.pixels.chunks_exact(4) {
        words.push(
            (u32::from(pixel[3]) << 24)
                | (u32::from(pixel[0]) << 16)
                | (u32::from(pixel[1]) << 8)
                | u32::from(pixel[2]),
        );
    }

    let _guard = lock_imlib();

    // SAFETY: `words` is a live, correctly sized `width * height` array of
    // u32 words. Imlib2 copies the data before returning; a null result means
    // the image could not be allocated.
    let source_image = unsafe {
        imlib_create_image_using_copied_data(source.width, source.height, words.as_mut_ptr())
    };
    if source_image.is_null() {
        return None;
    }

    let scaled = {
        // SAFETY: `source_image` is a live image handle owned by this scope and
        // the make-current call takes no ownership. Imlib2's context is
        // serialized by the lock held above.
        unsafe {
            imlib_context_set_image(source_image);
            imlib_image_set_has_alpha(has_alpha_flag);
        }
        // SAFETY: the current image is `source_image`, whose rectangle is the
        // whole image; the target dimensions are positive and budget-checked.
        // The returned handle is owned by this scope, and an implicit
        // anti-alias flag of 1 matches C's untouched context default.
        unsafe {
            imlib_create_cropped_scaled_image(0, 0, source.width, source.height, width, height)
        }
    };

    // SAFETY: `source_image` is the handle created above and is not used after
    // this call. Freeing it releases the copy Imlib2 made in step 2.
    unsafe {
        imlib_context_set_image(source_image);
        imlib_free_image();
    }
    if scaled.is_null() {
        return None;
    }

    let pixels = {
        // SAFETY: `scaled` is a live image handle. Setting it as the current
        // image and reading its data are valid while the lock is held.
        unsafe {
            imlib_context_set_image(scaled);
            imlib_image_set_has_alpha(1);
        }
        // SAFETY: the returned pointer addresses the image's internal
        // `width * height` DATA32 buffer; it stays valid until the image is
        // freed below. The image data is copied out before that.
        let data = unsafe { imlib_image_get_data_for_reading_only() };
        if data.is_null() {
            None
        } else {
            // SAFETY: Imlib2 guarantees `data` points at `width * height`
            // words for the scaled image it belongs to.
            let words = unsafe { std::slice::from_raw_parts(data, target_count) };
            let mut pixels = Vec::with_capacity(target_count * 4);
            for &word in words {
                pixels.push(((word >> 16) & 0xff) as u8);
                pixels.push(((word >> 8) & 0xff) as u8);
                pixels.push((word & 0xff) as u8);
                pixels.push(((word >> 24) & 0xff) as u8);
            }
            Some(pixels)
        }
    };

    // SAFETY: `scaled` is the handle created above and is not used afterwards.
    unsafe {
        imlib_context_set_image(scaled);
        imlib_free_image();
    }

    Some(IconImage {
        width,
        height,
        pixels: pixels?,
    })
}

/// Locks the Imlib2 context, recovering from a poisoned mutex.
#[cfg(feature = "imlib2")]
fn lock_imlib() -> MutexGuard<'static, ()> {
    IMLIB_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}
