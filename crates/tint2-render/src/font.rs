//! Pango font description wrapper for text measurement and drawing.
//!
//! The config model stores font families as raw Pango strings (`"sans 10"`);
//! this module turns them into [`pango::FontDescription`] values only when
//! needed and ports the point-size/bold variants the C defaults use.

use pango::FontDescription;

/// A raw Pango font string such as `"sans 10"` or `"Sans Bold 10"`.
///
/// Web-safe: unchanged from the config model, so the writer can round-trip it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontSpec {
    pub raw: String,
}

impl FontSpec {
    /// Wraps a raw Pango font string. The string is not validated; an invalid
    /// description falls back to Pango's default family/size when rendered.
    pub fn parse(raw: &str) -> FontSpec {
        FontSpec {
            raw: raw.to_owned(),
        }
    }

    /// The Pango description for this font.
    ///
    /// Parsed on demand like C `pango_font_description_from_string`; Pango
    /// copies it into the layout, so the temporary is safe to drop.
    pub fn description(&self) -> FontDescription {
        FontDescription::from_string(&self.raw)
    }

    /// Returns a font `points` larger (`points` negative shrinks) than this
    /// one, like C `pango_font_description_set_size(size + points *
    /// PANGO_SCALE)`.
    ///
    /// The family, style and weight are preserved; `"sans 10"` with `-1`
    /// becomes `"sans 9"`.
    pub fn with_size_delta(&self, points: i32) -> FontSpec {
        let mut description = self.description();
        let size = description.size() + points * pango::SCALE;
        description.set_size(size);
        FontSpec {
            raw: description.to_str().to_string(),
        }
    }

    /// Returns a bold version of `raw`, keeping its family and size.
    ///
    /// `"sans 10"` becomes `"sans Bold 10"`.
    pub fn bold(raw: &str) -> FontSpec {
        let mut description = FontDescription::from_string(raw);
        description.set_weight(pango::Weight::Bold);
        FontSpec {
            raw: description.to_str().to_string(),
        }
    }
}
