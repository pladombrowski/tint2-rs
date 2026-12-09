//! Tests for pangocairo text measurement, drawing and text-area sizing.

use cairo::{Context, Format, ImageSurface, Operator, SolidPattern};
use tint2_config::Color;
use tint2_render::{
    AreaGeom, FontSpec, Orientation, TextInsets, TextMetrics, TextSize, compute_available_size,
    compute_desired_size, compute_inner_size, compute_text_geometry, draw_text_area,
    resize_text_area,
};

/// Aggregated nonzero-alpha ink over a whole surface.
#[derive(Debug, Default)]
struct Ink {
    pixels: usize,
    /// Pixels with alpha >= 32 and all RGB channels zero (opaque shadow ink).
    black_pixels: usize,
    min_x: i32,
    min_y: i32,
    max_x: i32,
    max_y: i32,
    max_red: u8,
    max_green: u8,
    max_blue: u8,
}

impl Ink {
    /// Inclusive bounding box of all nonzero-alpha pixels, if any.
    fn bounds(&self) -> Option<(i32, i32, i32, i32)> {
        (self.pixels > 0).then_some((self.min_x, self.min_y, self.max_x, self.max_y))
    }
}

fn ink(surface: &mut ImageSurface) -> Ink {
    surface.flush();
    let width = surface.width();
    let height = surface.height();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let mut stats = Ink::default();
    let mut first = true;
    for y in 0..height {
        for x in 0..width {
            let offset = y as usize * stride + x as usize * 4;
            let word = u32::from_ne_bytes([
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ]);
            let alpha = ((word >> 24) & 0xff) as u8;
            if alpha > 0 {
                let red = ((word >> 16) & 0xff) as u8;
                let green = ((word >> 8) & 0xff) as u8;
                let blue = (word & 0xff) as u8;
                stats.pixels += 1;
                if first {
                    stats.min_x = x;
                    stats.min_y = y;
                    stats.max_x = x;
                    stats.max_y = y;
                    first = false;
                } else {
                    stats.min_x = stats.min_x.min(x);
                    stats.min_y = stats.min_y.min(y);
                    stats.max_x = stats.max_x.max(x);
                    stats.max_y = stats.max_y.max(y);
                }
                if alpha >= 32 && red == 0 && green == 0 && blue == 0 {
                    stats.black_pixels += 1;
                }
                stats.max_red = stats.max_red.max(red);
                stats.max_green = stats.max_green.max(green);
                stats.max_blue = stats.max_blue.max(blue);
            }
        }
    }
    stats
}

fn render_surface(width: i32, height: i32) -> ImageSurface {
    ImageSurface::create(Format::ARgb32, width, height).unwrap()
}

/// Draws white text over an opaque red background with the caller operator set
/// to `operator` and a clip covering the text area.
///
/// Comparing the `Over` and `Source` results proves `draw_text_area` forces
/// its own operator instead of inheriting the caller's.
fn render_text_with_caller_operator(operator: Operator) -> ImageSurface {
    let font = FontSpec::parse("Sans 10");
    let surface = render_surface(100, 40);
    {
        let cr = Context::new(&surface).unwrap();
        cr.set_source_rgb(1.0, 0.0, 0.0);
        let _ = cr.paint();
        cr.set_operator(operator);
        cr.rectangle(0.0, 0.0, 100.0, 40.0);
        cr.clip();
        draw_text_area(
            &cr,
            &AreaGeom::new(0, 0, 100, 40),
            Some(("Hello", &font)),
            None,
            Color::rgb8(255, 255, 255),
            0,
            0,
            0,
            0,
            0,
            0,
            true,
            false,
            1.0,
            false,
        );
    }
    surface
}

#[test]
fn measures_sans_10_at_96_dpi() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let (w, h) = m.measure(&font, "Hello", 1000, 100, false, 1.0);
    assert!(w > 20 && w < 80, "w={w}");
    assert!(h > 10 && h < 30, "h={h}");
}

#[test]
fn markup_is_parsed_only_when_requested() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let plain = m.measure(&font, "<b>x</b>", 1000, 100, false, 1.0);
    let markup = m.measure(&font, "<b>x</b>", 1000, 100, true, 1.0);
    assert!(
        markup.0 < plain.0,
        "markup should render one glyph, not the tags: plain={plain:?} markup={markup:?}"
    );
}

#[test]
fn ellipsize_reduces_width() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let full = m
        .measure(&font, "a very long task title", 1000, 30, false, 1.0)
        .0;
    let ell = m
        .measure_ellipsized(&font, "a very long task title", 80, 30, false, 1.0)
        .0;
    assert!(ell <= 80, "ellipsized={ell}");
    assert!(ell < full, "ellipsized={ell} full={full}");
}

#[test]
fn font_spec_size_delta_and_bold_strings() {
    let font = FontSpec::parse("sans 10");
    assert_eq!(font.with_size_delta(-1).raw, "sans 9");
    assert_eq!(font.with_size_delta(2).raw, "sans 12");
    assert_eq!(FontSpec::bold("sans 10").raw, "sans Bold 10");
    assert_eq!(FontSpec::bold("Sans 9").raw, "Sans Bold 9");
}

#[test]
fn dpi_scale_changes_metrics() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let one = m.measure(&font, "Hello", 1000, 100, false, 1.0);
    let two = m.measure(&font, "Hello", 1000, 100, false, 2.0);
    assert!(two.0 > one.0, "2x={two:?} 1x={one:?}");
    assert!(two.1 > one.1, "2x={two:?} 1x={one:?}");
}

#[test]
fn wrapping_increases_height() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let text = "The quick brown fox jumps over the lazy dog";
    let single = m.measure(&font, text, 1000, 200, false, 1.0);
    let wrapped = m.measure(&font, text, 60, 200, false, 1.0);
    assert!(single.1 > 0);
    assert!(
        wrapped.1 > single.1,
        "wrapped={wrapped:?} single={single:?}"
    );
    assert!(wrapped.0 <= 60, "wrapped={wrapped:?}");
}

#[test]
fn text_width_for_height_uses_constrained_wrapping() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let text = "The quick brown fox jumps";
    let (wide_w, wide_h) = m.measure(&font, text, 1000, 100, false, 1.0);
    let (_narrow_w, narrow_h) = m.measure(&font, text, 50, 100, false, 1.0);
    assert!(
        narrow_h > wide_h,
        "the narrow layout must wrap: wide={wide_w}x{wide_h} narrow=50x{narrow_h}"
    );

    let constrained = m.text_width_for_height(&font, text, 50, 100, false, 1.0);
    assert!(constrained <= 50, "constrained width={constrained}");
    assert!(
        constrained < wide_w,
        "constrained={constrained} must be narrower than the single-line width={wide_w}"
    );

    let unconstrained = m.text_width_for_height(&font, text, 1000, 100, false, 1.0);
    assert!(
        unconstrained > constrained,
        "unconstrained={unconstrained} constrained={constrained}"
    );
}

#[test]
fn empty_text_returns_zero() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    assert_eq!(m.measure(&font, "", 1000, 100, false, 1.0), (0, 0));
    assert_eq!(m.measure(&font, "", 1000, 100, true, 1.0), (0, 0));
    assert_eq!(m.text_width_for_height(&font, "", 1000, 100, false, 1.0), 0);

    // Execp's empty vertical/icon-only geometry still needs the line height.
    let empty_height = m.measure_empty_height(&font, 1.0);
    let (_, line_height) = m.measure(&font, "x", 1000, 100, false, 1.0);
    assert!(empty_height > 0);
    assert_eq!(empty_height, line_height);
}

/// Builds insets that make [`compute_desired_size`] return `target` for a
/// single line whose measured width is taken at a wide available size.
fn insets_for_desired_width(
    m: &TextMetrics,
    font: &FontSpec,
    text: &str,
    target: i32,
) -> TextInsets {
    let width = m.measure(font, text, 1000, 100, false, 1.0).0;
    let extra = target - width;
    assert!(
        extra >= 2,
        "line is too wide for target {target}: width={width}"
    );
    if extra % 2 == 0 {
        TextInsets {
            padding_xlr: extra / 2,
            ..TextInsets::default()
        }
    } else {
        TextInsets {
            padding_xlr: (extra - 1) / 2,
            border_h: 1,
            ..TextInsets::default()
        }
    }
}

#[test]
fn two_line_desired_size_horizontal() {
    let m = TextMetrics::new();
    let font1 = FontSpec::parse("Sans 10");
    let font2 = FontSpec::bold("Sans 10");
    let insets = TextInsets {
        padding_xlr: 4,
        padding_y: 3,
        border_h: 2,
        border_v: 1,
    };
    let area = AreaGeom::new(7, 9, 200, 100);
    let panel = TextSize {
        width: 500,
        height: 100,
    };

    let available = compute_available_size(Orientation::Horizontal, &area, panel, insets);
    assert_eq!(
        available,
        TextSize {
            width: 500,
            // C area.c:907 subtracts the left/right border total here.
            height: 100 - 2 * 3 - 2
        }
    );

    let geometry = compute_text_geometry(
        &m,
        Some(("Hello", &font1)),
        Some(("World", &font2)),
        available,
        1.0,
    );
    assert_eq!(
        geometry.line1_width,
        m.measure(&font1, "Hello", 500, 92, false, 1.0).0
    );
    assert_eq!(
        geometry.line2_width,
        m.measure(&font2, "World", 500, 92, false, 1.0).0
    );

    let expected = geometry.line1_width.max(geometry.line2_width) + 2 * 4 + 2;
    assert_eq!(
        compute_desired_size(Orientation::Horizontal, &geometry, insets),
        expected
    );
}

#[test]
fn two_line_desired_size_vertical() {
    let m = TextMetrics::new();
    let font1 = FontSpec::parse("Sans 10");
    let font2 = FontSpec::parse("Sans 14");
    let insets = TextInsets {
        padding_xlr: 4,
        padding_y: 3,
        border_h: 2,
        border_v: 1,
    };
    let area = AreaGeom::new(0, 0, 200, 100);
    let panel = TextSize {
        width: 500,
        height: 100,
    };

    let available = compute_available_size(Orientation::Vertical, &area, panel, insets);
    assert_eq!(
        available,
        TextSize {
            width: 200 - 2 * 4 - 2,
            height: 100
        }
    );

    let geometry = compute_text_geometry(
        &m,
        Some(("Hello", &font1)),
        Some(("World", &font2)),
        available,
        1.0,
    );
    let expected = geometry.line1_height + geometry.line2_height + 2 * 3 + 1;
    assert_eq!(
        compute_desired_size(Orientation::Vertical, &geometry, insets),
        expected
    );
}

#[test]
fn horizontal_shrink_smaller_than_6px_is_ignored() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let panel = TextSize {
        width: 1000,
        height: 100,
    };

    // Current width 100, desired 96: a 4 px shrink is ignored.
    let insets = insets_for_desired_width(&m, &font, "Hi", 96);
    let area = AreaGeom::new(0, 0, 100, 40);
    let geometry = compute_text_geometry(
        &m,
        Some(("Hi", &font)),
        None,
        compute_available_size(Orientation::Horizontal, &area, panel, insets),
        1.0,
    );
    assert_eq!(
        compute_desired_size(Orientation::Horizontal, &geometry, insets),
        96
    );
    let ignored = resize_text_area(
        &m,
        Orientation::Horizontal,
        &area,
        panel,
        insets,
        Some(("Hi", &font)),
        None,
        1.0,
    );
    assert!(ignored.changed);
    assert_eq!(ignored.width, 100);
    assert_eq!(ignored.height, 40);
    assert_eq!(
        ignored.line1_posy,
        Some((40 - geometry.line1_height) / 2),
        "C still recomputes positions when hysteresis suppresses the resize"
    );
    assert_eq!(ignored.line2_posy, None);

    // Current width 100, desired 94: exactly 6 px is applied (C uses < 6).
    let insets = insets_for_desired_width(&m, &font, "Hi", 94);
    let geometry = compute_text_geometry(
        &m,
        Some(("Hi", &font)),
        None,
        compute_available_size(Orientation::Horizontal, &area, panel, insets),
        1.0,
    );
    assert_eq!(
        compute_desired_size(Orientation::Horizontal, &geometry, insets),
        94
    );
    let boundary = resize_text_area(
        &m,
        Orientation::Horizontal,
        &area,
        panel,
        insets,
        Some(("Hi", &font)),
        None,
        1.0,
    );
    assert!(boundary.changed);
    assert_eq!(boundary.width, 94, "a 6 px shrink must be applied");

    // Current width 100, desired 93: a 7 px shrink is applied.
    let insets = insets_for_desired_width(&m, &font, "Hi", 93);
    let geometry = compute_text_geometry(
        &m,
        Some(("Hi", &font)),
        None,
        compute_available_size(Orientation::Horizontal, &area, panel, insets),
        1.0,
    );
    assert_eq!(
        compute_desired_size(Orientation::Horizontal, &geometry, insets),
        93
    );
    let applied = resize_text_area(
        &m,
        Orientation::Horizontal,
        &area,
        panel,
        insets,
        Some(("Hi", &font)),
        None,
        1.0,
    );
    assert!(applied.changed);
    assert_eq!(applied.width, 93);
    assert_eq!(applied.line1_posy, Some((40 - geometry.line1_height) / 2));
    assert_eq!(applied.line2_posy, None);
}

#[test]
fn vertical_resize_always_applies() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let insets = TextInsets::default();
    let panel = TextSize {
        width: 500,
        height: 1000,
    };

    // Desired height is the measured line height; shrink and grow both apply
    // even when the difference is under 6 px.
    let line_height = m.measure(&font, "Hello", 200, 1000, false, 1.0).1;
    assert!(line_height > 0);
    let shrink_area = AreaGeom::new(0, 0, 200, line_height + 4);
    let shrunk = resize_text_area(
        &m,
        Orientation::Vertical,
        &shrink_area,
        panel,
        insets,
        Some(("Hello", &font)),
        None,
        1.0,
    );
    assert!(shrunk.changed);
    assert_eq!(shrunk.height, line_height);
    assert_eq!(shrunk.width, 200);
    assert_eq!(shrunk.line1_posy, Some((line_height - line_height) / 2));

    let grow_area = AreaGeom::new(0, 0, 200, line_height - 4);
    let grown = resize_text_area(
        &m,
        Orientation::Vertical,
        &grow_area,
        panel,
        insets,
        Some(("Hello", &font)),
        None,
        1.0,
    );
    assert!(grown.changed);
    assert_eq!(grown.height, line_height);
    assert_eq!(grown.line1_posy, Some((line_height - line_height) / 2));
}

#[test]
fn unchanged_size_reports_no_positions() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let insets = insets_for_desired_width(&m, &font, "Hi", 96);
    let panel = TextSize {
        width: 1000,
        height: 100,
    };
    let area = AreaGeom::new(0, 0, 96, 40);
    let geometry = compute_text_geometry(
        &m,
        Some(("Hi", &font)),
        None,
        compute_available_size(Orientation::Horizontal, &area, panel, insets),
        1.0,
    );
    assert_eq!(
        compute_desired_size(Orientation::Horizontal, &geometry, insets),
        96
    );

    let result = resize_text_area(
        &m,
        Orientation::Horizontal,
        &area,
        panel,
        insets,
        Some(("Hi", &font)),
        None,
        1.0,
    );
    assert!(!result.changed);
    assert_eq!(result.width, 96);
    assert_eq!(result.height, 40);
    assert_eq!(
        result.line1_posy, None,
        "C leaves the previous line positions untouched"
    );
    assert_eq!(result.line2_posy, None);
}

#[test]
fn line_positions_single_line() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let insets = TextInsets::default();
    let panel = TextSize {
        width: 1000,
        height: 100,
    };
    let area = AreaGeom::new(0, 0, 10, 40);

    let height = m.measure(&font, "Hello", 1000, 40, false, 1.0).1;
    let result = resize_text_area(
        &m,
        Orientation::Horizontal,
        &area,
        panel,
        insets,
        Some(("Hello", &font)),
        None,
        1.0,
    );
    assert!(result.changed);
    assert_eq!(result.height, 40);
    assert_eq!(result.line1_posy, Some((40 - height) / 2));
    assert_eq!(result.line2_posy, None);
}

#[test]
fn line_positions_two_lines() {
    let m = TextMetrics::new();
    let font1 = FontSpec::parse("Sans 10");
    let font2 = FontSpec::parse("Sans 14");
    let insets = TextInsets::default();
    let panel = TextSize {
        width: 1000,
        height: 100,
    };
    let area = AreaGeom::new(0, 0, 10, 50);
    let available = compute_available_size(Orientation::Horizontal, &area, panel, insets);
    let geometry = compute_text_geometry(
        &m,
        Some(("Hello", &font1)),
        Some(("World", &font2)),
        available,
        1.0,
    );

    let result = resize_text_area(
        &m,
        Orientation::Horizontal,
        &area,
        panel,
        insets,
        Some(("Hello", &font1)),
        Some(("World", &font2)),
        1.0,
    );
    let expected_line1 = (50 - geometry.line1_height) / 2 - geometry.line2_height / 2;
    assert!(result.changed);
    assert_eq!(result.height, 50);
    assert_eq!(result.line1_posy, Some(expected_line1));
    assert_eq!(
        result.line2_posy,
        Some(expected_line1 + geometry.line1_height),
        "line 2 must start right after line 1"
    );
}

#[test]
fn inner_size_uses_axis_borders_and_drawing_stays_inside() {
    let area = AreaGeom::new(0, 0, 100, 40);
    assert_eq!(
        compute_inner_size(&area, 2, 3, 10, 14),
        TextSize {
            width: 100 - 2 * 2 - 10,
            height: 40 - 2 * 3 - 14
        }
    );

    let font = FontSpec::parse("Sans 10");
    let mut surface = render_surface(100, 40);
    {
        let cr = Context::new(&surface).unwrap();
        draw_text_area(
            &cr,
            &area,
            Some(("Hello", &font)),
            None,
            Color::rgb8(255, 255, 255),
            2,
            3,
            10,
            14,
            5,
            0,
            true,
            false,
            1.0,
            false,
        );
    }
    let painted = ink(&mut surface);
    assert!(painted.pixels > 0, "expected ink, got {painted:?}");
    let (min_x, min_y, max_x, max_y) = painted.bounds().unwrap();
    assert!(min_x >= 0 && min_y >= 0 && max_x < 100 && max_y < 40);

    // A vertical border larger than the area yields a negative inner height;
    // the clip must still keep all ink inside the area.
    let mut clipped = render_surface(100, 40);
    {
        let cr = Context::new(&clipped).unwrap();
        draw_text_area(
            &cr,
            &area,
            Some(("Hello", &font)),
            None,
            Color::rgb8(255, 255, 255),
            0,
            0,
            0,
            100,
            0,
            0,
            true,
            false,
            1.0,
            false,
        );
    }
    if let Some((min_x, min_y, max_x, max_y)) = ink(&mut clipped).bounds() {
        assert!(min_x >= 0 && min_y >= 0 && max_x < 100 && max_y < 40);
    }
}

#[test]
fn draws_two_lines() {
    let font = FontSpec::parse("Sans 10");
    let mut surface = render_surface(120, 60);
    {
        let cr = Context::new(&surface).unwrap();
        draw_text_area(
            &cr,
            &AreaGeom::new(0, 0, 120, 60),
            Some(("Hello", &font)),
            Some(("World", &font)),
            Color::rgb8(255, 255, 255),
            0,
            0,
            0,
            0,
            4,
            30,
            true,
            false,
            1.0,
            false,
        );
    }
    let painted = ink(&mut surface);
    assert!(painted.pixels > 10, "expected two lines of ink");
    let (_min_x, min_y, _max_x, max_y) = painted.bounds().unwrap();
    assert!(min_y < 20, "line 1 missing: y={min_y}..{max_y}");
    assert!(max_y > 25, "line 2 missing: y={min_y}..{max_y}");
}

#[test]
fn draws_area_local_without_adding_origin() {
    let font = FontSpec::parse("Sans 10");
    let area = AreaGeom::new(50, 30, 60, 30);
    let render = |translate: bool| {
        let mut surface = render_surface(200, 100);
        {
            let cr = Context::new(&surface).unwrap();
            if translate {
                // C callers translate to the area origin before drawing.
                cr.translate(50.0, 30.0);
            }
            draw_text_area(
                &cr,
                &area,
                Some(("Hi", &font)),
                None,
                Color::rgb8(255, 255, 255),
                0,
                0,
                0,
                0,
                4,
                0,
                true,
                false,
                1.0,
                false,
            );
        }
        ink(&mut surface)
    };

    // No translation: AreaGeom::x/y must be ignored, so the glyphs stay near
    // the local origin instead of jumping to (50, 30).
    let local = render(false);
    assert!(
        local.pixels > 0,
        "text vanished: area-local drawing must not add area.x/y"
    );
    let (min_x, min_y, max_x, max_y) = local.bounds().unwrap();
    assert!(
        min_x >= 0 && min_y >= 0 && max_x < 50 && max_y < 30,
        "area origin leaked into local drawing: {min_x},{min_y}..{max_x},{max_y}"
    );

    // With the C-style translation the ink appears inside the translated area,
    // not at a second origin offset.
    let translated = render(true);
    assert!(translated.pixels > 0, "translated text vanished");
    let (min_x, min_y, max_x, max_y) = translated.bounds().unwrap();
    assert!(min_x >= 50 && min_y >= 30 && max_x < 110 && max_y < 60);
}

#[test]
fn zero_and_small_areas_do_not_bleed() {
    let font = FontSpec::parse("Sans 20");
    for (width, height) in [(0, 0), (-5, -5), (10, 10)] {
        let mut surface = render_surface(60, 60);
        {
            let cr = Context::new(&surface).unwrap();
            draw_text_area(
                &cr,
                &AreaGeom::new(0, 0, width, height),
                Some(("MMMM", &font)),
                None,
                Color::rgb8(255, 255, 255),
                0,
                0,
                0,
                0,
                0,
                0,
                true,
                false,
                1.0,
                false,
            );
        }
        let painted = ink(&mut surface);
        if width <= 0 || height <= 0 {
            assert_eq!(painted.pixels, 0, "area {width}x{height} must be empty");
        } else if let Some((min_x, min_y, max_x, max_y)) = painted.bounds() {
            assert!(
                min_x >= 0 && min_y >= 0 && max_x < width && max_y < height,
                "area {width}x{height} bled to {min_x},{min_y}..{max_x},{max_y}"
            );
        }
    }
}

#[test]
fn draw_paints_ink() {
    let font = FontSpec::parse("Sans 10");
    let mut surface = render_surface(100, 40);
    {
        let cr = Context::new(&surface).unwrap();
        draw_text_area(
            &cr,
            &AreaGeom::new(0, 0, 100, 40),
            Some(("Hello", &font)),
            None,
            Color::rgb8(255, 255, 255),
            0,
            0,
            0,
            0,
            0,
            0,
            true,
            false,
            1.0,
            false,
        );
    }
    let painted = ink(&mut surface);
    assert!(painted.pixels > 10, "expected glyph ink, got {painted:?}");
    assert!(painted.max_red > 0);
}

#[test]
fn shadow_paints_black_around_glyphs() {
    let font = FontSpec::parse("Sans 10");
    let mut surface = render_surface(100, 40);
    {
        let cr = Context::new(&surface).unwrap();
        draw_text_area(
            &cr,
            &AreaGeom::new(0, 0, 100, 40),
            Some(("Hello", &font)),
            None,
            Color::TRANSPARENT,
            0,
            0,
            0,
            0,
            0,
            0,
            true,
            true,
            1.0,
            false,
        );
    }
    let painted = ink(&mut surface);
    assert!(painted.pixels > 10, "expected shadow ink, got {painted:?}");
    assert_eq!(
        (painted.max_red, painted.max_green, painted.max_blue),
        (0, 0, 0),
        "shadow must be black"
    );

    // Without the shadow a transparent text color leaves nothing behind.
    let mut plain = render_surface(100, 40);
    {
        let cr = Context::new(&plain).unwrap();
        draw_text_area(
            &cr,
            &AreaGeom::new(0, 0, 100, 40),
            Some(("Hello", &font)),
            None,
            Color::TRANSPARENT,
            0,
            0,
            0,
            0,
            0,
            0,
            true,
            false,
            1.0,
            false,
        );
    }
    assert_eq!(ink(&mut plain).pixels, 0);
}

#[test]
fn markup_colors_are_preserved_and_shadow_stays_black() {
    let font = FontSpec::parse("Sans 20");
    let markup = "<span foreground=\"red\">MMMM</span>";
    let area = AreaGeom::new(0, 0, 160, 60);

    let mut with_shadow = render_surface(160, 60);
    {
        let cr = Context::new(&with_shadow).unwrap();
        draw_text_area(
            &cr,
            &area,
            Some((markup, &font)),
            None,
            Color::rgb8(0, 255, 0),
            0,
            0,
            0,
            0,
            8,
            0,
            true,
            true,
            1.0,
            true,
        );
    }
    let shadowed = ink(&mut with_shadow);
    assert!(
        shadowed.pixels > 10,
        "expected markup glyph ink, got {shadowed:?}"
    );
    assert!(
        shadowed.max_red > 0,
        "main markup foreground must be preserved: {shadowed:?}"
    );
    assert_eq!(
        shadowed.max_green, 0,
        "supplied green must not override markup red: {shadowed:?}"
    );
    assert!(
        shadowed.black_pixels > 0,
        "the separate shadow layout must paint black pixels: {shadowed:?}"
    );

    let mut without_shadow = render_surface(160, 60);
    {
        let cr = Context::new(&without_shadow).unwrap();
        draw_text_area(
            &cr,
            &area,
            Some((markup, &font)),
            None,
            Color::rgb8(0, 255, 0),
            0,
            0,
            0,
            0,
            8,
            0,
            true,
            false,
            1.0,
            true,
        );
    }
    let plain = ink(&mut without_shadow);
    assert!(
        plain.max_red > 0,
        "markup must stay red without a shadow: {plain:?}"
    );
    assert_eq!(
        plain.max_green, 0,
        "supplied green must not override markup red: {plain:?}"
    );
    assert_eq!(plain.black_pixels, 0, "no shadow was requested: {plain:?}");
}

#[test]
fn markup_without_colors_uses_supplied_color() {
    let font = FontSpec::parse("Sans 20");
    let mut surface = render_surface(160, 60);
    {
        let cr = Context::new(&surface).unwrap();
        draw_text_area(
            &cr,
            &AreaGeom::new(0, 0, 160, 60),
            Some(("<b>MMMM</b>", &font)),
            None,
            Color::rgb8(0, 255, 0),
            0,
            0,
            0,
            0,
            0,
            0,
            true,
            false,
            1.0,
            true,
        );
    }
    let painted = ink(&mut surface);
    assert!(
        painted.pixels > 10,
        "expected markup glyph ink, got {painted:?}"
    );
    assert!(
        painted.max_green > 0,
        "supplied color must apply when markup has no color attributes: {painted:?}"
    );
    assert_eq!(
        painted.max_red, 0,
        "supplied green must not contain red: {painted:?}"
    );
    assert_eq!(
        painted.black_pixels, 0,
        "no shadow was requested: {painted:?}"
    );
}

#[test]
fn two_line_markup_with_shadow_keeps_colors_and_black_shadow() {
    let font = FontSpec::parse("Sans 20");
    let mut surface = render_surface(180, 70);
    {
        let cr = Context::new(&surface).unwrap();
        draw_text_area(
            &cr,
            &AreaGeom::new(0, 0, 180, 70),
            Some(("<span foreground=\"red\">AAAA</span>", &font)),
            Some(("BBBB", &font)),
            Color::rgb8(0, 255, 0),
            0,
            0,
            0,
            0,
            2,
            32,
            true,
            true,
            1.0,
            true,
        );
    }
    let painted = ink(&mut surface);
    assert!(
        painted.max_red > 0,
        "line 1 markup red must survive: {painted:?}"
    );
    assert!(
        painted.max_green > 0,
        "line 2 must use the supplied green: {painted:?}"
    );
    assert!(
        painted.black_pixels > 0,
        "both shadow layouts must be black: {painted:?}"
    );
}

#[test]
fn draw_preserves_cairo_state_and_discards_path() {
    let font = FontSpec::parse("Sans 10");
    let surface = render_surface(100, 40);
    let cr = Context::new(&surface).unwrap();
    cr.set_operator(Operator::Multiply);
    cr.set_source_rgba(0.1, 0.2, 0.3, 0.4);
    cr.set_line_width(7.0);
    cr.rectangle(70.0, 5.0, 20.0, 20.0);
    cr.clip();
    // A caller path: cairo save/restore does not save paths, and draw_text_area
    // starts with new_path, so it must be gone afterwards.
    cr.rectangle(1.0, 2.0, 3.0, 4.0);

    draw_text_area(
        &cr,
        &AreaGeom::new(0, 0, 100, 40),
        Some(("Hello", &font)),
        None,
        Color::rgb8(255, 255, 255),
        0,
        0,
        0,
        0,
        0,
        0,
        true,
        false,
        1.0,
        false,
    );

    assert_eq!(cr.operator(), Operator::Multiply);
    let source = SolidPattern::try_from(cr.source()).unwrap();
    let (red, green, blue, alpha) = source.rgba().unwrap();
    assert!((red - 0.1).abs() < 1e-12);
    assert!((green - 0.2).abs() < 1e-12);
    assert!((blue - 0.3).abs() < 1e-12);
    assert!((alpha - 0.4).abs() < 1e-12);
    assert_eq!(cr.line_width(), 7.0);
    let (x1, y1, x2, y2) = cr.clip_extents().unwrap();
    assert!((x1 - 70.0).abs() < 1e-9);
    assert!((y1 - 5.0).abs() < 1e-9);
    assert!((x2 - 90.0).abs() < 1e-9);
    assert!((y2 - 25.0).abs() < 1e-9);
    assert_eq!(cr.copy_path().unwrap().iter().count(), 0);

    // A caller Operator::Source must not leak into the glyph drawing: with an
    // opaque background, the pixels must match a caller-Over draw exactly.
    let mut over = render_text_with_caller_operator(Operator::Over);
    let mut source = render_text_with_caller_operator(Operator::Source);
    let over_ink = ink(&mut over);
    assert!(
        over_ink.max_green > 0,
        "white glyphs must have drawn over the red background"
    );
    assert_eq!(
        over.data().unwrap().to_vec(),
        source.data().unwrap().to_vec(),
        "draw_text_area must force Operator::Over"
    );
    let mut multiply = render_text_with_caller_operator(Operator::Multiply);
    assert_eq!(
        over.data().unwrap().to_vec(),
        multiply.data().unwrap().to_vec(),
        "draw_text_area must force Operator::Over (Multiply)"
    );
}

#[test]
fn sans_zero_and_invalid_font_are_safe() {
    let m = TextMetrics::new();
    for raw in ["Sans 0", "NoSuchFontFamily 12", ""] {
        let font = FontSpec::parse(raw);
        let (width, height) = m.measure(&font, "Hello", 200, 100, false, 1.0);
        assert!(
            width >= 0 && height >= 0,
            "{raw:?} produced {width}x{height}"
        );
    }

    let font = FontSpec::parse("Sans 0");
    let surface = render_surface(100, 40);
    {
        let cr = Context::new(&surface).unwrap();
        draw_text_area(
            &cr,
            &AreaGeom::new(0, 0, 100, 40),
            Some(("Hello", &font)),
            None,
            Color::rgb8(255, 255, 255),
            0,
            0,
            0,
            0,
            0,
            0,
            true,
            false,
            1.0,
            false,
        );
    }
}

#[test]
fn extreme_insets_saturate_without_panicking() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    let insets = TextInsets {
        padding_xlr: i32::MAX,
        padding_y: i32::MAX,
        border_h: i32::MAX,
        border_v: i32::MAX,
    };
    let area = AreaGeom::new(0, 0, 100, 40);
    let panel = TextSize {
        width: 200,
        height: 100,
    };

    let horizontal = compute_available_size(Orientation::Horizontal, &area, panel, insets);
    assert_eq!(horizontal.height, i32::MIN);
    let vertical = compute_available_size(Orientation::Vertical, &area, panel, insets);
    assert_eq!(vertical.width, i32::MIN);

    let geometry = compute_text_geometry(&m, Some(("Hello", &font)), None, horizontal, 1.0);
    assert_eq!(
        compute_desired_size(Orientation::Horizontal, &geometry, insets),
        i32::MAX
    );
    let resized = resize_text_area(
        &m,
        Orientation::Horizontal,
        &area,
        panel,
        insets,
        Some(("Hello", &font)),
        None,
        1.0,
    );
    assert!(resized.changed);
    assert_eq!(resized.width, i32::MAX);

    assert_eq!(
        compute_inner_size(&area, i32::MAX, i32::MAX, i32::MAX, i32::MAX),
        TextSize {
            width: i32::MIN,
            height: i32::MIN
        }
    );

    let mut surface = render_surface(100, 40);
    {
        let cr = Context::new(&surface).unwrap();
        draw_text_area(
            &cr,
            &area,
            Some(("Hello", &font)),
            None,
            Color::rgb8(255, 255, 255),
            i32::MAX,
            i32::MAX,
            i32::MAX,
            i32::MAX,
            0,
            0,
            true,
            false,
            1.0,
            false,
        );
    }
    if let Some((min_x, min_y, max_x, max_y)) = ink(&mut surface).bounds() {
        assert!(min_x >= 0 && min_y >= 0 && max_x < 100 && max_y < 40);
    }
}

#[test]
fn invalid_markup_falls_back_to_plain() {
    let m = TextMetrics::new();
    let font = FontSpec::parse("Sans 10");
    for text in ["<b>unclosed", "<span foreground=red>unclosed"] {
        let plain = m.measure(&font, text, 500, 100, false, 1.0);
        let broken = m.measure(&font, text, 500, 100, true, 1.0);
        assert_eq!(broken, plain, "invalid markup {text:?}");
    }
    let text = "<span foreground=red>unclosed";

    let mut surface = render_surface(200, 40);
    {
        let cr = Context::new(&surface).unwrap();
        draw_text_area(
            &cr,
            &AreaGeom::new(0, 0, 200, 40),
            Some((text, &font)),
            None,
            Color::rgb8(255, 255, 255),
            0,
            0,
            0,
            0,
            0,
            0,
            true,
            false,
            1.0,
            true,
        );
    }
    assert!(ink(&mut surface).pixels > 0);

    // C drops the shadow layout when markup parsing fails: literal main text
    // but no black shadow ink.
    let mut with_shadow = render_surface(200, 40);
    {
        let cr = Context::new(&with_shadow).unwrap();
        draw_text_area(
            &cr,
            &AreaGeom::new(0, 0, 200, 40),
            Some((text, &font)),
            None,
            Color::rgb8(255, 255, 255),
            0,
            0,
            0,
            0,
            0,
            0,
            true,
            true,
            1.0,
            true,
        );
    }
    let shadowed = ink(&mut with_shadow);
    assert!(shadowed.pixels > 0, "literal main text must still draw");
    assert_eq!(
        shadowed.black_pixels, 0,
        "invalid markup must drop the shadow layout: {shadowed:?}"
    );
}
