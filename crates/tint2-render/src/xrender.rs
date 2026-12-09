//! Image helpers for the XRender-based tray icon capture.
//!
//! The X requests themselves live in `tint2-x11::xrender`; this module stays
//! X11-free like the rest of `tint2-render` and covers the pixel work:
//! converting `GetImage` bytes into an [`IconImage`] and porting C
//! `create_heuristic_mask` without its red/green indexing bug
//! (`systraybar.c` reads byte `+1` for both green and red).

use crate::icon::IconImage;

/// Converts a depth-32 `GetImage` (`ZPixmap`) reply into straight RGBA.
///
/// The reply is a sequence of native-endian 32-bit words in `0xAARRGGBB`
/// order, which is what [`IconImage::from_argb`] consumes. Extra scanline
/// padding or a truncated reply is ignored as long as every `width * height`
/// word is present.
pub fn icon_from_get_image(data: &[u8], width: u32, height: u32) -> Option<IconImage> {
    let count = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    let bytes = count.checked_mul(4)?;
    if data.len() < bytes {
        return None;
    }
    let words = data[..bytes]
        .chunks_exact(4)
        .map(|chunk| u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect::<Vec<_>>();
    IconImage::from_argb(&words, width, height)
}

/// C `create_heuristic_mask`: the most frequent corner color becomes
/// transparent.
///
/// The four corners vote and ties keep the earlier candidate (top-left,
/// top-right, bottom-left), exactly like C. Every pixel whose RGB equals the
/// winning corner is made fully transparent; alpha is ignored. Unlike C, the
/// red channel is read from byte `+2`, so red is not replaced by green.
pub fn create_heuristic_mask(image: &mut IconImage) {
    let Some(mask) = heuristic_mask_color(image) else {
        return;
    };
    for pixel in image.pixels.chunks_exact_mut(4) {
        if pixel[0] == mask[0] && pixel[1] == mask[1] && pixel[2] == mask[2] {
            pixel[3] = 0;
        }
    }
}

/// Returns the RGB color C's corner vote selects for the heuristic mask.
fn heuristic_mask_color(image: &IconImage) -> Option<[u8; 3]> {
    let width = usize::try_from(image.width).ok()?;
    let height = usize::try_from(image.height).ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    let pixel = |index: usize| {
        let offset = index * 4;
        image
            .pixels
            .get(offset..offset + 4)
            .map(|pixel| [pixel[0], pixel[1], pixel[2]])
    };
    let corners = [
        pixel(0)?,
        pixel(width - 1)?,
        pixel((height - 1) * width)?,
        pixel(height * width - 1)?,
    ];

    let votes = |candidate: [u8; 3]| {
        corners
            .iter()
            .filter(|corner| **corner == candidate)
            .count()
    };
    let mut best = 0;
    let mut best_votes = votes(corners[0]);
    for (index, corner) in corners.iter().enumerate().skip(1) {
        let votes = votes(*corner);
        if votes > best_votes {
            best = index;
            best_votes = votes;
        }
    }
    Some(corners[best])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_image(width: i32, height: i32, pixels: &[[u8; 4]]) -> IconImage {
        IconImage {
            width,
            height,
            pixels: pixels.iter().flatten().copied().collect(),
        }
    }

    #[test]
    fn get_image_words_are_native_endian_argb() {
        let data = [
            0x80ff_0000u32.to_ne_bytes(), // half-transparent red
            0xff00_ff00u32.to_ne_bytes(), // opaque green
        ];
        let data = data.concat();
        let image = icon_from_get_image(&data, 2, 1).expect("ARGB image");
        assert_eq!(image.pixel(0, 0), (255, 0, 0, 128));
        assert_eq!(image.pixel(1, 0), (0, 255, 0, 255));
    }

    #[test]
    fn get_image_rejects_truncated_data() {
        assert!(icon_from_get_image(&[0; 7], 2, 1).is_none());
    }

    #[test]
    fn heuristic_mask_uses_the_most_common_corner_and_red_byte() {
        // Black corners, a red center and a stray green pixel.
        let black = [0, 0, 0, 255];
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let mut image = make_image(
            3,
            3,
            &[
                black, black, black, //
                black, red, green, //
                black, black, black,
            ],
        );
        create_heuristic_mask(&mut image);
        assert_eq!(image.pixel(0, 0).3, 0, "corner color becomes transparent");
        assert_eq!(image.pixel(1, 1), (255, 0, 0, 255), "red stays opaque");
        assert_eq!(image.pixel(2, 1), (0, 255, 0, 255), "green stays opaque");
    }

    #[test]
    fn heuristic_mask_red_corners_keep_green_interior() {
        // C's `create_heuristic_mask` reads the green byte for red; with red
        // corners it computes key (0,0,0), fails to mask the red background and
        // can also drop red foreground. This test pins the fixed RGB channels.
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let mut image = make_image(
            3,
            3,
            &[
                red, red, red, //
                red, green, red, //
                red, red, red,
            ],
        );
        create_heuristic_mask(&mut image);
        assert_eq!(image.pixel(0, 0), (255, 0, 0, 0), "red corner transparent");
        assert_eq!(image.pixel(2, 2), (255, 0, 0, 0), "red corner transparent");
        assert_eq!(
            image.pixel(1, 1),
            (0, 255, 0, 255),
            "green interior survives"
        );
    }

    #[test]
    fn heuristic_mask_tie_keeps_the_first_corner() {
        let red = [255, 0, 0, 255];
        let black = [0, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        let green = [0, 255, 0, 255];
        let mut image = make_image(
            2,
            2,
            &[
                red, black, //
                blue, green,
            ],
        );
        create_heuristic_mask(&mut image);
        // All four corners differ; the top-left red wins the tie.
        assert_eq!(image.pixel(0, 0).3, 0);
        assert_eq!(image.pixel(0, 1), (0, 0, 255, 255));
    }
}
