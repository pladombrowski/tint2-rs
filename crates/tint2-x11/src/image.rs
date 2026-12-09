//! ZPixmap read-back into straight RGBA8.
//!
//! `GetImage` returns the server's native pixel layout: a drawable-depth
//! dependent bits-per-pixel and scanline padding, with channels described by
//! the visual masks. Both the `-s` snapshot writer and the software icon
//! compositor need the same decoded result, so the conversion lives here.

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{ConnectionExt as _, Drawable, ImageFormat};

use crate::conn::{X11, X11Error};
use crate::visual::VisualInfo;

/// Reads `width` x `height` pixels at `(x, y)` from `drawable` as RGBA8.
///
/// A depth-32 drawable keeps its alpha byte; other depths become opaque. The
/// server pixmap format for `depth` supplies the bits-per-pixel and scanline
/// padding, and `visual` supplies channel masks, so BGRX/ARGB servers and
/// 24/32-bit pixmap formats both decode correctly.
#[allow(clippy::too_many_arguments)]
pub fn read_rgba_region(
    x11: &X11,
    drawable: Drawable,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    depth: u8,
    visual: &VisualInfo,
) -> Result<Vec<u8>, X11Error> {
    if width == 0 || height == 0 {
        return Ok(Vec::new());
    }
    let (bits_per_pixel, scanline_pad) = x11
        .conn
        .setup()
        .pixmap_formats
        .iter()
        .find(|format| format.depth == depth)
        .map(|format| (format.bits_per_pixel, format.scanline_pad))
        .unwrap_or((32, 32));
    let reply = x11
        .conn
        .get_image(ImageFormat::Z_PIXMAP, drawable, x, y, width, height, !0)?
        .reply()?;
    decode_zpixmap(
        &reply.data,
        i32::from(width),
        i32::from(height),
        depth,
        visual,
        bits_per_pixel,
        scanline_pad,
    )
}

/// Converts `GetImage` ZPixmap data to straight RGBA8.
///
/// Public as part of the crate's testable image path: `width`/`height` must be
/// positive, `bits_per_pixel` must be 24 or 32, and `data` must contain the
/// complete padded image. A malformed buffer is rejected instead of panicking.
pub fn decode_zpixmap(
    data: &[u8],
    width: i32,
    height: i32,
    depth: u8,
    visual: &VisualInfo,
    bits_per_pixel: u8,
    scanline_pad: u8,
) -> Result<Vec<u8>, X11Error> {
    if width <= 0 || height <= 0 {
        return Err(X11Error::ImageData(format!(
            "invalid image size {width}x{height}"
        )));
    }
    let width = width as usize;
    let height = height as usize;
    let bytes_per_pixel = match bits_per_pixel {
        24 | 32 => usize::from(bits_per_pixel) / 8,
        other => {
            return Err(X11Error::ImageData(format!(
                "unsupported {other}-bit ZPixmap for depth {depth}"
            )));
        }
    };
    let stride = row_stride(width, bits_per_pixel, scanline_pad);
    if data.len() < stride * height {
        return Err(X11Error::ImageData(format!(
            "GetImage returned {} bytes for {width}x{height} depth {depth}",
            data.len()
        )));
    }

    let mut rgba = vec![0u8; width * height * 4];
    for y in 0..height {
        let row = &data[y * stride..(y + 1) * stride];
        for x in 0..width {
            let offset = x * bytes_per_pixel;
            let pixel = match bytes_per_pixel {
                4 => u32::from_le_bytes([
                    row[offset],
                    row[offset + 1],
                    row[offset + 2],
                    row[offset + 3],
                ]),
                _ => u32::from_le_bytes([row[offset], row[offset + 1], row[offset + 2], 0]),
            };
            let out = (y * width + x) * 4;
            rgba[out] = channel(pixel, visual.red_mask);
            rgba[out + 1] = channel(pixel, visual.green_mask);
            rgba[out + 2] = channel(pixel, visual.blue_mask);
            rgba[out + 3] = if depth == 32 {
                (pixel >> 24) as u8
            } else {
                0xff
            };
        }
    }
    Ok(rgba)
}

/// Bytes between rows for the server's ZPixmap layout.
fn row_stride(width: usize, bits_per_pixel: u8, scanline_pad: u8) -> usize {
    let line_bits = width.saturating_mul(usize::from(bits_per_pixel));
    line_bits
        .div_ceil(usize::from(scanline_pad.max(8)))
        .saturating_mul(usize::from(scanline_pad.max(8)))
        .div_ceil(8)
}

/// Extracts one channel mask into an 8-bit value.
fn channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).trailing_ones().min(32 - shift);
    let value = (pixel & mask) >> shift;
    match bits {
        0 => 0,
        bits if bits >= 8 => (value >> (bits - 8)) as u8,
        bits => {
            let max = (1u32 << bits) - 1;
            ((value * 255 + max / 2) / max) as u8
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visual() -> VisualInfo {
        VisualInfo {
            id: 0x21,
            depth: 24,
            class: 4,
            bits_per_rgb: 8,
            colormap_entries: 256,
            red_mask: 0x00ff_0000,
            green_mask: 0x0000_ff00,
            blue_mask: 0x0000_00ff,
        }
    }

    #[test]
    fn depth_24_bgrx_is_opaque_rgb() {
        // B, G, R, X for one red pixel and one green pixel.
        let data = [0x00, 0x00, 0xff, 0x00, 0x00, 0xff, 0x00, 0x00];
        let rgba = decode_zpixmap(&data, 2, 1, 24, &visual(), 32, 32).unwrap();
        assert_eq!(rgba, vec![255, 0, 0, 255, 0, 255, 0, 255]);
    }

    #[test]
    fn depth_24_packed_rows_uses_the_server_stride() {
        // Width 2, 24 bits per pixel, 32-bit scanline pad: [B,G,R][B,G,R][pad,pad].
        let data = [0x00, 0x00, 0xff, 0x00, 0xff, 0x00, 0xaa, 0xbb];
        let rgba = decode_zpixmap(&data, 2, 1, 24, &visual(), 24, 32).unwrap();
        assert_eq!(rgba, vec![255, 0, 0, 255, 0, 255, 0, 255]);
    }

    #[test]
    fn depth_32_keeps_the_alpha_byte() {
        let mut argb = visual();
        argb.depth = 32;
        let data = [0x00, 0x00, 0xff, 0x80];
        let rgba = decode_zpixmap(&data, 1, 1, 32, &argb, 32, 32).unwrap();
        assert_eq!(rgba, vec![255, 0, 0, 0x80]);
    }

    #[test]
    fn rejects_truncated_and_invalid_data() {
        let error = decode_zpixmap(&[0, 0, 0], 2, 2, 24, &visual(), 32, 32).unwrap_err();
        assert!(error.to_string().contains("GetImage returned"));
        let error = decode_zpixmap(&[0; 4], 1, 1, 24, &visual(), 16, 16).unwrap_err();
        assert!(error.to_string().contains("unsupported 16-bit"));
        let error = decode_zpixmap(&[], 0, 1, 24, &visual(), 32, 32).unwrap_err();
        assert!(error.to_string().contains("invalid image size"));
    }
}
