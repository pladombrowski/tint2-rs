//! X11 XPM reader for icon images.
//!
//! tint2 delegates XPM decoding to imlib; this module implements the XPM3
//! C-array form that icon themes actually ship (the plain-text `! XPM2` form
//! is not supported): the `/* XPM */` marker, an optional
//! `static char *name[] = { ... };` declaration, an optional hotspot line,
//! `c`/`m`/`g`/`g4`/`s` color keys, `None`, named X11 colors and
//! `#RGB`/`#RRGGBB`/`#RRRRGGGGBBBB` hex colors.
//!
//! Declared divergence: imlib2 1.12.7 does not fail on unknown or invalid
//! color names; it loads the image and renders those pixels as opaque black.
//! This module makes them fully transparent instead, as the task requires.
//! The pixel buffer is straight (non-premultiplied) RGBA8, matching
//! [`crate::icon`].

use crate::icon::{MAX_ICON_PIXELS, MAX_ICON_SIDE};

/// A decoded XPM image in straight RGBA8.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XpmImage {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, row-major RGBA.
    pub pixels: Vec<u8>,
}

/// Hard sanity limit on each side so malformed headers cannot force huge
/// allocations. Same side limit as [`MAX_ICON_SIDE`].
const MAX_DIMENSION: u32 = MAX_ICON_SIDE as u32;
/// Largest accepted color count.
const MAX_COLORS: usize = 65_536;
/// Largest accepted bytes per pixel code.
const MAX_CPP: usize = 8;

/// True when the dimensions and pixel product fit the shared icon budget.
///
/// Zero dimensions and products above [`MAX_ICON_PIXELS`] are rejected; the
/// product uses checked multiplication.
fn image_within_budget(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_DIMENSION
        && height <= MAX_DIMENSION
        && u64::from(width)
            .checked_mul(u64::from(height))
            .is_some_and(|pixels| pixels <= MAX_ICON_PIXELS)
}

/// Why an XPM header was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeaderError {
    /// Zero or over-budget dimensions, including the pixel product.
    Dimensions,
    /// Zero or too many color lines.
    Colors,
    /// Zero or too many bytes per pixel code.
    Cpp,
}

/// Validates the XPM header fields before any color or row parsing.
fn validate_xpm_header(
    width: u32,
    height: u32,
    ncolors: usize,
    cpp: usize,
) -> Result<(), HeaderError> {
    if !image_within_budget(width, height) {
        return Err(HeaderError::Dimensions);
    }
    if ncolors == 0 || ncolors > MAX_COLORS {
        return Err(HeaderError::Colors);
    }
    if cpp == 0 || cpp > MAX_CPP {
        return Err(HeaderError::Cpp);
    }
    Ok(())
}

/// Parses an XPM image.
///
/// Returns `None` for empty input, malformed headers or color lines, rows
/// shorter than `width * chars_per_pixel`, unknown pixel codes, zero-sized
/// images and images beyond the size limits.
pub fn parse_xpm(text: &str) -> Option<XpmImage> {
    let strings = c_string_literals(text);
    if strings.len() < 2 {
        return None;
    }

    let header: Vec<&str> = strings[0].split_whitespace().collect();
    if header.len() < 4 {
        return None;
    }
    let width: u32 = header[0].parse().ok()?;
    let height: u32 = header[1].parse().ok()?;
    let ncolors: usize = header[2].parse().ok()?;
    let cpp: usize = header[3].parse().ok()?;
    validate_xpm_header(width, height, ncolors, cpp).ok()?;

    let mut color_start = 1;
    if strings.len() > 1 && is_hotspot_line(&strings[1]) {
        color_start += 1;
    }
    let rows_start = color_start + ncolors;
    let rows_end = rows_start + height as usize;
    if strings.len() < rows_end {
        return None;
    }

    let colors = parse_color_lines(&strings[color_start..rows_start], cpp)?;

    let capacity = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))?;
    let mut pixels = Vec::with_capacity(capacity);
    for row in &strings[rows_start..rows_end] {
        let row = row.as_bytes();
        if row.len() < width as usize * cpp {
            return None;
        }
        for x in 0..width as usize {
            let start = x * cpp;
            let rgba = colors.get(&row[start..start + cpp])?;
            pixels.extend_from_slice(rgba);
        }
    }

    Some(XpmImage {
        width,
        height,
        pixels,
    })
}

/// Extracts the C string literals of an XPM array in order, resolving the
/// common C escapes.
///
/// Starts at the array initializer when one is present, skips `/* ... */` and
/// `//` comments, and merges adjacent literals (`"ab" "cd"` -> `"abcd"`) that
/// are not separated by a comma or semicolon.
fn c_string_literals(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut strings: Vec<String> = Vec::new();
    let mut merge_next = false;
    let mut i = find_array_start(bytes);

    while i < bytes.len() {
        match bytes[i] {
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i = skip_block_comment(bytes, i + 2);
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                i = skip_line_comment(bytes, i + 2);
            }
            b'"' => {
                let mut literal = String::new();
                i += 1;
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' if i + 1 < bytes.len() => {
                            literal.push(match bytes[i + 1] {
                                b'n' => '\n',
                                b't' => '\t',
                                b'r' => '\r',
                                b'0' => '\0',
                                other => other as char,
                            });
                            i += 2;
                        }
                        b'"' => {
                            i += 1;
                            break;
                        }
                        other => {
                            literal.push(other as char);
                            i += 1;
                        }
                    }
                }
                if merge_next {
                    if let Some(last) = strings.last_mut() {
                        last.push_str(&literal);
                    } else {
                        strings.push(literal);
                    }
                } else {
                    strings.push(literal);
                }
                merge_next = true;
            }
            b',' | b';' => {
                merge_next = false;
                i += 1;
            }
            byte if byte.is_ascii_whitespace() => {
                i += 1;
            }
            _ => {
                merge_next = false;
                i += 1;
            }
        }
    }

    strings
}

/// Returns the byte after the first `{` outside comments and strings, or 0
/// when the text has no array initializer.
fn find_array_start(bytes: &[u8]) -> usize {
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i = skip_block_comment(bytes, i + 2);
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                i = skip_line_comment(bytes, i + 2);
            }
            b'"' => i = skip_string(bytes, i + 1),
            b'{' => return i + 1,
            _ => i += 1,
        }
    }
    0
}

/// Skips a block comment that starts after `/*` and returns the index after
/// its closing `*/` (or the end of input).
fn skip_block_comment(bytes: &[u8], mut i: usize) -> usize {
    while i + 1 < bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            return i + 2;
        }
        i += 1;
    }
    bytes.len()
}

/// Skips a `//` comment and returns the index of the newline or end of input.
fn skip_line_comment(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

/// Skips a string literal that starts after its opening quote.
fn skip_string(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// True for the optional `"w h xhot yhot"` hotspot line that follows the
/// header.
fn is_hotspot_line(line: &str) -> bool {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    tokens.len() == 4 && tokens.iter().all(|token| token.parse::<u32>().is_ok())
}

/// Builds the code -> RGBA table from the color lines.
fn parse_color_lines(
    lines: &[String],
    cpp: usize,
) -> Option<std::collections::HashMap<Vec<u8>, [u8; 4]>> {
    let mut colors = std::collections::HashMap::with_capacity(lines.len());
    for line in lines {
        let (code, rgba) = parse_color_line(line, cpp)?;
        colors.insert(code, rgba);
    }
    Some(colors)
}

/// Parses one color line: `<code> [key value]...`.
///
/// The visual key `c` wins when several keys are present, then the grayscale
/// keys, then monochrome and symbolic names. Lines without a recognized key
/// or value are malformed.
fn parse_color_line(line: &str, cpp: usize) -> Option<(Vec<u8>, [u8; 4])> {
    let code = line.as_bytes().get(..cpp)?.to_vec();
    let rest = line.get(cpp..)?;
    let tokens: Vec<&str> = rest.split_whitespace().collect();

    let mut visual = None;
    let mut grayscale = None;
    let mut grayscale4 = None;
    let mut monochrome = None;
    let mut symbolic = None;
    for pair in tokens.chunks_exact(2) {
        match pair[0] {
            "c" => visual = Some(pair[1]),
            "g" => grayscale = Some(pair[1]),
            "g4" => grayscale4 = Some(pair[1]),
            "m" => monochrome = Some(pair[1]),
            "s" => symbolic = Some(pair[1]),
            _ => {}
        }
    }

    let value = visual
        .or(grayscale4)
        .or(grayscale)
        .or(monochrome)
        .or(symbolic)?;
    Some((code, parse_color(value)))
}

/// Parses a color value token; unknown or invalid values are transparent.
fn parse_color(token: &str) -> [u8; 4] {
    if token.eq_ignore_ascii_case("none") || token.eq_ignore_ascii_case("transparent") {
        return [0, 0, 0, 0];
    }
    if token.starts_with('#') {
        return hex_color(token).unwrap_or([0, 0, 0, 0]);
    }
    named_color(token).unwrap_or([0, 0, 0, 0])
}

/// `#RGB`, `#RRGGBB` and `#RRRRGGGGBBBB`.
///
/// `#RGB` duplicates each nibble; the 12-digit form follows the C reader and
/// uses the high byte of each 16-bit channel (first two nibbles).
fn hex_color(token: &str) -> Option<[u8; 4]> {
    let digits = token.strip_prefix('#')?;
    let nibble = |index: usize| -> Option<u8> {
        let byte = *digits.as_bytes().get(index)?;
        (byte as char).to_digit(16).map(|value| value as u8)
    };
    let pair = |index: usize| -> Option<u8> { Some(nibble(index)? * 16 + nibble(index + 1)?) };

    let (r, g, b) = match digits.len() {
        3 => (nibble(0)? * 17, nibble(1)? * 17, nibble(2)? * 17),
        6 => (pair(0)?, pair(2)?, pair(4)?),
        12 => (pair(0)?, pair(4)?, pair(8)?),
        _ => return None,
    };
    Some([r, g, b, 255])
}

/// Builtin X11 color names (values from X11 `rgb.txt`), plus the common CSS
/// aliases `lime`, `aqua` and `fuchsia` for the same colors.
///
/// Only the common names are listed; anything else is transparent per the
/// module-level divergence note (imlib2 1.12.7 would use opaque black).
fn named_color(name: &str) -> Option<[u8; 4]> {
    let rgb = match name.to_ascii_lowercase().as_str() {
        "black" => [0, 0, 0],
        "white" => [255, 255, 255],
        "red" => [255, 0, 0],
        "green" | "lime" => [0, 255, 0],
        "blue" => [0, 0, 255],
        "gray" | "grey" => [190, 190, 190],
        "darkgray" | "darkgrey" => [169, 169, 169],
        "lightgray" | "lightgrey" => [211, 211, 211],
        "yellow" => [255, 255, 0],
        "cyan" | "aqua" => [0, 255, 255],
        "magenta" | "fuchsia" => [255, 0, 255],
        "orange" => [255, 165, 0],
        "purple" => [160, 32, 240],
        "violet" => [238, 130, 238],
        "indigo" => [75, 0, 130],
        "navy" => [0, 0, 128],
        "teal" => [0, 128, 128],
        "olive" => [128, 128, 0],
        "maroon" => [176, 48, 96],
        "silver" => [192, 192, 192],
        "gold" => [255, 215, 0],
        "brown" => [165, 42, 42],
        "pink" => [255, 192, 203],
        "coral" => [255, 127, 80],
        "salmon" => [250, 128, 114],
        "turquoise" => [64, 224, 208],
        "wheat" => [245, 222, 179],
        "skyblue" => [135, 206, 235],
        "steelblue" => [70, 130, 180],
        "khaki" => [240, 230, 140],
        "beige" => [245, 245, 220],
        "tan" => [210, 180, 140],
        "crimson" => [220, 20, 60],
        "darkblue" => [0, 0, 139],
        "darkgreen" => [0, 100, 0],
        "darkred" => [139, 0, 0],
        "deepskyblue" => [0, 191, 255],
        "dodgerblue" => [30, 144, 255],
        "forestgreen" => [34, 139, 34],
        "lightblue" => [173, 216, 230],
        "lightgreen" => [144, 238, 144],
        "royalblue" => [65, 105, 225],
        "seagreen" => [46, 139, 87],
        "tomato" => [255, 99, 71],
        _ => return None,
    };
    Some([rgb[0], rgb[1], rgb[2], 255])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_validation_boundaries() {
        assert_eq!(validate_xpm_header(1, 1, 1, 1), Ok(()));

        // 8192 * 2048 is exactly MAX_ICON_PIXELS; one more row exceeds it.
        assert_eq!(
            validate_xpm_header(MAX_DIMENSION, MAX_DIMENSION / 4, 1, 1),
            Ok(())
        );
        assert_eq!(
            validate_xpm_header(MAX_DIMENSION, MAX_DIMENSION / 4 + 1, 1, 1),
            Err(HeaderError::Dimensions)
        );
        assert_eq!(
            validate_xpm_header(MAX_DIMENSION + 1, 1, 1, 1),
            Err(HeaderError::Dimensions)
        );
        assert_eq!(
            validate_xpm_header(1, MAX_DIMENSION + 1, 1, 1),
            Err(HeaderError::Dimensions)
        );
        assert_eq!(
            validate_xpm_header(0, 1, 1, 1),
            Err(HeaderError::Dimensions)
        );
        assert_eq!(
            validate_xpm_header(1, 0, 1, 1),
            Err(HeaderError::Dimensions)
        );

        // Directly lock the color guards so removing either fails here.
        assert_eq!(validate_xpm_header(1, 1, 0, 1), Err(HeaderError::Colors));
        assert_eq!(validate_xpm_header(1, 1, MAX_COLORS, 1), Ok(()));
        assert_eq!(
            validate_xpm_header(1, 1, MAX_COLORS + 1, 1),
            Err(HeaderError::Colors)
        );

        assert_eq!(validate_xpm_header(1, 1, 1, 0), Err(HeaderError::Cpp));
        assert_eq!(validate_xpm_header(1, 1, 1, MAX_CPP), Ok(()));
        assert_eq!(
            validate_xpm_header(1, 1, 1, MAX_CPP + 1),
            Err(HeaderError::Cpp)
        );
    }
}
