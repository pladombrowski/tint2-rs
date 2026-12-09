//! Xft-derived cairo font options for XCB draw contexts.
//!
//! C tint2 draws panel and tooltip text on cairo-xlib surfaces. cairo-xlib
//! reads its text options from the Xft defaults of the display, which Xft
//! builds from the `RESOURCE_MANAGER` root property. Measured on the frozen C
//! build (17.0.2), an Xlib surface reports antialias `GRAY`, hint style `FULL`,
//! hint metrics `ON` and subpixel order `DEFAULT`; cairo's image and XCB
//! surfaces report `DEFAULT`/`DEFAULT`/`DEFAULT`/`DEFAULT` instead. Because
//! this port draws on cairo-xcb surfaces, Pango would rasterize the same font
//! with a different hinting configuration unless the Xft options are applied
//! explicitly.
//!
//! The values are parsed exactly like cairo-xlib's
//! `_cairo_xlib_init_screen_font_options` (`cairo-xlib-screen.c`):
//!
//! * `Xft.antialias` and `Xft.hinting` go through `parse_boolean`: a leading
//!   `t`/`T`/`y`/`Y`/`1` is true, `f`/`F`/`n`/`N`/`0` is false, and a
//!   lowercase `o` followed by `n`/`N` or `f`/`F` is on/off. Anything else
//!   (including uppercase `O`) is unrecognized, the resource is ignored and
//!   Xft's `true` default remains.
//! * `Xft.hintstyle` and `Xft.rgba` go through `get_integer_default`:
//!   fontconfig's `FcNameConstant` runs first, then C `strtol(..., 0)`. With
//!   no usable value, hint style defaults to `FC_HINT_FULL` and RGBA to
//!   `FC_RGBA_UNKNOWN`. An integer outside the known hint range leaves cairo's
//!   `DEFAULT` hint style (for example `none` resolves to fontconfig's
//!   `FC_RGBA_NONE` 5, and `unknown` to `FC_RGBA_UNKNOWN` 0, which equals
//!   `FC_HINT_NONE`).
//! * `Xft.hinting` false forces [`HintStyle::None`] regardless of hintstyle.
//! * Hint metrics are always [`HintMetrics::On`], as cairo-xlib hardcodes.
//!
//! `Xft.lcdfilter` is not part of cairo's public font options and is ignored,
//! exactly like cairo-xlib's use of it (cairo stores a private LCD filter that
//! is not observable through `cairo_font_options_t`).
//!
//! Resource lookup follows `XGetDefault` for the observed cases: exact names
//! and `*`/loose forms match, an exact name beats a wildcard one, and the last
//! entry wins among equal specifications. Application- and class-qualified
//! spellings (`tint2.Xft.antialias`, `Xft.Antialias`) were verified not to
//! affect the frozen C binary and are ignored here.

use std::ffi::{CString, c_int};
use std::sync::{Mutex, PoisonError};

use cairo::{
    Antialias, Context, FontOptions as CairoFontOptions, HintMetrics, HintStyle, SubpixelOrder,
};

/// The cairo font options C gets from a cairo-xlib surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontOptions {
    /// `Xft.antialias` and `Xft.rgba`.
    pub antialias: Antialias,
    /// `Xft.hinting` and `Xft.hintstyle`.
    pub hint_style: HintStyle,
    /// Always [`HintMetrics::On`], like cairo-xlib.
    pub hint_metrics: HintMetrics,
    /// `Xft.rgba`.
    pub subpixel_order: SubpixelOrder,
}

impl Default for FontOptions {
    fn default() -> Self {
        Self::xft_defaults()
    }
}

impl FontOptions {
    /// Xft's defaults with no resources set: GRAY / FULL / ON / DEFAULT.
    pub const fn xft_defaults() -> Self {
        Self {
            antialias: Antialias::Gray,
            hint_style: HintStyle::Full,
            hint_metrics: HintMetrics::On,
            subpixel_order: SubpixelOrder::Default,
        }
    }

    /// Parses an X resource database (`RESOURCE_MANAGER` contents).
    ///
    /// Only the four Xft keys above are read. Entries are `name: value` lines;
    /// `*` is treated as the `.` component separator and surrounding
    /// whitespace is ignored. An exact resource spec beats a wildcard spec
    /// regardless of order; among equal specs the last one wins, like Xrm.
    /// Malformed lines and unknown keys are ignored.
    pub fn from_x_resources(resources: &str) -> Self {
        let mut antialias = ResourceValue::new();
        let mut hinting = ResourceValue::new();
        let mut hint_style = ResourceValue::new();
        let mut rgba = ResourceValue::new();

        for line in resources.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let loose = name.contains('*');
            let Some(name) = normalize_resource_name(name) else {
                continue;
            };
            let value = value.trim();
            match name.as_str() {
                "Xft.antialias" => antialias.set(value, loose),
                "Xft.hinting" => hinting.set(value, loose),
                "Xft.hintstyle" => hint_style.set(value, loose),
                "Xft.rgba" => rgba.set(value, loose),
                _ => {}
            }
        }

        let antialias = xft_bool(antialias.value).unwrap_or(true);
        let hinting = xft_bool(hinting.value).unwrap_or(true);
        let hint_style = xft_hint_style(hinting, hint_style.value);
        let subpixel_order = xft_subpixel_order(rgba.value);
        let antialias = if antialias {
            if subpixel_order == SubpixelOrder::Default {
                Antialias::Gray
            } else {
                Antialias::Subpixel
            }
        } else {
            Antialias::None
        };
        Self {
            antialias,
            hint_style,
            hint_metrics: HintMetrics::On,
            subpixel_order,
        }
    }

    /// Applies these options to `cr`'s text rendering.
    pub fn apply(&self, cr: &Context) {
        let Ok(mut options) = CairoFontOptions::new() else {
            return;
        };
        options.set_antialias(self.antialias);
        options.set_hint_style(self.hint_style);
        options.set_hint_metrics(self.hint_metrics);
        options.set_subpixel_order(self.subpixel_order);
        cr.set_font_options(&options);
    }

    /// Installs the startup Xft-derived options process-wide.
    ///
    /// Called once per session after reading `RESOURCE_MANAGER` and before any
    /// panel context draws text. A later call replaces the previous value.
    pub fn set_global(self) {
        *CONFIGURED.lock().unwrap_or_else(PoisonError::into_inner) = Some(self);
    }

    /// The configured startup options, or Xft's defaults when none were set.
    pub fn global() -> Self {
        (*CONFIGURED.lock().unwrap_or_else(PoisonError::into_inner)).unwrap_or_default()
    }
}

/// The process-wide options configured before the first panel was built.
static CONFIGURED: Mutex<Option<FontOptions>> = Mutex::new(None);

/// Applies [`FontOptions::global`] to `cr`, for XCB contexts that draw text.
///
/// Measurement contexts are deliberately excluded: Pango's logical extents are
/// identical with or without hinting (C measures on an Xlib surface, this port
/// on an image surface, and the measured sizes already match C exactly).
pub fn apply_global(cr: &Context) {
    FontOptions::global().apply(cr);
}

/// One resolved resource value for a key.
#[derive(Clone, Copy)]
struct ResourceValue<'a> {
    value: Option<&'a str>,
    /// The last matching spec used a wildcard component.
    loose: bool,
    seen: bool,
}

impl<'a> ResourceValue<'a> {
    const fn new() -> Self {
        Self {
            value: None,
            loose: false,
            seen: false,
        }
    }

    /// Records a candidate. An exact spec always beats a wildcard spec; among
    /// specs of the same specificity the later line replaces the earlier one.
    fn set(&mut self, value: &'a str, loose: bool) {
        if self.seen && !self.loose && loose {
            return;
        }
        self.value = Some(value);
        self.loose = loose;
        self.seen = true;
    }
}

/// Normalizes an X resource name for comparison.
///
/// Xrm treats `*` as a component separator, so `*Xft.antialias` and
/// `Xft*antialias` address the same resource as `Xft.antialias`.
fn normalize_resource_name(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let normalized = name.replace('*', ".");
    let normalized = normalized.strip_prefix('.').unwrap_or(&normalized);
    Some(normalized.to_owned())
}

/// cairo-xlib's `parse_boolean`.
///
/// Returns `None` for an unrecognized value so the caller can keep Xft's
/// default; uppercase `O` is deliberately not recognized, matching the frozen
/// cairo/Xft behavior.
fn xft_bool(value: Option<&str>) -> Option<bool> {
    let value = value?;
    let bytes = value.as_bytes();
    match bytes.first() {
        Some(b't' | b'T' | b'y' | b'Y' | b'1') => Some(true),
        Some(b'f' | b'F' | b'n' | b'N' | b'0') => Some(false),
        Some(b'o') => match bytes.get(1) {
            Some(b'n' | b'N') => Some(true),
            Some(b'f' | b'F') => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// cairo-xlib's `get_integer_default` for `Xft.hintstyle`, followed by its
/// hint-style switch.
fn xft_hint_style(hinting: bool, value: Option<&str>) -> HintStyle {
    if !hinting {
        return HintStyle::None;
    }
    let Some(value) = value else {
        return HintStyle::Full;
    };
    match xft_integer(value) {
        Some(0) => HintStyle::None,
        Some(1) => HintStyle::Slight,
        Some(2) => HintStyle::Medium,
        Some(3) => HintStyle::Full,
        // An unreadable value falls back to FC_HINT_FULL in cairo-xlib; a
        // readable integer outside the hint range keeps cairo's DEFAULT.
        None => HintStyle::Full,
        Some(_) => HintStyle::Default,
    }
}

/// cairo-xlib's `get_integer_default` for `Xft.rgba`, followed by its
/// subpixel-order switch.
fn xft_subpixel_order(value: Option<&str>) -> SubpixelOrder {
    let Some(value) = value else {
        return SubpixelOrder::Default;
    };
    match xft_integer(value) {
        Some(1) => SubpixelOrder::Rgb,
        Some(2) => SubpixelOrder::Bgr,
        Some(3) => SubpixelOrder::Vrgb,
        Some(4) => SubpixelOrder::Vbgr,
        // FC_RGBA_UNKNOWN (0), FC_RGBA_NONE (5) and everything unparseable
        // become cairo's DEFAULT order.
        _ => SubpixelOrder::Default,
    }
}

/// cairo-xlib's `get_integer_default`: fontconfig constant, then `strtol`.
fn xft_integer(value: &str) -> Option<i32> {
    fc_name_constant(value).or_else(|| c_strtol_base0(value))
}

// SAFETY: the declaration mirrors `<fontconfig/fontconfig.h>`:
// `FcNameConstant(const FcChar8 *string, int *result)` returns `FcBool`
// (an `int`), `FcChar8` is `unsigned char`, and the result is a C `int`.
// This is the same system fontconfig cairo and Xft use.
#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcNameConstant(string: *const u8, result: *mut c_int) -> c_int;
}

/// Fontconfig `FcNameConstant`: the first case-insensitive constant name.
///
/// The table is shared across fontconfig properties, which is why values such
/// as `unknown` (RGBA unknown = 0) or `none` (RGBA none = 5) also affect the
/// hint-style switch.
fn fc_name_constant(value: &str) -> Option<i32> {
    let value = CString::new(value).ok()?;
    let mut result: c_int = 0;
    // SAFETY: `value` is NUL-terminated and `result` points at a live int.
    let found = unsafe { FcNameConstant(value.as_ptr() as *const u8, &mut result) };
    (found != 0).then_some(result)
}

/// C `strtol(value, &end, 0)`, returning `Some` when at least one character
/// was consumed.
///
/// Base 0 accepts decimal, a leading `0` as octal and `0x`/`0X` as hex. The
/// intermediate is C `long` (64-bit here); the result is narrowed to `int`
/// like cairo-xlib's assignment.
fn c_strtol_base0(value: &str) -> Option<i32> {
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    let mut negative = false;
    match bytes.get(index) {
        Some(b'+') => index += 1,
        Some(b'-') => {
            negative = true;
            index += 1;
        }
        _ => {}
    }

    let mut radix = 10u32;
    let mut hex_prefix = false;
    if bytes.get(index) == Some(&b'0') {
        if matches!(bytes.get(index + 1), Some(b'x' | b'X')) {
            radix = 16;
            hex_prefix = true;
            index += 2;
        } else {
            radix = 8;
        }
    }

    let digits_start = index;
    let mut magnitude: i64 = 0;
    while let Some(&byte) = bytes.get(index) {
        let digit = match byte {
            b'0'..=b'9' => u32::from(byte - b'0'),
            b'a'..=b'f' => 10 + u32::from(byte - b'a'),
            b'A'..=b'F' => 10 + u32::from(byte - b'A'),
            _ => break,
        };
        if digit >= radix {
            break;
        }
        magnitude = magnitude
            .saturating_mul(i64::from(radix))
            .saturating_add(i64::from(digit));
        index += 1;
    }
    if index == digits_start && !hex_prefix {
        return None;
    }
    // `0x` with no hex digits still consumed the leading `0` in C.
    let signed = if negative { -magnitude } else { magnitude };
    Some(signed as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options_with(key: &str, value: &str) -> FontOptions {
        FontOptions::from_x_resources(&format!("{key}: {value}\n"))
    }

    #[test]
    fn defaults_match_cairo_xlib_without_resources() {
        assert_eq!(FontOptions::default(), FontOptions::xft_defaults());
        assert_eq!(
            FontOptions::from_x_resources(""),
            FontOptions::xft_defaults()
        );
        let options = FontOptions::default();
        assert_eq!(options.antialias, Antialias::Gray);
        assert_eq!(options.hint_style, HintStyle::Full);
        assert_eq!(options.hint_metrics, HintMetrics::On);
        assert_eq!(options.subpixel_order, SubpixelOrder::Default);
    }

    #[test]
    fn booleans_match_the_frozen_c_parser() {
        // Measured on :99 with the C fontopts probe.
        for value in ["t", "T", "y", "Y", "1", "true", "TRUE", "yes", "on", "oN"] {
            assert_eq!(xft_bool(Some(value)), Some(true), "{value}");
        }
        for value in [
            "f", "F", "n", "N", "0", "false", "FALSE", "no", "off", "oFf",
        ] {
            assert_eq!(xft_bool(Some(value)), Some(false), "{value}");
        }
        assert_eq!(xft_bool(None), None);

        // Uppercase `O` and every other unrecognized value are ignored: the
        // resource behaves as absent and Xft's default `true` remains.
        for value in ["OFF", "OfF", "enable", "2", "unknown", "", "o", "oX"] {
            assert_eq!(xft_bool(Some(value)), None, "{value}");
            assert_eq!(
                options_with("Xft.antialias", value).antialias,
                Antialias::Gray,
                "antialias {value}"
            );
            assert_eq!(
                options_with("Xft.hinting", value).hint_style,
                HintStyle::Full,
                "hinting {value}"
            );
        }
    }

    #[test]
    fn later_and_more_specific_resources_win_like_xrm() {
        // Last line wins; an unrecognized last value makes Xrm ignore the
        // resource entirely, so the default true remains.
        let options = FontOptions::from_x_resources("Xft.antialias: 0\nXft.antialias: unknown\n");
        assert_eq!(options.antialias, Antialias::Gray);
        let options = FontOptions::from_x_resources("Xft.antialias: unknown\nXft.antialias: 0\n");
        assert_eq!(options.antialias, Antialias::None);

        // Exact names beat `*` wildcards regardless of insertion order.
        for text in [
            "Xft.antialias: 1\n*Xft.antialias: 0\n",
            "*Xft.antialias: 0\nXft.antialias: 1\n",
        ] {
            assert_eq!(
                FontOptions::from_x_resources(text).antialias,
                Antialias::Gray,
                "{text:?}"
            );
        }
        // Wildcard-only spellings still match.
        for text in ["*Xft.antialias: 0\n", "Xft*antialias: 0\n"] {
            assert_eq!(
                FontOptions::from_x_resources(text).antialias,
                Antialias::None,
                "{text:?}"
            );
        }
    }

    #[test]
    fn hint_styles_match_the_frozen_c_matrix() {
        for (value, expected) in [
            ("hintnone", HintStyle::None),
            ("hintslight", HintStyle::Slight),
            ("hintmedium", HintStyle::Medium),
            ("hintfull", HintStyle::Full),
            ("HINTFULL", HintStyle::Full),
            ("HintFull", HintStyle::Full),
            ("unknown", HintStyle::None),
            ("hintfoo", HintStyle::Full),
            ("none", HintStyle::Default),
            ("medium", HintStyle::Default),
            ("slight", HintStyle::Full),
            ("xyz", HintStyle::Full),
            ("", HintStyle::Full),
        ] {
            let options = options_with("Xft.hintstyle", value);
            assert_eq!(options.hint_style, expected, "hintstyle {value:?}");
        }
        // `strtol` accepts numeric forms: 0..3 map onto the hint styles and
        // anything else keeps cairo's DEFAULT.
        for (value, expected) in [
            ("0", HintStyle::None),
            ("1", HintStyle::Slight),
            ("2", HintStyle::Medium),
            ("3", HintStyle::Full),
            ("4", HintStyle::Default),
            ("0x2", HintStyle::Medium),
        ] {
            assert_eq!(
                options_with("Xft.hintstyle", value).hint_style,
                expected,
                "hintstyle {value}"
            );
        }
        // Hinting off overrides any hint style.
        assert_eq!(
            FontOptions::from_x_resources("Xft.hinting: 0\nXft.hintstyle: hintslight\n").hint_style,
            HintStyle::None
        );
    }

    #[test]
    fn reads_rgba_and_maps_it_to_subpixel_antialias() {
        for (value, order) in [
            ("rgb", SubpixelOrder::Rgb),
            ("bgr", SubpixelOrder::Bgr),
            ("vrgb", SubpixelOrder::Vrgb),
            ("vbgr", SubpixelOrder::Vbgr),
            ("1", SubpixelOrder::Rgb),
            ("4", SubpixelOrder::Vbgr),
        ] {
            let options = options_with("Xft.rgba", value);
            assert_eq!(options.subpixel_order, order, "{value}");
            assert_eq!(options.antialias, Antialias::Subpixel, "{value}");
        }
        for value in ["none", "unknown", "0", "5", "xyz", ""] {
            let options = options_with("Xft.rgba", value);
            assert_eq!(options.subpixel_order, SubpixelOrder::Default, "{value}");
            assert_eq!(options.antialias, Antialias::Gray, "{value}");
        }
        // Fontconfig constants are shared: `hintfull` is RGBA VRGB (3).
        assert_eq!(
            options_with("Xft.rgba", "hintfull").subpixel_order,
            SubpixelOrder::Vrgb
        );
    }

    #[test]
    fn ignores_unrelated_class_and_application_entries() {
        let options = FontOptions::from_x_resources(
            "Xft.lcdfilter: lcddefault\nXterm*font: fixed\nnot a resource\n\
             Xft.antialias 0\nXft.Antialias: 0\ntint2.Xft.antialias: 0\n",
        );
        assert_eq!(options, FontOptions::xft_defaults());
    }

    #[test]
    fn applies_to_a_context() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 4, 4).unwrap();
        let cr = Context::new(&surface).unwrap();
        FontOptions::from_x_resources("Xft.antialias: 0\nXft.hintstyle: hintslight\n").apply(&cr);
        let readback = cr.font_options().unwrap();
        assert_eq!(readback.antialias(), Antialias::None);
        assert_eq!(readback.hint_style(), HintStyle::Slight);
        assert_eq!(readback.hint_metrics(), HintMetrics::On);
        assert_eq!(readback.subpixel_order(), SubpixelOrder::Default);
    }

    #[test]
    fn global_round_trips_and_applies() {
        let options = FontOptions::from_x_resources("Xft.hintstyle: hintslight\n");
        options.set_global();
        assert_eq!(FontOptions::global(), options);

        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 4, 4).unwrap();
        let cr = Context::new(&surface).unwrap();
        apply_global(&cr);
        assert_eq!(cr.font_options().unwrap().hint_style(), HintStyle::Slight);

        // This is the only test in the crate that mutates the global; restore
        // the default so the process is left in its startup state.
        FontOptions::default().set_global();
    }
}
