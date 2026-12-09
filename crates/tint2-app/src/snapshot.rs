//! `-s PATH` snapshot output, ported from C `panel.c::save_screenshot` and
//! `save_panel_screenshot`.
//!
//! Snapshot mode builds the panel unmapped and with fake transparency (see
//! `PanelRuntime`), so the temporary pixmap already contains the wallpaper
//! slice and the panel background. This module reads that pixmap with
//! `GetImage`, converts it to opaque RGBA and writes a PNG. Vertical panels
//! are transformed with C's exact `flip_horizontal` + `flip_diagonal`
//! sequence before encoding.

use std::path::Path;

use tint2_ui::panel::PanelRuntime;
use tint2_x11::X11;

/// Error type kept small: snapshot failures only need a message for `main`.
pub type SnapshotError = Box<dyn std::error::Error>;

/// Captures the panel's temporary pixmap and writes `path` as a PNG.
///
/// `path` is used verbatim; format inference is deliberately not used so an
/// extension-less path still produces a PNG. Any X11 or filesystem failure is
/// reported with the path that could not be written.
pub fn save(x11: &X11, panel: &PanelRuntime, path: &Path) -> Result<(), SnapshotError> {
    let width = panel.area[panel.panel_area].width.max(0);
    let height = panel.area[panel.panel_area].height.max(0);
    if width == 0 || height == 0 {
        return Err(io_error(format!(
            "snapshot panel has an empty {}x{} size",
            width, height
        )));
    }
    let pixmap = panel
        .temp_pixmap()
        .ok_or_else(|| io_error("snapshot panel has no temporary pixmap (render did not run)"))?;
    let (pixmap_width, pixmap_height) = panel.temp_pixmap_size();
    if (pixmap_width, pixmap_height) != (width, height) {
        return Err(io_error(format!(
            "snapshot pixmap is {}x{}, panel area is {}x{}",
            pixmap_width, pixmap_height, width, height
        )));
    }

    x11.sync()?;
    let mut rgba = tint2_x11::read_rgba_region(
        x11,
        pixmap,
        0,
        0,
        width.min(i32::from(u16::MAX)) as u16,
        height.min(i32::from(u16::MAX)) as u16,
        panel.depth,
        &panel.visual,
    )
    .map_err(|error| io_error(error.to_string()))?;
    let (out_width, out_height) = if panel.horizontal {
        (width, height)
    } else {
        rgba = rotate_vertical(&rgba, width, height);
        (height, width)
    };
    image::save_buffer_with_format(
        path,
        &rgba,
        out_width as u32,
        out_height as u32,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|error| {
        io_error(format!(
            "could not write snapshot {}: {error}",
            path.display()
        ))
    })
}

fn io_error(message: impl Into<String>) -> SnapshotError {
    Box::new(std::io::Error::other(message.into()))
}

/// C `save_panel_screenshot`'s vertical transform.
///
/// `flip_horizontal` maps `(x, y)` to `(width - 1 - x, y)`, then
/// `flip_diagonal` transposes, so the destination `(x, y)` of the
/// `height x width` image reads source `(width - 1 - y, x)`. The result is a
/// 90° counter-clockwise rotation in image coordinates, which is what C
/// writes for vertical panels (confirmed against a C golden).
pub(crate) fn rotate_vertical(rgba: &[u8], width: i32, height: i32) -> Vec<u8> {
    let width = width.max(0) as usize;
    let height = height.max(0) as usize;
    let mut out = vec![0u8; rgba.len()];
    for y in 0..width {
        for x in 0..height {
            let src = (x * width + (width - 1 - y)) * 4;
            let dst = (y * height + x) * 4;
            if let (Some(src), Some(dst)) = (rgba.get(src..src + 4), out.get_mut(dst..dst + 4)) {
                dst.copy_from_slice(src);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_transform_matches_c_flip_horizontal_then_diagonal() {
        // 2 wide, 3 tall. C flip_horizontal then flip_diagonal produces the
        // 3x2 rows [2,4,6], [1,3,5].
        let source: Vec<u8> = (1u8..=6)
            .flat_map(|value| [value, value, value, 0xff])
            .collect();
        let out = rotate_vertical(&source, 2, 3);
        let reds: Vec<u8> = out.chunks_exact(4).map(|pixel| pixel[0]).collect();
        assert_eq!(reds, vec![2, 4, 6, 1, 3, 5]);
    }
}
