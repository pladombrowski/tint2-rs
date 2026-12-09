//! Build-time assets embedded from the public `assets/` tree, copied unchanged
//! from tint2 17.0.2.
//!
//! `assets/themes/tint2rc` is the exact file C embeds as `themes_tint2rc`; it
//! is written to the user config path when neither the user nor a system config
//! exists. `assets/default_icon.png` is the 48x48 fallback task icon; the
//! generated C array (`tint2-ui::widget::default_icon`) remains the last-resort
//! fallback when no `$XDG_DATA_DIRS/tint2/default_icon.png` can be decoded.

use std::sync::LazyLock;

use tint2_render::IconImage;

/// Embedded C `themes_tint2rc` (`assets/themes/tint2rc`).
pub const DEFAULT_CONFIG: &str = include_str!("../../../assets/themes/tint2rc");

/// Embedded `assets/default_icon.png`, 48x48.
pub const DEFAULT_ICON_PNG: &[u8] = include_bytes!("../../../assets/default_icon.png");

static DEFAULT_ICON: LazyLock<IconImage> = LazyLock::new(|| {
    IconImage::from_encoded(DEFAULT_ICON_PNG).expect("embedded default_icon.png decodes")
});

/// The embedded default task icon, decoded once.
pub fn default_icon() -> IconImage {
    DEFAULT_ICON.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_config_is_the_default_theme() {
        assert!(DEFAULT_CONFIG.contains("panel_items = LTSC"));
        assert!(DEFAULT_CONFIG.len() > 1000);
    }

    #[test]
    fn embedded_icon_is_48x48() {
        let icon = default_icon();
        assert_eq!((icon.width, icon.height), (48, 48));
        assert_eq!(icon.pixels.len(), 48 * 48 * 4);
    }
}
