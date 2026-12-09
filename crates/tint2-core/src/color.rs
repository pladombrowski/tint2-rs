//! tint2 color parsing and tint/ASB math.
//!
//! Ports `hex_to_rgb`, `get_color`, `adjust_asb`, `adjust_color` and
//! `tint_color_channel`. The C integer truncation and HSV rounding are
//! preserved because they affect rendered pixels; no generic color crate is
//! used.

use crate::value::c_atoi;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    /// Channel values in `[0, 1]`, with 0 meaning no intensity.
    pub rgb: [f64; 3],
    /// Opacity in `[0, 1]`, with 0 meaning fully transparent.
    pub alpha: f64,
}

impl Color {
    pub const TRANSPARENT: Color = Color {
        rgb: [0.0; 3],
        alpha: 0.0,
    };

    /// An opaque color from 8-bit channels.
    pub fn rgb8(r: u8, g: u8, b: u8) -> Self {
        Color {
            rgb: [
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0,
            ],
            alpha: 1.0,
        }
    }

    pub fn with_alpha(mut self, alpha: f64) -> Self {
        self.alpha = alpha;
        self
    }

    /// Parses `#rgb`, `#rrggbb` or `#rrrrggggbbbb` exactly like C `hex_to_rgb`.
    ///
    /// `#rgb` is *not* expanded: each nibble becomes a channel value of 0-15.
    /// Invalid strings yield black.
    pub fn parse_rgb(s: &str) -> Self {
        let (r, g, b) = hex_to_rgb(s);
        Color {
            rgb: [
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0,
            ],
            alpha: 1.0,
        }
    }

    /// Parses a color plus optional alpha percentage (default 50%).
    ///
    /// Alpha values are not clamped, matching the C config parser.
    pub fn parse_spec(rgb: &str, alpha_percent: Option<&str>) -> Self {
        let alpha = match alpha_percent {
            Some(percent) => f64::from(c_atoi(percent)) / 100.0,
            None => 0.5,
        };
        Self::parse_rgb(rgb).with_alpha(alpha)
    }

    /// Blends `content` into `self` with gamma 2.2 per channel.
    pub fn tint(self, content: &Color, weight: f64) -> Color {
        Color {
            rgb: [
                tint_channel(self.rgb[0], content.rgb[0], weight),
                tint_channel(self.rgb[1], content.rgb[1], weight),
                tint_channel(self.rgb[2], content.rgb[2], weight),
            ],
            alpha: self.alpha,
        }
    }

    /// Applies alpha/saturation/brightness adjustments like C `adjust_color`.
    ///
    /// The color is quantized to an 8-bit ARGB pixel, adjusted with the C
    /// float/integer math, then converted back. Fully transparent pixels and
    /// the `alpha == 100, saturation == 0, brightness == 0` no-op are left
    /// untouched.
    pub fn adjust_asb(self, alpha: i32, saturation: i32, brightness: i32) -> Color {
        if alpha == 100 && saturation == 0 && brightness == 0 {
            return self;
        }

        let adjusted = adjust_argb(
            pack_argb(self),
            (f64::from(alpha) / 100.0) as f32,
            (f64::from(saturation) / 100.0) as f32,
            (f64::from(brightness) / 100.0) as f32,
        );
        unpack_argb(adjusted)
    }

    /// The channels rounded and clamped to 8-bit values.
    pub fn rgb8_tuple(self) -> (u8, u8, u8) {
        (
            channel_to_u8(self.rgb[0]),
            channel_to_u8(self.rgb[1]),
            channel_to_u8(self.rgb[2]),
        )
    }

    /// Raw `(r, g, b, a)` components for `cairo_set_source_rgba`.
    pub fn to_cairo(self) -> (f64, f64, f64, f64) {
        (self.rgb[0], self.rgb[1], self.rgb[2], self.alpha)
    }
}

impl Default for Color {
    /// C zero-initialized colors are fully transparent.
    fn default() -> Self {
        Self::TRANSPARENT
    }
}

fn hex_value(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

fn hex_to_rgb(s: &str) -> (u8, u8, u8) {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'#') {
        return (0, 0, 0);
    }

    let nibble = |index: usize| bytes.get(index).copied().map_or(0, hex_value);
    let pair = |index: usize| nibble(index) * 16 + nibble(index + 1);

    match bytes.len() {
        4 => (nibble(1), nibble(2), nibble(3)),
        7 => (pair(1), pair(3), pair(5)),
        13 => (pair(1), pair(5), pair(9)),
        _ => (0, 0, 0),
    }
}

/// C double-to-`DATA32` truncation followed by `& 0xff`.
///
/// Divergence: C converts a negative double to unsigned (undefined behavior,
/// observed as wrapping); Rust's `as u32` saturates, so negative alpha or
/// channel inputs quantize to 0 instead.
fn quantize_u8(value: f64) -> u32 {
    ((value * 255.0) as u32) & 0xff
}

fn pack_argb(color: Color) -> u32 {
    (quantize_u8(color.alpha) << 24)
        | (quantize_u8(color.rgb[0]) << 16)
        | (quantize_u8(color.rgb[1]) << 8)
        | quantize_u8(color.rgb[2])
}

fn unpack_argb(argb: u32) -> Color {
    Color {
        rgb: [
            f64::from((argb >> 16) & 0xff) / 255.0,
            f64::from((argb >> 8) & 0xff) / 255.0,
            f64::from(argb & 0xff) / 255.0,
        ],
        alpha: f64::from((argb >> 24) & 0xff) / 255.0,
    }
}

fn round_channel(value: f32) -> i32 {
    (value * 255.0 + 0.5) as i32
}

fn adjust_argb(
    argb: u32,
    alpha_adjust: f32,
    saturation_adjust: f32,
    brightness_adjust: f32,
) -> u32 {
    let mut a = ((argb >> 24) & 0xff) as i32;
    if a == 0 {
        return argb;
    }

    let mut r = ((argb >> 16) & 0xff) as i32;
    let mut g = ((argb >> 8) & 0xff) as i32;
    let mut b = (argb & 0xff) as i32;

    // RGB -> HSV, in f32 like the C code.
    let cmax = r.max(g).max(b);
    let cmin = r.min(g).min(b);
    let delta = cmax - cmin;
    let brightness = cmax as f32 / 255.0;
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

    saturation = (saturation + saturation_adjust).clamp(0.0, 1.0);
    a = ((a as f32 * alpha_adjust) as i32).clamp(0, 255);

    // HSV -> RGB with C's `+ 0.5` rounding.
    if saturation == 0.0 {
        let value = round_channel(brightness);
        r = value;
        g = value;
        b = value;
    } else {
        let h2 = (hue - (hue as i32) as f32) * 6.0;
        let f = h2 - (h2 as i32) as f32;
        let p = brightness * (1.0 - saturation);
        let q = brightness * (1.0 - saturation * f);
        let t = brightness * (1.0 - saturation * (1.0 - f));

        match h2 as i32 {
            0 => {
                r = round_channel(brightness);
                g = round_channel(t);
                b = round_channel(p);
            }
            1 => {
                r = round_channel(q);
                g = round_channel(brightness);
                b = round_channel(p);
            }
            2 => {
                r = round_channel(p);
                g = round_channel(brightness);
                b = round_channel(t);
            }
            3 => {
                r = round_channel(p);
                g = round_channel(q);
                b = round_channel(brightness);
            }
            4 => {
                r = round_channel(t);
                g = round_channel(p);
                b = round_channel(brightness);
            }
            5 => {
                r = round_channel(brightness);
                g = round_channel(p);
                b = round_channel(q);
            }
            _ => {}
        }
    }

    let offset = brightness_adjust * 255.0;
    r = (r as f32 + offset) as i32;
    g = (g as f32 + offset) as i32;
    b = (b as f32 + offset) as i32;

    r = r.clamp(0, 255);
    g = g.clamp(0, 255);
    b = b.clamp(0, 255);

    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// C `tint_color_channel`: gamma-2.2 blend between two channels.
fn tint_channel(a: f64, b: f64, weight: f64) -> f64 {
    if weight == 0.0 {
        return a;
    }
    ((1.0 - weight) * a.powf(2.2) + weight * b.powf(2.2)).sqrt()
}

fn channel_to_u8(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_c_tint2_hex_forms() {
        // C does not expand short hex: each nibble becomes a 0-15 channel value.
        assert_eq!(Color::parse_rgb("#abc"), Color::rgb8(0x0a, 0x0b, 0x0c));
        assert_eq!(Color::parse_rgb("#112233"), Color::rgb8(0x11, 0x22, 0x33));
        assert_eq!(
            Color::parse_rgb("#112233445566"),
            Color::rgb8(0x11, 0x33, 0x55)
        );
        assert_eq!(
            Color::parse_rgb("#12XX34YY56ZZ"),
            Color::rgb8(0x12, 0x34, 0x56)
        );
        assert_eq!(Color::parse_rgb("#AABBCC"), Color::rgb8(0xaa, 0xbb, 0xcc));
        assert_eq!(Color::parse_rgb("bogus"), Color::rgb8(0, 0, 0));
        assert_eq!(Color::parse_rgb(""), Color::rgb8(0, 0, 0));
        assert_eq!(Color::parse_rgb("#12"), Color::rgb8(0, 0, 0));
        assert_eq!(Color::parse_rgb("#GGGGGG"), Color::rgb8(0, 0, 0));
        assert_eq!(Color::parse_rgb("#1122334"), Color::rgb8(0, 0, 0));
    }

    #[test]
    fn alpha_defaults_to_half_for_specs() {
        let c = Color::parse_spec("#112233", None);
        assert!((c.alpha - 0.5).abs() < 1e-12);
        assert_eq!(c.rgb, Color::rgb8(0x11, 0x22, 0x33).rgb);

        let c = Color::parse_spec("#112233", Some("40"));
        assert!((c.alpha - 0.40).abs() < 1e-12);

        let c = Color::parse_spec("#112233", Some(""));
        assert!((c.alpha - 0.0).abs() < 1e-12);

        // C does not clamp alpha percentages.
        let c = Color::parse_spec("#112233", Some("150"));
        assert!((c.alpha - 1.5).abs() < 1e-12);
    }

    #[test]
    fn tint_uses_gamma_22() {
        let a = Color::rgb8(0, 0, 0).with_alpha(0.25);
        let b = Color::rgb8(255, 255, 255);
        let t = a.tint(&b, 0.5);
        assert!((t.rgb[0] - 0.5f64.sqrt()).abs() < 1e-12);
        assert!((t.rgb[1] - 0.5f64.sqrt()).abs() < 1e-12);
        assert!((t.rgb[2] - 0.5f64.sqrt()).abs() < 1e-12);
        assert_eq!(t.alpha, 0.25);
        assert_eq!(a.tint(&b, 0.0), a);
        assert_eq!(a.tint(&b, 1.0).rgb, b.rgb);
    }

    #[test]
    fn asb_matches_c_reference() {
        // Reference values generated by the C adjust_asb() on a 0x808080ff pixel.
        let c = Color::rgb8(0x80, 0x80, 0x80)
            .with_alpha(1.0)
            .adjust_asb(100, 0, 10);
        assert_eq!(c.rgb8_tuple(), (0x99, 0x99, 0x99));
        assert_eq!(c.to_cairo().3, 1.0);
    }

    #[test]
    fn asb_matches_c_oracle_table() {
        // (hex, (alpha, saturation, brightness), expected quantized rgb, expected alpha byte)
        type AsbCase = (&'static str, (i32, i32, i32), (u8, u8, u8), u8);
        let cases: &[AsbCase] = &[
            ("#808080", (100, 10, 0), (0x80, 0x73, 0x73), 0x7f),
            ("#808080", (100, 0, -10), (0x66, 0x66, 0x66), 0x7f),
            ("#3366cc", (100, 25, 5), (0x0c, 0x50, 0xd8), 0x7f),
            ("#3366cc", (50, -25, -5), (0x59, 0x7b, 0xbf), 0x3f),
            ("#ff0000", (100, -50, 0), (0xff, 0x80, 0x80), 0x7f),
            ("#00ff00", (100, 0, 20), (0x33, 0xff, 0x33), 0x7f),
            ("#0000ff", (100, 100, 0), (0x00, 0x00, 0xff), 0x7f),
            ("#112233", (80, 0, 0), (0x11, 0x22, 0x33), 0x65),
            ("#000000", (100, 0, 10), (0x19, 0x19, 0x19), 0x7f),
            ("#ffffff", (100, 0, -10), (0xe5, 0xe5, 0xe5), 0x7f),
            ("#7f7f7f", (33, 0, 0), (0x7f, 0x7f, 0x7f), 0x29),
        ];

        for &(hex, (alpha, saturation, brightness), rgb, alpha_byte) in cases {
            let c = Color::parse_rgb(hex)
                .with_alpha(0.5)
                .adjust_asb(alpha, saturation, brightness);
            assert_eq!(
                c.rgb8_tuple(),
                rgb,
                "{hex} with asb ({alpha}, {saturation}, {brightness})"
            );
            assert_eq!(
                (c.alpha * 255.0).round() as u8,
                alpha_byte,
                "{hex} alpha with asb ({alpha}, {saturation}, {brightness})"
            );
        }
    }

    #[test]
    fn asb_no_op_and_transparent_pixels() {
        let c = Color {
            rgb: [0.3, 0.6, 0.9],
            alpha: 0.7,
        };
        assert_eq!(c.adjust_asb(100, 0, 0), c);

        assert_eq!(
            Color::TRANSPARENT.adjust_asb(100, 0, 10),
            Color::TRANSPARENT
        );
        let invisible_red = Color::rgb8(255, 0, 0).with_alpha(0.0);
        assert_eq!(invisible_red.adjust_asb(50, 100, 100), invisible_red);
    }

    #[test]
    fn rgb8_tuple_clamps_and_rounds() {
        assert_eq!(Color::rgb8(255, 0, 128).rgb8_tuple(), (255, 0, 128));
        assert_eq!(
            Color {
                rgb: [-0.5, 0.5, 1.5],
                alpha: 1.0
            }
            .rgb8_tuple(),
            (0, 128, 255)
        );
        assert_eq!(Color::TRANSPARENT.rgb8_tuple(), (0, 0, 0));
    }

    #[test]
    fn to_cairo_returns_raw_channels() {
        let c = Color::rgb8(1, 2, 3).with_alpha(0.25);
        assert_eq!(c.to_cairo(), (1.0 / 255.0, 2.0 / 255.0, 3.0 / 255.0, 0.25));
        assert_eq!(Color::TRANSPARENT.to_cairo(), (0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn default_is_transparent() {
        assert_eq!(Color::default(), Color::TRANSPARENT);
        assert_eq!(Color::default().to_cairo(), (0.0, 0.0, 0.0, 0.0));
        assert_eq!(Color::default().rgb8_tuple(), (0, 0, 0));
    }
}
