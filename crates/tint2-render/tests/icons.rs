//! Icon loading, scaling, XPM decoding and ASB pixel tests.

use std::path::{Path, PathBuf};

use tint2_render::{IconImage, MAX_ICON_SIDE};

#[test]
fn loads_png_scales_square_and_applies_asb() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]))
        .save(&path)
        .unwrap();
    let img = IconImage::load(&path, 16).unwrap();
    assert_eq!((img.width, img.height), (16, 16));
    let tinted = img.adjust_asb(100, 0, -50);
    let (r, g, b, a) = tinted.pixel(8, 8);
    assert!(r < 200 && g < 50 && b < 50 && a == 255);
}

#[test]
fn natural_load_keeps_source_dimensions() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("icon.png");
    image::RgbaImage::from_pixel(8, 4, image::Rgba([255, 0, 0, 255]))
        .save(&png)
        .unwrap();
    let natural = IconImage::load_natural(&png).unwrap();
    assert_eq!((natural.width, natural.height), (8, 4));
    assert_eq!(natural.pixel(1, 1), (255, 0, 0, 255));

    let svg = dir.path().join("icon.svg");
    std::fs::write(
        &svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="4"><rect width="8" height="4" fill="blue"/></svg>"#,
    )
    .unwrap();
    let natural = IconImage::load_natural(&svg).unwrap();
    assert_eq!((natural.width, natural.height), (8, 4));
    assert_eq!(natural.pixel(4, 2), (0, 0, 255, 255));
}

#[test]
fn svg_renders_at_requested_size() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(
        &path,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="blue"/></svg>"#,
    )
    .unwrap();
    let img = IconImage::load(&path, 32).unwrap();
    assert_eq!((img.width, img.height), (32, 32));
    assert_eq!(img.pixel(16, 16), (0, 0, 255, 255));
}

#[test]
fn svg_rejects_gzip_magic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(&path, [0x1f, 0x8b, 0x08, 0x00, 0x00]).unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

#[test]
fn svg_denies_external_images() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(
        &path,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><image href="/dev/zero" width="16" height="16"/></svg>"#,
    )
    .unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

#[test]
fn svg_denies_embedded_data_images() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(
        &path,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Zl9sAAAAASUVORK5CYII=" width="4" height="4"/></svg>"#,
    )
    .unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

#[test]
fn svg_rejects_single_entity_use() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(
        &path,
        r##"<?xml version="1.0"?><!DOCTYPE svg [<!ENTITY u "<use href='#g'/>">]><svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><defs><g id="g"><rect width="1" height="1"/></g></defs>&u;</svg>"##,
    )
    .unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

#[test]
fn svg_rejects_entity_use_and_many_rects_payload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    let mut svg = String::from(
        r##"<?xml version="1.0"?><!DOCTYPE svg [<!ENTITY u "<use href='#g'/>">]><svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><defs><g id="g"><rect width="1" height="1"/></g></defs>"##,
    );
    for _ in 0..100 {
        svg.push_str("&u;");
    }
    for _ in 0..5000 {
        svg.push_str(r#"<rect width="1" height="1"/>"#);
    }
    svg.push_str("</svg>");
    std::fs::write(&path, svg).unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

fn doubling_use_svg(prefixed: bool) -> String {
    let (namespace, prefix) = if prefixed {
        (r#"xmlns:s="http://www.w3.org/2000/svg""#, "s:")
    } else {
        (r#"xmlns="http://www.w3.org/2000/svg""#, "")
    };
    let mut svg = format!(
        r#"<{prefix}svg {namespace} width="4" height="4"><{prefix}defs><{prefix}rect id="g0" width="1" height="1"/>"#
    );
    for level in 1..=16 {
        let previous = level - 1;
        svg.push_str(&format!(
            r##"<{prefix}g id="g{level}"><{prefix}use href="#g{previous}"/><{prefix}use href="#g{previous}"/></{prefix}g>"##
        ));
    }
    svg.push_str(&format!("</{prefix}defs></{prefix}svg>"));
    svg
}

#[test]
fn svg_rejects_doubling_use_payload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(&path, doubling_use_svg(false)).unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

#[test]
fn svg_rejects_prefixed_doubling_use_payload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(&path, doubling_use_svg(true)).unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

#[test]
fn svg_ignores_use_text_in_comments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    let comment = r##"<use href="#r"/>"##.repeat(32);
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><!-- {comment} --><rect width="4" height="4" fill="blue"/></svg>"##
    );
    std::fs::write(&path, svg).unwrap();
    let img = IconImage::load(&path, 32).unwrap();
    assert_eq!(img.pixel(16, 16), (0, 0, 255, 255));
}

#[test]
fn svg_accepts_use_below_limit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(
        &path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4" viewBox="0 0 4 4"><defs><rect id="r" width="4" height="4" fill="blue"/></defs><use href="#r"/></svg>"##,
    )
    .unwrap();
    let img = IconImage::load(&path, 32).unwrap();
    assert_eq!(img.pixel(16, 16), (0, 0, 255, 255));
}

#[test]
fn svg_rejects_extreme_device_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(
        &path,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><circle cx=".5" cy=".5" r="1e10"/></svg>"#,
    )
    .unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

#[test]
fn svg_rejects_tiny_intrinsic_size_with_huge_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    std::fs::write(
        &path,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="0.001" height="0.001" viewBox="0 0 0.001 0.001"><circle cx="0.0005" cy="0.0005" r="1e10"/></svg>"#,
    )
    .unwrap();
    assert!(IconImage::load(&path, 32).is_none());
}

#[test]
fn svg_rejects_oversized_document() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    let mut svg = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">"#);
    svg.push_str(&" ".repeat(1024 * 1024));
    svg.push_str("</svg>");
    std::fs::write(&path, svg).unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

#[test]
fn non_regular_and_oversized_files_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    assert!(IconImage::load(dir.path(), 16).is_none());
    assert!(IconImage::load(Path::new("/dev/zero"), 16).is_none());

    let huge = dir.path().join("huge.png");
    let file = std::fs::File::create(&huge).unwrap();
    file.set_len(8 * 1024 * 1024 + 1).unwrap();
    assert!(IconImage::load(&huge, 16).is_none());
}

#[test]
fn missing_or_broken_image_is_none() {
    assert!(IconImage::load(Path::new("/nonexistent"), 16).is_none());
}

#[test]
fn argb_words_convert_to_rgba() {
    let img = IconImage::from_argb(&[0x1122_3344, 0xAABB_CCDD], 2, 1).unwrap();
    assert_eq!((img.width, img.height), (2, 1));
    assert_eq!(img.pixel(0, 0), (0x22, 0x33, 0x44, 0x11));
    assert_eq!(img.pixel(1, 0), (0xbb, 0xcc, 0xdd, 0xaa));

    assert!(IconImage::from_argb(&[0xFFFF_FFFF], 2, 1).is_none());
    assert!(IconImage::from_argb(&[], 2, 1).is_none());
}

#[test]
fn scaling_distorts_to_exact_size() {
    let red = 0xFFFF_0000;
    let blue = 0xFF00_00FF;
    let words = [red, red, blue, blue, red, red, blue, blue];
    let img = IconImage::from_argb(&words, 4, 2).unwrap();

    let scaled = img.scaled(8, 8);
    assert_eq!((scaled.width, scaled.height), (8, 8));
    assert_eq!(scaled.pixel(1, 4), (255, 0, 0, 255));
    assert_eq!(scaled.pixel(6, 4), (0, 0, 255, 255));
}

#[test]
fn non_positive_icon_size_is_white_one_pixel() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]))
        .save(&path)
        .unwrap();

    for size in [0, -7] {
        let img = IconImage::load(&path, size).unwrap();
        assert_eq!((img.width, img.height), (1, 1));
        assert_eq!(img.pixel(0, 0), (255, 255, 255, 255));
    }

    let direct = IconImage::from_argb(&[0xFFFF_0000], 1, 1).unwrap();
    let zero = direct.scaled(0, 5);
    assert_eq!((zero.width, zero.height), (1, 1));
    assert_eq!(zero.pixel(0, 0), (255, 255, 255, 255));
}

#[test]
fn oversized_icon_targets_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("icon.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]))
        .save(&png)
        .unwrap();
    let svg = dir.path().join("icon.svg");
    std::fs::write(
        &svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="blue"/></svg>"#,
    )
    .unwrap();

    assert!(IconImage::load(&png, i32::MAX).is_none());
    assert!(IconImage::load(&png, MAX_ICON_SIDE + 1).is_none());
    // 4097 * 4097 = 16_785_409, just over MAX_ICON_PIXELS (16_777_216).
    assert!(IconImage::load(&png, 4097).is_none());
    assert!(IconImage::load(&svg, i32::MAX).is_none());
    assert!(IconImage::load(&svg, MAX_ICON_SIDE + 1).is_none());

    let img = IconImage::load(&png, 8).unwrap();
    for (width, height) in [
        (MAX_ICON_SIDE + 1, 10),
        (10, MAX_ICON_SIDE + 1),
        (4097, 4097),
    ] {
        let over = img.scaled(width, height);
        assert_eq!((over.width, over.height), (1, 1));
        assert_eq!(over.pixel(0, 0), (0, 0, 0, 0));
    }

    // A large but in-budget strip still scales (cheap: 4000x1 pixels).
    let strip = img.scaled(4000, 1);
    assert_eq!((strip.width, strip.height), (4000, 1));
}

#[test]
fn source_raster_dimension_budget_is_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let wide = dir.path().join("wide.png");
    image::RgbaImage::from_pixel(8193, 1, image::Rgba([255, 0, 0, 255]))
        .save(&wide)
        .unwrap();
    assert!(IconImage::load(&wide, 16).is_none());

    let small = dir.path().join("small.png");
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]))
        .save(&small)
        .unwrap();
    let loaded = IconImage::load(&small, 16).unwrap();
    assert_eq!((loaded.width, loaded.height), (16, 16));

    let broken = dir.path().join("broken.png");
    std::fs::write(&broken, b"not a png").unwrap();
    assert!(IconImage::load(&broken, 16).is_none());
}

#[test]
fn from_argb_enforces_budget() {
    // Side cap over: rejected before the output buffer is allocated.
    assert!(IconImage::from_argb(&vec![0; 8193], 8193, 1).is_none());
    // Side cap boundary: accepted.
    let boundary = IconImage::from_argb(&vec![0; 8192], 8192, 1).unwrap();
    assert_eq!((boundary.width, boundary.height), (8192, 1));
}

#[test]
fn asb_skips_transparent_pixels() {
    let img = IconImage::from_argb(&[0x00FF_0000, 0x80FF_0000], 2, 1).unwrap();
    let out = img.adjust_asb(50, 100, 10);

    // C skips a fully transparent pixel entirely, including its RGB channels.
    assert_eq!(out.pixel(0, 0), (255, 0, 0, 0));

    // Alpha 128 * 50% = 64; saturation is already maximal; brightness +10
    // adds 25.5, which C truncates to +25 on the non-maximal channels.
    assert_eq!(out.pixel(1, 0), (255, 25, 25, 64));
}

#[test]
fn asb_matches_c_saturation_and_brightness() {
    // C adjust_asb(100, 0, 10) on 0x80 gray gives 0x99.
    let gray = IconImage::from_argb(&[0xFF80_8080], 1, 1)
        .unwrap()
        .adjust_asb(100, 0, 10);
    assert_eq!(gray.pixel(0, 0), (0x99, 0x99, 0x99, 255));

    // C's `(100, -50, 0)` on pure red desaturates to half saturation.
    let red = IconImage::from_argb(&[0xFFFF_0000], 1, 1)
        .unwrap()
        .adjust_asb(100, -50, 0);
    assert_eq!(red.pixel(0, 0), (255, 128, 128, 255));

    // The all-default adjustment is a no-op.
    let img = IconImage::from_argb(&[0xC80C_2238], 1, 1).unwrap();
    assert_eq!(img.adjust_asb(100, 0, 0).pixel(0, 0), (12, 34, 56, 200));
}

#[test]
fn mean_color_ignores_transparent_pixels() {
    let img = IconImage::from_argb(&[0xFFFF_0000, 0x0000_FF00, 0xFF00_00FF], 3, 1).unwrap();
    let mean = img.mean_color();
    assert!((mean.rgb[0] - 0.5).abs() < 1e-12);
    assert!((mean.rgb[1] - 0.0).abs() < 1e-12);
    assert!((mean.rgb[2] - 0.5).abs() < 1e-12);
    assert_eq!(mean.alpha, 1.0);
}

#[test]
fn empty_mean_color_matches_c() {
    let img = IconImage::from_argb(&[], 0, 0).unwrap();
    let mean = img.mean_color();
    assert_eq!(mean.rgb, [0.0, 0.0, 0.0]);
    // C bzeroes the Color then sets alpha to 1.0 even when count is 0.
    assert_eq!(mean.alpha, 1.0);
}

#[test]
fn out_of_bounds_pixels_are_transparent() {
    let img = IconImage::from_argb(&[0xFFFF_0000], 1, 1).unwrap();
    assert_eq!(img.pixel(-1, 0), (0, 0, 0, 0));
    assert_eq!(img.pixel(0, -1), (0, 0, 0, 0));
    assert_eq!(img.pixel(1, 0), (0, 0, 0, 0));
    assert_eq!(img.pixel(0, 1), (0, 0, 0, 0));
}

#[test]
fn broken_raster_returns_none() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.png");
    std::fs::write(&path, b"this is not a png").unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

#[test]
fn malformed_svg_returns_none() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.svg");
    std::fs::write(&path, "<svg><rect").unwrap();
    assert!(IconImage::load(&path, 16).is_none());
}

#[test]
fn svg_detection_is_case_insensitive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.SVG");
    std::fs::write(
        &path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="#00FF00"/></svg>"##,
    )
    .unwrap();
    let img = IconImage::load(&path, 8).unwrap();
    assert_eq!((img.width, img.height), (8, 8));
    assert_eq!(img.pixel(4, 4), (0, 255, 0, 255));
}

/// Two rows using hex colors, a `None` pixel and a named color.
const XPM_MIXED: &str = r#"/* XPM */
static char * icon[] = {
"2 2 4 1",
"  c None",
". c #FF0000",
"X c #00FF00",
"o c white",
". ",
"X."
};
"#;

#[test]
fn xpm_hex_none_and_named_colors() {
    let img = IconImage::from_xpm(XPM_MIXED).unwrap();
    assert_eq!((img.width, img.height), (2, 2));
    assert_eq!(img.pixel(0, 0), (255, 0, 0, 255));
    assert_eq!(img.pixel(1, 0), (0, 0, 0, 0));
    assert_eq!(img.pixel(0, 1), (0, 255, 0, 255));
    assert_eq!(img.pixel(1, 1), (255, 0, 0, 255));
}

#[test]
fn xpm_two_char_codes_and_hex_forms() {
    let two_chars = r#"/* XPM */
static char * icon[] = {
"1 1 1 2",
"ab c #123456",
"ab"
};
"#;
    assert_eq!(
        IconImage::from_xpm(two_chars).unwrap().pixel(0, 0),
        (0x12, 0x34, 0x56, 255)
    );

    let short = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"a c #F00",
"a"
};
"#;
    assert_eq!(
        IconImage::from_xpm(short).unwrap().pixel(0, 0),
        (255, 0, 0, 255)
    );

    // 12-digit hex uses the high byte of each 16-bit channel, like C.
    let long = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"a c #112233445566",
"a"
};
"#;
    assert_eq!(
        IconImage::from_xpm(long).unwrap().pixel(0, 0),
        (0x11, 0x33, 0x55, 255)
    );
}

#[test]
fn xpm_named_and_unknown_colors() {
    let named = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"a c white",
"a"
};
"#;
    assert_eq!(
        IconImage::from_xpm(named).unwrap().pixel(0, 0),
        (255, 255, 255, 255)
    );

    // Declared divergence: unknown names and "transparent" are transparent.
    let unknown = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"a c definitely-not-a-color",
"a"
};
"#;
    assert_eq!(
        IconImage::from_xpm(unknown).unwrap().pixel(0, 0),
        (0, 0, 0, 0)
    );

    let transparent = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"a c transparent",
"a"
};
"#;
    assert_eq!(
        IconImage::from_xpm(transparent).unwrap().pixel(0, 0),
        (0, 0, 0, 0)
    );
}

#[test]
fn xpm_hotspot_line_is_skipped() {
    let text = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"0 0 0 0",
"a c #010203",
"a"
};
"#;
    assert_eq!(
        IconImage::from_xpm(text).unwrap().pixel(0, 0),
        (1, 2, 3, 255)
    );
}

#[test]
fn xpm_prefers_c_key_and_falls_back_to_gray() {
    let visual_wins = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"a m #000000 g #111111 c #445566",
"a"
};
"#;
    assert_eq!(
        IconImage::from_xpm(visual_wins).unwrap().pixel(0, 0),
        (0x44, 0x55, 0x66, 255)
    );

    let gray_only = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"a g #778899",
"a"
};
"#;
    assert_eq!(
        IconImage::from_xpm(gray_only).unwrap().pixel(0, 0),
        (0x77, 0x88, 0x99, 255)
    );
}

#[test]
fn xpm_malformed_returns_none() {
    assert!(IconImage::from_xpm("").is_none());

    let short_row = r#"/* XPM */
static char * icon[] = {
"2 1 1 1",
"a c #FFFFFF",
"a"
};
"#;
    assert!(IconImage::from_xpm(short_row).is_none());

    let unknown_code = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"a c #FFFFFF",
"b"
};
"#;
    assert!(IconImage::from_xpm(unknown_code).is_none());

    let missing_color = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"a",
"a"
};
"#;
    assert!(IconImage::from_xpm(missing_color).is_none());

    let bad_header = r#"/* XPM */
static char * icon[] = {
"1 1",
"a"
};
"#;
    assert!(IconImage::from_xpm(bad_header).is_none());
}

#[test]
fn xpm_file_loads_and_scales() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.xpm");
    std::fs::write(&path, XPM_MIXED).unwrap();

    let img = IconImage::load(&path, 8).unwrap();
    assert_eq!((img.width, img.height), (8, 8));
    assert_eq!(img.pixel(0, 0), (255, 0, 0, 255));
    assert_eq!(img.pixel(7, 0), (0, 0, 0, 0));
    // Imlib2's C scaler leaves 254 here for this alpha-bearing source; the
    // Triangle fallback (feature disabled) keeps 255.
    // Imlib2 versions round the scaled green/alpha channels differently
    // (1.12.7 local: green 255/alpha 254; Ubuntu 24.04: green 254/alpha 255).
    let pixel = img.pixel(0, 7);
    assert_eq!((pixel.0, pixel.2), (0, 0));
    assert!(pixel.1 >= 254, "green channel: {pixel:?}");
    assert!(pixel.3 >= 254, "alpha channel: {pixel:?}");
}

fn xpm_text(header: &str, colors: &[&str], rows: &[&str]) -> String {
    let mut text = String::from("/* XPM */\nstatic char * icon[] = {\n");
    text.push_str(&format!("\"{header}\",\n"));
    for line in colors {
        text.push_str(&format!("\"{line}\",\n"));
    }
    for row in rows {
        text.push_str(&format!("\"{row}\",\n"));
    }
    text.push_str("};\n");
    text
}

#[test]
fn xpm_limits_are_enforced() {
    // Supply enough rows/color lines that the cap, not a missing row, is the
    // rejecting condition wherever that is cheap. The pixel-product boundary
    // is unit-tested directly on `validate_xpm_header`.
    let wide_row = "a".repeat(8193);
    let tall_rows = vec!["a"; 8193];
    let many_colors = vec!["a c #000000"; 65_537];
    let cases = [
        ("width zero", xpm_text("0 1 1 1", &["a c #FFFFFF"], &[""])),
        ("height zero", xpm_text("1 0 1 1", &["a c #FFFFFF"], &[])),
        ("zero colors", xpm_text("1 1 0 1", &[], &["a"])),
        (
            "width over MAX_DIMENSION",
            xpm_text("8193 1 1 1", &["a c #FFFFFF"], &[wide_row.as_str()]),
        ),
        (
            "height over MAX_DIMENSION",
            xpm_text("1 8193 1 1", &["a c #FFFFFF"], &tall_rows),
        ),
        (
            "colors over MAX_COLORS",
            xpm_text("1 1 65537 1", &many_colors, &["a"]),
        ),
        (
            "cpp over MAX_CPP",
            xpm_text("1 1 1 9", &["aaaaaaaaa c #FFFFFF"], &["aaaaaaaaa"]),
        ),
    ];
    for (name, text) in cases {
        assert!(IconImage::from_xpm(&text).is_none(), "{name}");
    }
}

#[test]
fn xpm_accepts_max_dimension_boundary() {
    let row = "a".repeat(8192);
    let text = xpm_text("8192 1 1 1", &["a c #FFFFFF"], &[&row]);
    let img = IconImage::from_xpm(&text).unwrap();
    assert_eq!((img.width, img.height), (8192, 1));
    assert_eq!(img.pixel(0, 0), (255, 255, 255, 255));
    assert_eq!(img.pixel(8191, 0), (255, 255, 255, 255));
}

#[test]
fn xpm_ignores_quoted_strings_in_comments_before_header() {
    let text = r#"/* "9 9 9 9" */
// "8 8 8 8"
static char * icon[] = {
"1 1 1 1",
"a c #123456",
"a"
};
"#;
    let img = IconImage::from_xpm(text).unwrap();
    assert_eq!((img.width, img.height), (1, 1));
    assert_eq!(img.pixel(0, 0), (0x12, 0x34, 0x56, 255));
}

#[test]
fn xpm_merges_adjacent_row_literals() {
    let text = r#"/* XPM */
static char * icon[] = {
"2 1 1 1",
"a c #FF0000",
"a" /* split */ "a"
};
"#;
    let img = IconImage::from_xpm(text).unwrap();
    assert_eq!((img.width, img.height), (2, 1));
    assert_eq!(img.pixel(0, 0), (255, 0, 0, 255));
    assert_eq!(img.pixel(1, 0), (255, 0, 0, 255));
}

#[test]
fn xpm_maroon_uses_x11_rgb() {
    let text = r#"/* XPM */
static char * icon[] = {
"1 1 1 1",
"a c maroon",
"a"
};
"#;
    assert_eq!(
        IconImage::from_xpm(text).unwrap().pixel(0, 0),
        (176, 48, 96, 255)
    );
}

#[test]
fn xpm_content_is_sniffed_without_extension() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon");
    std::fs::write(&path, XPM_MIXED).unwrap();

    let img = IconImage::load(&path, 8).unwrap();
    assert_eq!((img.width, img.height), (8, 8));
    assert_eq!(img.pixel(0, 0), (255, 0, 0, 255));
    assert_eq!(img.pixel(7, 0), (0, 0, 0, 0));
    let pixel = img.pixel(0, 7);
    assert_eq!((pixel.0, pixel.2), (0, 0));
    assert!(pixel.1 >= 254, "green channel: {pixel:?}");
    assert!(pixel.3 >= 254, "alpha channel: {pixel:?}");
}

/// Opaque 4x4 source for the Imlib2 golden tests.
const GOLDEN_OPAQUE_WORDS: [u32; 16] = [
    0xFFFF_0000,
    0xFFC8_0000,
    0xFF00_FF00,
    0xFF00_C800,
    0xFFC8_0000,
    0xFFFF_0000,
    0xFF00_C800,
    0xFF00_FF00,
    0xFF00_00FF,
    0xFF00_00C8,
    0xFFFF_FFFF,
    0xFFC8_C8C8,
    0xFF00_00C8,
    0xFF00_00FF,
    0xFFC8_C8C8,
    0xFFFF_FFFF,
];

/// 4x4 source with a range of alpha values for the Imlib2 golden tests.
const GOLDEN_ALPHA_WORDS: [u32; 16] = [
    0xFFFF_0000,
    0xC000_FF00,
    0x8000_00FF,
    0x40FF_FF00,
    0xFFFF_00FF,
    0xC000_FFFF,
    0x8000_0000,
    0x4000_FF00,
    0xFFFF_0000,
    0xFF00_FF00,
    0xC000_FF00,
    0x8000_00FF,
    0x4000_00FF,
    0x80FF_0000,
    0xC0FF_FFFF,
    0xFFFF_00FF,
];

/// 2x2 source with mixed alpha for the Imlib2 upscale golden.
const GOLDEN_UP_WORDS: [u32; 4] = [0xFF00_00FF, 0x8000_FF00, 0x40FF_0000, 0xFFFF_FFFF];

/// `imlib_create_cropped_scaled_image` 4x4 -> 2x2, auto alpha.
const GOLDEN_OPAQUE_DOWNSCALE: [u8; 16] = [
    0x82, 0x00, 0x00, 0xff, 0x29, 0x82, 0x00, 0xff, 0x29, 0x00, 0x82, 0xff, 0x92, 0xab, 0xab, 0xff,
];

/// `imlib_create_cropped_scaled_image` 4x4 -> 3x3, forced alpha.
const GOLDEN_ALPHA_DOWNSCALE: [u8; 36] = [
    0xff, 0x00, 0x00, 0x64, 0x2a, 0xbf, 0x15, 0x78, 0x3b, 0x3b, 0xc4, 0x41, 0xff, 0x00, 0xbf, 0x9f,
    0x29, 0xc4, 0xac, 0xc7, 0x07, 0x52, 0x24, 0x70, 0xde, 0x00, 0x21, 0x73, 0x52, 0xb5, 0x0f, 0xca,
    0x6f, 0xa5, 0x98, 0xba,
];

/// `imlib_create_cropped_scaled_image` 2x2 -> 3x3, forced alpha.
const GOLDEN_ALPHA_UPSCALE: [u8; 36] = [
    0x00, 0x00, 0xff, 0xff, 0x00, 0x50, 0xa8, 0xc1, 0x00, 0xff, 0x00, 0x70, 0x2b, 0x00, 0xce, 0x9e,
    0x74, 0x8b, 0xb9, 0xb0, 0xaf, 0xff, 0xa8, 0xc1, 0xff, 0x00, 0x00, 0x29, 0xff, 0xd4, 0xce, 0x9e,
    0xff, 0xff, 0xff, 0xff,
];

#[cfg(feature = "imlib2")]
#[test]
#[ignore = "requires the Imlib2 1.12.7 reference golden build; run with --ignored there"]
fn imlib_downscale_matches_c_golden() {
    let source = IconImage::from_argb(&GOLDEN_OPAQUE_WORDS, 4, 4).unwrap();
    let scaled = source.scaled_imlib(2, 2, tint2_render::ImlibAlpha::Auto);
    assert_eq!((scaled.width, scaled.height), (2, 2));
    assert_eq!(scaled.pixels, GOLDEN_OPAQUE_DOWNSCALE);
    // Triangle cannot reproduce the Imlib2 resampler, so this proves the FFI
    // path produced the result.
    assert_ne!(source.scaled(2, 2).pixels, GOLDEN_OPAQUE_DOWNSCALE);
}

#[cfg(feature = "imlib2")]
#[test]
#[ignore = "requires the Imlib2 1.12.7 reference golden build; run with --ignored there"]
fn imlib_alpha_downscale_matches_c_golden() {
    let source = IconImage::from_argb(&GOLDEN_ALPHA_WORDS, 4, 4).unwrap();
    let scaled = source.scaled_imlib(3, 3, tint2_render::ImlibAlpha::Force);
    assert_eq!(scaled.pixels, GOLDEN_ALPHA_DOWNSCALE);
    assert_ne!(source.scaled(3, 3).pixels, GOLDEN_ALPHA_DOWNSCALE);
}

#[cfg(feature = "imlib2")]
#[test]
#[ignore = "requires the Imlib2 1.12.7 reference golden build; run with --ignored there"]
fn imlib_alpha_upscale_matches_c_golden() {
    let source = IconImage::from_argb(&GOLDEN_UP_WORDS, 2, 2).unwrap();
    let scaled = source.scaled_imlib(3, 3, tint2_render::ImlibAlpha::Force);
    assert_eq!(scaled.pixels, GOLDEN_ALPHA_UPSCALE);
    assert_ne!(source.scaled(3, 3).pixels, GOLDEN_ALPHA_UPSCALE);
}

#[cfg(feature = "imlib2")]
#[test]
fn imlib_alpha_mode_matches_c_call_sites() {
    let source = IconImage::from_argb(&GOLDEN_OPAQUE_WORDS, 4, 4).unwrap();
    // File-loaded icons: imlib's PNG loader clears `has_alpha` when every
    // pixel is opaque, so the scaler keeps alpha at 255.
    let auto = source.scaled_imlib(2, 2, tint2_render::ImlibAlpha::Auto);
    assert!(auto.pixels.chunks_exact(4).all(|pixel| pixel[3] == 255));
    // Task icons: C forces `has_alpha`, which premultiplies internally and
    // loses alpha at the sampled edges.
    let forced = source.scaled_imlib(2, 2, tint2_render::ImlibAlpha::Force);
    assert!(forced.pixels.chunks_exact(4).any(|pixel| pixel[3] < 255));
}

#[cfg(feature = "imlib2")]
#[test]
#[ignore = "requires the Imlib2 1.12.7 reference golden build; run with --ignored there"]
fn icon_load_uses_the_imlib_scaler() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("golden.png");
    let mut rgba = Vec::new();
    for word in GOLDEN_OPAQUE_WORDS {
        rgba.push(((word >> 16) & 0xff) as u8);
        rgba.push(((word >> 8) & 0xff) as u8);
        rgba.push((word & 0xff) as u8);
        rgba.push(((word >> 24) & 0xff) as u8);
    }
    image::RgbaImage::from_raw(4, 4, rgba)
        .unwrap()
        .save(&path)
        .unwrap();
    let loaded = IconImage::load(&path, 2).unwrap();
    assert_eq!(loaded.pixels, GOLDEN_OPAQUE_DOWNSCALE);
}

#[test]
fn imlib_fallback_matches_triangle_edge_cases() {
    let source = IconImage::from_argb(&GOLDEN_OPAQUE_WORDS, 4, 4).unwrap();
    for (width, height) in [(0, 5), (-3, 4), (MAX_ICON_SIDE + 1, 10), (4097, 4097)] {
        let imlib = source.scaled_imlib(width, height, tint2_render::ImlibAlpha::Auto);
        let triangle = source.scaled(width, height);
        assert_eq!(
            (imlib.width, imlib.height),
            (triangle.width, triangle.height)
        );
        assert_eq!(imlib.pixels, triangle.pixels);
    }
    // A malformed source (buffer shorter than its dimensions) falls back to
    // the Triangle path's transparent target instead of reading garbage.
    let malformed = IconImage {
        width: 4,
        height: 4,
        pixels: vec![0; 8],
    };
    let imlib = malformed.scaled_imlib(4, 4, tint2_render::ImlibAlpha::Auto);
    assert_eq!(imlib.pixels, malformed.scaled(4, 4).pixels);
}

#[cfg(not(feature = "imlib2"))]
#[test]
fn imlib_feature_disabled_uses_triangle() {
    let source = IconImage::from_argb(&GOLDEN_OPAQUE_WORDS, 4, 4).unwrap();
    assert_eq!(
        source
            .scaled_imlib(2, 2, tint2_render::ImlibAlpha::Auto)
            .pixels,
        source.scaled(2, 2).pixels
    );
}

/// Opaque 2x2 source for the Imlib2 upscale golden.
const GOLDEN_OPAQUE_UP_WORDS: [u32; 4] = [0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_FFFF];

/// `imlib_create_cropped_scaled_image` 2x2 -> 3x3, auto alpha.
const GOLDEN_OPAQUE_UPSCALE: [u8; 36] = [
    0xff, 0x00, 0x00, 0xff, 0x80, 0x80, 0x00, 0xff, 0x00, 0xff, 0x00, 0xff, 0x80, 0x00, 0x80, 0xff,
    0x80, 0x80, 0x80, 0xff, 0x7f, 0xff, 0x7f, 0xff, 0x00, 0x00, 0xff, 0xff, 0x7f, 0x7f, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff,
];

#[cfg(feature = "imlib2")]
#[test]
#[ignore = "requires the Imlib2 1.12.7 reference golden build; run with --ignored there"]
fn imlib_opaque_upscale_matches_c_golden() {
    let source = IconImage::from_argb(&GOLDEN_OPAQUE_UP_WORDS, 2, 2).unwrap();
    let scaled = source.scaled_imlib(3, 3, tint2_render::ImlibAlpha::Auto);
    assert_eq!(scaled.pixels, GOLDEN_OPAQUE_UPSCALE);
    assert_ne!(source.scaled(3, 3).pixels, GOLDEN_OPAQUE_UPSCALE);
}

fn layered_svg() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/icons/layered.svg")
}

/// The layered fixture's overlapping translucent rectangles must composite
/// with cairo's OVER operator, like Imlib2's loader. These words are the
/// exact ARGB values C `--dump-image-data` writes.
#[test]
fn layered_svg_composites_overlapping_shapes() {
    let svg = IconImage::load_natural(&layered_svg()).unwrap();
    assert_eq!((svg.width, svg.height), (8, 8));
    // Red rectangle alone: premultiplied 50% red.
    assert_eq!(svg.pixel(1, 1), (0x80, 0x00, 0x00, 0x80));
    // Blue rectangle over red: OVER compositing, not Source replacement.
    assert_eq!(svg.pixel(4, 4), (0x40, 0x00, 0x80, 0xc0));
}

#[test]
fn svg_content_is_sniffed_without_extension() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon");
    std::fs::copy(layered_svg(), &path).unwrap();

    let natural = IconImage::load_natural(&path).unwrap();
    assert_eq!((natural.width, natural.height), (8, 8));
    assert_eq!(natural.pixel(4, 4), (0x40, 0x00, 0x80, 0xc0));

    let scaled = IconImage::load(&path, 16).unwrap();
    assert_eq!((scaled.width, scaled.height), (16, 16));
}

#[test]
fn svg_content_with_raster_extension_is_sniffed() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["icon.png", "icon.jpg", "icon.xpm"] {
        let path = dir.path().join(name);
        std::fs::copy(layered_svg(), &path).unwrap();
        let natural = IconImage::load_natural(&path).unwrap_or_else(|| {
            panic!("{name}: raster loaders failed but SVG content was not sniffed")
        });
        assert_eq!((natural.width, natural.height), (8, 8), "{name}");
        assert_eq!(natural.pixel(4, 4), (0x40, 0x00, 0x80, 0xc0), "{name}");
    }
}

#[test]
fn svg_content_with_xml_declaration_is_sniffed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon");
    let body = std::fs::read_to_string(layered_svg()).unwrap();
    std::fs::write(&path, format!("<?xml version=\"1.0\"?>\n{body}")).unwrap();
    let natural = IconImage::load_natural(&path).unwrap();
    assert_eq!((natural.width, natural.height), (8, 8));
    assert_eq!(natural.pixel(4, 4), (0x40, 0x00, 0x80, 0xc0));
}

#[test]
fn svgz_is_rejected_even_when_named_svg() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("icon.svg");
    let mut data = vec![0x1f, 0x8b];
    data.extend_from_slice(&[0u8; 64]);
    std::fs::write(&path, data).unwrap();
    assert!(IconImage::load_natural(&path).is_none());
}

#[test]
fn oversized_svg_icon_uses_bounded_target_render() {
    let dir = tempfile::tempdir().unwrap();
    let small = dir.path().join("small.svg");
    std::fs::write(
        &small,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">
  <rect x="0" y="0" width="10" height="10" fill="#ff0000" fill-opacity="0.5"/>
  <rect x="6" y="6" width="10" height="10" fill="#0000ff" fill-opacity="0.5"/>
</svg>"##,
    )
    .unwrap();
    let large = dir.path().join("large.svg");
    std::fs::write(
        &large,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="4096" height="4096" viewBox="0 0 16 16">
  <rect x="0" y="0" width="10" height="10" fill="#ff0000" fill-opacity="0.5"/>
  <rect x="6" y="6" width="10" height="10" fill="#0000ff" fill-opacity="0.5"/>
</svg>"##,
    )
    .unwrap();

    // The small document stays on the librsvg path (premultiplied-as-straight
    // pixels, like C's Imlib2 loader); the 4096x4096 document exceeds the
    // librsvg allocation cap and must use the bounded resvg target render.
    let small_icon = IconImage::load(&small, 16).unwrap();
    let large_icon = IconImage::load(&large, 16).unwrap();
    assert_eq!((small_icon.width, small_icon.height), (16, 16));
    assert_eq!((large_icon.width, large_icon.height), (16, 16));
    eprintln!(
        "small overlap {:?} large overlap {:?}",
        small_icon.pixel(8, 8),
        large_icon.pixel(8, 8)
    );
    assert_ne!(
        small_icon.pixel(8, 8),
        large_icon.pixel(8, 8),
        "the oversized document must not take the librsvg render path"
    );
    // A natural-size load cannot be scaled down and must reject the oversized
    // pixmap instead of allocating it.
    assert!(IconImage::load_natural(&large).is_none());
}

/// External image/CSS/font references must fail closed before any renderer.
#[test]
fn svg_rejects_external_references_from_raw_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (
            "external use",
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="4" height="4"><defs><rect id="r" width="4" height="4"/></defs><use xlink:href="http://example.invalid/x.svg#r"/></svg>"##,
        ),
        (
            "pattern href",
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="4" height="4"><pattern id="p" xlink:href="file:///etc/passwd"/><rect width="4" height="4" fill="url(#p)"/></svg>"#,
        ),
        (
            "filter href",
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="4" height="4"><filter id="f" xlink:href="data:image/png;base64,AAAA"/><rect width="4" height="4" filter="url(#f)"/></svg>"#,
        ),
        (
            "css import",
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><style>@import url(http://example.invalid/x.css);</style><rect width="4" height="4"/></svg>"#,
        ),
        (
            "css url",
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><style>rect { fill: url("https://example.invalid/x.svg#g"); }</style><rect width="4" height="4"/></svg>"#,
        ),
        (
            "xml stylesheet",
            r#"<?xml-stylesheet type="text/css" href="http://example.invalid/x.css"?><svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4"/></svg>"#,
        ),
        (
            "xinclude",
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xi="http://www.w3.org/2001/XInclude" width="4" height="4"><xi:include href="file:///etc/passwd"/></svg>"#,
        ),
        (
            "external font",
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><style>@font-face { font-family: x; src: url(http://example.invalid/f.woff); }</style><rect width="4" height="4"/></svg>"#,
        ),
        (
            "relative href",
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="4" height="4"><image xlink:href="other.svg#x" width="4" height="4"/></svg>"#,
        ),
    ];
    for (name, content) in cases {
        let path = dir.path().join("case.svg");
        std::fs::write(&path, content).unwrap();
        assert!(
            IconImage::load(&path, 16).is_none(),
            "{name}: external reference was accepted"
        );
        assert!(
            IconImage::load_natural(&path).is_none(),
            "{name}: external reference was accepted at natural size"
        );
    }
}

/// Local fragment references and URLs inside comments remain valid.
#[test]
fn svg_accepts_local_fragment_references() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.svg");
    std::fs::write(
        &path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="4" height="4">
  <!-- documentation link: url(http://example.invalid/x.svg) -->
  <defs>
    <linearGradient id="g"><stop offset="0" stop-color="#00ff00"/><stop offset="1" stop-color="#00ff00"/></linearGradient>
    <filter id="f"><feGaussianBlur stdDeviation="0"/></filter>
    <linearGradient id="alias" xlink:href="#g"/>
  </defs>
  <rect width="4" height="4" fill="url(#g)" filter="url(#f)"/>
</svg>"##,
    )
    .unwrap();
    let natural = IconImage::load_natural(&path).expect("local references load");
    assert_eq!((natural.width, natural.height), (4, 4));
    assert_eq!(natural.pixel(2, 2), (0, 255, 0, 255));
}

/// CSS hidden in CDATA and non-stylesheet PIs is still scanned for external
/// resources; local fragment references remain allowed.
#[test]
fn svg_scans_cdata_and_processing_instructions_for_external_css() {
    let dir = tempfile::tempdir().unwrap();
    let reject = [
        (
            "cdata import",
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><style><![CDATA[ @import url(http://example.invalid/x.css); ]]></style><rect width="4" height="4"/></svg>"#,
        ),
        (
            "cdata url",
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><style><![CDATA[ rect { fill: url(https://example.invalid/x.svg#g); } ]]></style><rect width="4" height="4"/></svg>"#,
        ),
        (
            "processing instruction url",
            r#"<?custom url(http://example.invalid/x.css)?><svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4"/></svg>"#,
        ),
    ];
    for (name, content) in reject {
        let path = dir.path().join("reject.svg");
        std::fs::write(&path, content).unwrap();
        assert!(
            IconImage::load_natural(&path).is_none(),
            "{name}: external CSS was accepted"
        );
    }

    let path = dir.path().join("local.svg");
    std::fs::write(
        &path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">
  <style><![CDATA[ rect { fill: url(#grad); } ]]></style>
  <defs><linearGradient id="grad"><stop offset="0" stop-color="#00ff00"/><stop offset="1" stop-color="#00ff00"/></linearGradient></defs>
  <rect width="4" height="4"/>
</svg>"##,
    )
    .unwrap();
    let natural = IconImage::load_natural(&path).expect("local CDATA url loads");
    assert_eq!((natural.width, natural.height), (4, 4));
    assert_eq!(natural.pixel(2, 2), (0, 255, 0, 255));
}
