//! Pixel tests for background, border and gradient rendering.

use cairo::{Context, Format, ImageSurface, Operator, SolidPattern};
use tint2_config::{
    Background, BorderSides, Color, ColorStop, Element, Gradient, GradientKind, Offset,
    SizeVariable,
};
use tint2_render::background::{
    AreaGeom, MouseState, draw_background, draw_background_with_effects, draw_rect,
    draw_rect_on_sides,
};
use tint2_render::gradient::{GradientRef, compute_control_point_offset, draw_gradient};
use tint2_render::surface::{clear_transparent, copy_background_from_panel};

/// Reads an ARGB32 pixel as `(r, g, b, a)`.
///
/// cairo's ARGB32 format stores a native-endian `0xAARRGGBB` word, which is
/// BGR byte order on little-endian machines, and `ImageSurface::data` needs a
/// mutable surface; hence the word decode and `&mut` receiver.
fn pixel(surface: &mut ImageSurface, x: i32, y: i32) -> (u8, u8, u8, u8) {
    surface.flush();
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let offset = y as usize * stride + x as usize * 4;
    let word = u32::from_ne_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ]);
    (
        ((word >> 16) & 0xff) as u8,
        ((word >> 8) & 0xff) as u8,
        (word & 0xff) as u8,
        ((word >> 24) & 0xff) as u8,
    )
}

#[test]
fn solid_fill_and_border_are_drawn_inside() {
    let mut surface = ImageSurface::create(Format::ARgb32, 20, 20).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let bg = Background::test_solid(Color::rgb8(255, 0, 0).with_alpha(1.0), 2);
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 20, 20),
            &bg,
            MouseState::Normal,
            None,
            &[],
        );
    }
    assert_eq!(pixel(&mut surface, 10, 10), (255, 0, 0, 255));
    assert_eq!(pixel(&mut surface, 1, 10).3, 0); // outside the 2 px border inset
}

#[test]
fn rounded_corner_is_transparent() {
    let mut surface = ImageSurface::create(Format::ARgb32, 40, 40).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::rgb8(0, 200, 0).with_alpha(1.0), 0);
        bg.radius = 10;
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 40, 40),
            &bg,
            MouseState::Normal,
            None,
            &[],
        );
    }
    assert_eq!(pixel(&mut surface, 0, 0).3, 0);
    assert_eq!(pixel(&mut surface, 20, 20), (0, 200, 0, 255));
}

#[test]
fn gradient_vertical_goes_top_to_bottom() {
    let mut surface = ImageSurface::create(Format::ARgb32, 10, 20).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let gradient = Gradient::test_vertical(
            Color::rgb8(0, 0, 0).with_alpha(1.0),
            Color::rgb8(255, 255, 255).with_alpha(1.0),
        );
        draw_gradient(&cr, &AreaGeom::new(0, 0, 10, 20), &gradient, 0, 0, 10, 10);
    }
    assert!(pixel(&mut surface, 5, 0).0 < 16);
    assert!(pixel(&mut surface, 5, 19).0 > 239);
}

#[test]
fn border_top_side_only_strokes_top_edge() {
    let mut surface = ImageSurface::create(Format::ARgb32, 20, 20).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::TRANSPARENT, 2);
        bg.border = Color::rgb8(255, 0, 0);
        bg.border_mask = BorderSides::TOP;
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 20, 20),
            &bg,
            MouseState::Normal,
            None,
            &[],
        );
    }
    // The 2 px stroke is centered on y = 1, so rows 0 and 1 are covered.
    assert_eq!(pixel(&mut surface, 10, 0), (255, 0, 0, 255));
    assert_eq!(pixel(&mut surface, 10, 1).3, 255);
    assert_eq!(pixel(&mut surface, 10, 2).3, 0);
    assert_eq!(pixel(&mut surface, 0, 10).3, 0);
    assert_eq!(pixel(&mut surface, 19, 10).3, 0);
    assert_eq!(pixel(&mut surface, 10, 19).3, 0);
}

#[test]
fn hover_and_pressed_pick_state_colors() {
    let mut bg = Background::test_solid(Color::rgb8(255, 0, 0), 0);
    bg.fill_hover = Color::rgb8(0, 255, 0);
    bg.fill_pressed = Color::rgb8(0, 0, 255);

    for (state, expected) in [
        (MouseState::Normal, (255, 0, 0, 255)),
        (MouseState::Over, (0, 255, 0, 255)),
        (MouseState::Down, (0, 0, 255, 255)),
    ] {
        let mut surface = ImageSurface::create(Format::ARgb32, 10, 10).unwrap();
        {
            let cr = Context::new(&surface).unwrap();
            draw_background(&cr, &AreaGeom::new(0, 0, 10, 10), &bg, state, None, &[]);
        }
        assert_eq!(pixel(&mut surface, 5, 5), expected, "state {state:?}");
    }
}

#[test]
fn content_tint_blends_into_fill() {
    let mut surface = ImageSurface::create(Format::ARgb32, 10, 10).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::rgb8(255, 255, 255), 0);
        bg.fill_content_tint_weight = 1.0;
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 10, 10),
            &bg,
            MouseState::Normal,
            Some(Color::rgb8(0, 0, 255)),
            &[],
        );
    }
    assert_eq!(pixel(&mut surface, 5, 5), (0, 0, 255, 255));
}

#[test]
fn gradient_horizontal_goes_left_to_right() {
    let mut surface = ImageSurface::create(Format::ARgb32, 20, 10).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut gradient = Gradient::new(GradientKind::Horizontal);
        gradient.start_color = Color::rgb8(0, 0, 0);
        gradient.end_color = Color::rgb8(255, 255, 255);
        draw_gradient(&cr, &AreaGeom::new(0, 0, 20, 10), &gradient, 0, 0, 20, 10);
    }
    assert!(pixel(&mut surface, 0, 5).0 < 16);
    assert!(pixel(&mut surface, 19, 5).0 > 239);
}

#[test]
fn gradient_radial_is_centered() {
    let mut surface = ImageSurface::create(Format::ARgb32, 20, 20).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut gradient = Gradient::new(GradientKind::Radial);
        gradient.start_color = Color::rgb8(0, 0, 0);
        gradient.end_color = Color::rgb8(255, 255, 255);
        draw_gradient(&cr, &AreaGeom::new(0, 0, 20, 20), &gradient, 0, 0, 20, 20);
    }
    assert!(pixel(&mut surface, 10, 10).0 < 40);
    assert!(pixel(&mut surface, 0, 0).0 > 220);
}

#[test]
fn background_gradient_covers_fill() {
    let mut surface = ImageSurface::create(Format::ARgb32, 10, 20).unwrap();
    let area = AreaGeom::new(0, 0, 10, 20);
    let gradient = Gradient::test_vertical(
        Color::rgb8(0, 0, 0).with_alpha(1.0),
        Color::rgb8(255, 255, 255).with_alpha(1.0),
    );
    let reference = GradientRef {
        class: &gradient,
        area,
        parent: area,
        panel: area,
    };
    {
        let cr = Context::new(&surface).unwrap();
        let bg = Background::test_solid(Color::rgb8(255, 0, 0), 0);
        draw_background(&cr, &area, &bg, MouseState::Normal, None, &[reference]);
    }
    assert!(pixel(&mut surface, 5, 0).0 < 16);
    assert!(pixel(&mut surface, 5, 19).0 > 239);
}

#[test]
fn clear_transparent_zeroes_pixels() {
    let mut surface = ImageSurface::create(Format::ARgb32, 8, 8).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        cr.set_source_rgba(1.0, 0.0, 0.0, 1.0);
        cr.paint().unwrap();
        clear_transparent(&cr, 8, 8);
    }
    for (x, y) in [(0, 0), (4, 4), (7, 7)] {
        assert_eq!(pixel(&mut surface, x, y), (0, 0, 0, 0), "pixel ({x}, {y})");
    }
}

#[test]
fn tiny_and_zero_areas_do_not_panic() {
    let surface = ImageSurface::create(Format::ARgb32, 4, 4).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::rgb8(255, 0, 0), 3);
        bg.radius = 2;
        for area in [
            AreaGeom::new(0, 0, 0, 0),
            AreaGeom::new(0, 0, 1, 1),
            AreaGeom::new(0, 0, -2, 5),
        ] {
            draw_background(&cr, &area, &bg, MouseState::Normal, None, &[]);
        }
        draw_rect(&cr, 0.0, 0.0, 0.0, 0.0, 0.0);
        draw_rect(&cr, 0.0, 0.0, 4.0, 4.0, -3.0);
        cr.fill().unwrap();
    }
}

#[test]
fn negative_radius_is_handled_without_panicking() {
    let mut surface = ImageSurface::create(Format::ARgb32, 10, 10).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::rgb8(255, 0, 0), 2);
        bg.radius = -5;
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 10, 10),
            &bg,
            MouseState::Normal,
            None,
            &[],
        );
        draw_rect_on_sides(&cr, 1.0, 1.0, 8.0, 8.0, -2.0, BorderSides::LEFT);
        cr.stroke().unwrap();
    }
    // The fill radius is clamped to 0, so the inset fill is still painted.
    assert_eq!(pixel(&mut surface, 5, 5), (255, 0, 0, 255));
}

#[test]
fn fill_is_gated_on_normal_fill_alpha() {
    // Transparent normal fill plus an opaque hover color: C tests
    // `bg.fill_color.alpha`, so nothing is painted even in the Over state.
    let mut surface = ImageSurface::create(Format::ARgb32, 10, 10).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::TRANSPARENT, 0);
        bg.fill_hover = Color::rgb8(0, 255, 0);
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 10, 10),
            &bg,
            MouseState::Over,
            None,
            &[],
        );
    }
    assert_eq!(pixel(&mut surface, 5, 5), (0, 0, 0, 0));

    // Opaque normal fill: the gate passes and the hover color is the source.
    let mut surface = ImageSurface::create(Format::ARgb32, 10, 10).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::rgb8(255, 0, 0), 0);
        bg.fill_hover = Color::rgb8(0, 255, 0);
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 10, 10),
            &bg,
            MouseState::Over,
            None,
            &[],
        );
    }
    assert_eq!(pixel(&mut surface, 5, 5), (0, 255, 0, 255));
}

#[test]
fn transparent_normal_fill_is_painted_with_mouse_effects() {
    let mut surface = ImageSurface::create(Format::ARgb32, 10, 10).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::TRANSPARENT, 0);
        bg.fill_hover = Color::rgb8(0, 255, 0);
        draw_background_with_effects(
            &cr,
            &AreaGeom::new(0, 0, 10, 10),
            &bg,
            MouseState::Over,
            None,
            &[],
            true,
            true,
            false,
        );
    }
    assert_eq!(pixel(&mut surface, 5, 5), (0, 255, 0, 255));
}

#[test]
fn compute_control_point_offset_table() {
    let area = AreaGeom::new(10, 20, 100, 30);
    let parent = AreaGeom::new(30, 40, 300, 40);
    let panel = AreaGeom::new(0, 0, 500, 60);

    let cases = [
        (Element::Own, SizeVariable::Width, 1.0, 100.0),
        (Element::Own, SizeVariable::Left, 1.0, 0.0),
        (Element::Own, SizeVariable::Top, 2.0, 0.0),
        (Element::Parent, SizeVariable::Left, 1.0, 20.0),
        (Element::Parent, SizeVariable::Left, 0.5, 10.0),
        (Element::Parent, SizeVariable::Top, 1.0, 20.0),
        (Element::Parent, SizeVariable::Width, 2.0, 600.0),
        (Element::Parent, SizeVariable::CenterX, 1.0, 170.0),
        (Element::Parent, SizeVariable::CenterY, 1.0, 40.0),
        (Element::Panel, SizeVariable::Left, 1.0, -10.0),
        (Element::Panel, SizeVariable::Top, 1.0, -20.0),
        (Element::Panel, SizeVariable::Top, 2.0, -40.0),
        (Element::Panel, SizeVariable::Width, 1.0, 500.0),
        (Element::Panel, SizeVariable::Height, 1.0, 60.0),
        (Element::Panel, SizeVariable::CenterX, 1.0, 240.0),
        (Element::Panel, SizeVariable::CenterY, 1.0, 10.0),
    ];
    for (element, variable, multiplier, expected) in cases {
        let offset = Offset {
            constant: None,
            element,
            variable,
            multiplier,
        };
        let actual = compute_control_point_offset(&offset, &area, &parent, &panel);
        assert_eq!(
            actual, expected,
            "offset {variable:?} on {element:?} x{multiplier}"
        );
    }

    let radius = Offset {
        constant: None,
        element: Element::Own,
        variable: SizeVariable::Radius,
        multiplier: 1.0,
    };
    let expected_radius = (100.0_f64 * 100.0 + 30.0 * 30.0).sqrt() / 2.0;
    let actual_radius = compute_control_point_offset(&radius, &area, &parent, &panel);
    assert!(
        (actual_radius - expected_radius).abs() < 1e-9,
        "radius {actual_radius} != {expected_radius}"
    );

    let constant = Offset {
        constant: Some(7.5),
        ..Offset::default()
    };
    assert_eq!(
        compute_control_point_offset(&constant, &area, &parent, &panel),
        7.5
    );
}

#[test]
fn gradient_extra_stop_controls_middle_color() {
    let mut surface = ImageSurface::create(Format::ARgb32, 10, 20).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut gradient = Gradient::test_vertical(Color::rgb8(255, 0, 0), Color::rgb8(255, 0, 0));
        gradient.stops.push(ColorStop {
            color: Color::rgb8(0, 0, 255),
            offset: 0.5,
        });
        draw_gradient(&cr, &AreaGeom::new(0, 0, 10, 20), &gradient, 0, 0, 10, 20);
    }
    let top = pixel(&mut surface, 5, 0);
    assert!(top.0 > 223 && top.2 < 32, "top={top:?}");
    let middle = pixel(&mut surface, 5, 10);
    assert!(middle.0 < 32, "middle red={}", middle.0);
    assert!(middle.2 > 223, "middle blue={}", middle.2);
    let bottom = pixel(&mut surface, 5, 19);
    assert!(bottom.0 > 223 && bottom.2 < 32, "bottom={bottom:?}");
}

#[test]
fn later_background_gradient_wins() {
    let mut surface = ImageSurface::create(Format::ARgb32, 10, 20).unwrap();
    let area = AreaGeom::new(0, 0, 10, 20);
    let first = Gradient::test_vertical(Color::rgb8(0, 0, 0), Color::rgb8(255, 255, 255));
    let second = Gradient::test_vertical(Color::rgb8(0, 0, 255), Color::rgb8(0, 0, 255));
    let references = [
        GradientRef {
            class: &first,
            area,
            parent: area,
            panel: area,
        },
        GradientRef {
            class: &second,
            area,
            parent: area,
            panel: area,
        },
    ];
    {
        let cr = Context::new(&surface).unwrap();
        let bg = Background::test_solid(Color::rgb8(255, 0, 0), 0);
        draw_background(&cr, &area, &bg, MouseState::Normal, None, &references);
    }
    assert_eq!(pixel(&mut surface, 5, 0), (0, 0, 255, 255));
    assert_eq!(pixel(&mut surface, 5, 10), (0, 0, 255, 255));
}

#[test]
fn partial_mask_border_gates_corners_and_sides() {
    let mut surface = ImageSurface::create(Format::ARgb32, 20, 20).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::TRANSPARENT, 2);
        bg.border = Color::rgb8(255, 0, 0);
        bg.border_mask = BorderSides::TOP | BorderSides::RIGHT;
        bg.radius = 6;
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 20, 20),
            &bg,
            MouseState::Normal,
            None,
            &[],
        );
    }
    // Selected sides.
    assert_eq!(pixel(&mut surface, 10, 1), (255, 0, 0, 255));
    assert_eq!(pixel(&mut surface, 19, 10), (255, 0, 0, 255));
    // TOP|RIGHT meet, so the top-right corner is curved.
    assert_eq!(pixel(&mut surface, 18, 4), (255, 0, 0, 255));
    // Unselected sides and their corners are absent. (2,2) and (17,18) lie on
    // the would-be top-left and bottom-right arcs, so a stray corner curve
    // would paint them.
    assert_eq!(pixel(&mut surface, 0, 10).3, 0);
    assert_eq!(pixel(&mut surface, 10, 19).3, 0);
    assert_eq!(pixel(&mut surface, 2, 2).3, 0);
    assert_eq!(pixel(&mut surface, 17, 18).3, 0);
}

#[test]
fn none_content_tint_darkens_fill_and_border() {
    let mut surface = ImageSurface::create(Format::ARgb32, 10, 10).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::rgb8(255, 255, 255), 0);
        bg.fill_content_tint_weight = 1.0;
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 10, 10),
            &bg,
            MouseState::Normal,
            None,
            &[],
        );
    }
    assert_eq!(pixel(&mut surface, 5, 5), (0, 0, 0, 255));

    let mut surface = ImageSurface::create(Format::ARgb32, 10, 10).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::TRANSPARENT, 2);
        bg.border = Color::rgb8(255, 255, 255);
        bg.border_mask = BorderSides::TOP;
        bg.border_content_tint_weight = 1.0;
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 10, 10),
            &bg,
            MouseState::Normal,
            None,
            &[],
        );
    }
    assert_eq!(pixel(&mut surface, 5, 1), (0, 0, 0, 255));
}

#[test]
fn copy_background_maps_source_rectangle_and_restores_state() {
    let mut dest = ImageSurface::create(Format::ARgb32, 8, 8).unwrap();
    {
        let cr = Context::new(&dest).unwrap();
        cr.set_source_rgba(1.0, 0.0, 1.0, 1.0); // magenta sentinel
        cr.paint().unwrap();
    }

    // Non-uniform four-quadrant source: red, green / blue, yellow.
    let mut source = ImageSurface::create(Format::ARgb32, 8, 8).unwrap();
    {
        let cr = Context::new(&source).unwrap();
        for (x, y, rgba) in [
            (0.0, 0.0, (1.0, 0.0, 0.0, 1.0)),
            (4.0, 0.0, (0.0, 1.0, 0.0, 1.0)),
            (0.0, 4.0, (0.0, 0.0, 1.0, 1.0)),
            (4.0, 4.0, (1.0, 1.0, 0.0, 1.0)),
        ] {
            cr.set_source_rgba(rgba.0, rgba.1, rgba.2, rgba.3);
            cr.rectangle(x, y, 4.0, 4.0);
            cr.fill().unwrap();
        }
    }
    let source_2_3 = pixel(&mut source, 2, 3);
    let source_5_5 = pixel(&mut source, 5, 5);
    assert_ne!(source_2_3, source_5_5);

    {
        let cr = Context::new(&dest).unwrap();
        // Seed caller state and a path: the copy must restore the state and
        // discard the path (cairo save/restore does not include the path).
        cr.set_operator(Operator::Xor);
        cr.set_source_rgba(0.25, 0.5, 0.75, 0.5);
        cr.set_line_width(7.0);
        cr.rectangle(0.0, 0.0, 2.0, 2.0);
        assert!(cr.has_current_point().unwrap());

        copy_background_from_panel(&cr, &source, 2, 3, 4, 3);

        assert_eq!(cr.operator(), Operator::Xor);
        assert_eq!(cr.line_width(), 7.0);
        let pattern = SolidPattern::try_from(cr.source()).unwrap();
        assert_eq!(pattern.rgba().unwrap(), (0.25, 0.5, 0.75, 0.5));
        assert!(!cr.has_current_point().unwrap());
    }

    assert_eq!(pixel(&mut dest, 0, 0), source_2_3);
    assert_eq!(pixel(&mut dest, 3, 2), source_5_5);
    // x = 4 is outside the 4 px wide copied region.
    assert_eq!(pixel(&mut dest, 4, 0), (255, 0, 255, 255));
}

#[test]
fn copy_background_preserves_translucent_alpha() {
    let mut dest = ImageSurface::create(Format::ARgb32, 8, 8).unwrap();
    {
        let cr = Context::new(&dest).unwrap();
        cr.set_source_rgba(1.0, 0.0, 0.0, 1.0);
        cr.paint().unwrap();
    }
    let mut source = ImageSurface::create(Format::ARgb32, 8, 8).unwrap();
    {
        let cr = Context::new(&source).unwrap();
        cr.set_source_rgba(0.0, 1.0, 0.0, 0.5);
        cr.paint().unwrap();
    }
    let source_pixel = pixel(&mut source, 0, 0);
    assert!(
        (100..=155).contains(&source_pixel.3),
        "source must be translucent, got {source_pixel:?}"
    );
    {
        let cr = Context::new(&dest).unwrap();
        copy_background_from_panel(&cr, &source, 0, 0, 8, 8);
    }
    // Source operator semantics: the translucent source replaces the opaque
    // red destination instead of blending over it.
    assert_eq!(pixel(&mut dest, 0, 0), source_pixel);
    assert_eq!(pixel(&mut dest, 7, 7), source_pixel);
}

#[test]
fn translucent_border_does_not_show_fill_underneath() {
    let mut surface = ImageSurface::create(Format::ARgb32, 20, 20).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::rgb8(255, 0, 0), 2);
        bg.border = Color::rgb8(0, 0, 255).with_alpha(0.5);
        bg.radius = 0;
        draw_background(
            &cr,
            &AreaGeom::new(0, 0, 20, 20),
            &bg,
            MouseState::Normal,
            None,
            &[],
        );
    }
    // The fill radius is clamped to 0, so the red fill starts at the border
    // inset (x = 2) and cannot bleed under the translucent stroke.
    let border = pixel(&mut surface, 1, 10);
    assert_eq!(border.0, 0, "red fill bled under the border: {border:?}");
    assert!((120..=135).contains(&border.3), "alpha={}", border.3);
    assert_eq!(pixel(&mut surface, 10, 10), (255, 0, 0, 255));
}

#[test]
fn negative_radial_to_radius_does_not_stop_the_border() {
    let mut surface = ImageSurface::create(Format::ARgb32, 20, 20).unwrap();
    let area = AreaGeom::new(0, 0, 20, 20);
    let mut gradient = Gradient::new(GradientKind::Radial);
    gradient.start_color = Color::rgb8(0, 0, 255);
    gradient.end_color = Color::rgb8(0, 255, 0);
    gradient.to.offsets_r = vec![Offset {
        constant: Some(-5.0),
        ..Offset::default()
    }];
    let reference = GradientRef {
        class: &gradient,
        area,
        parent: area,
        panel: area,
    };
    {
        let cr = Context::new(&surface).unwrap();
        let mut bg = Background::test_solid(Color::TRANSPARENT, 2);
        bg.border = Color::rgb8(255, 0, 0);
        draw_background(&cr, &area, &bg, MouseState::Normal, None, &[reference]);
    }
    // cairo 1.18.6 sanitizes a negative radial end radius instead of setting
    // the pattern to INVALID_RADIUS (verified with cairo_pattern_status), so
    // fill_gradient_path's set_source guard is not reached. This locks that a
    // pathological radius still leaves the border pass working and the
    // gradient (sanitized) covering the fill path.
    assert_eq!(pixel(&mut surface, 0, 10), (255, 0, 0, 255));
    assert_eq!(pixel(&mut surface, 10, 0), (255, 0, 0, 255));
    let center = pixel(&mut surface, 10, 10);
    assert_eq!(center.3, 255);
    assert!(
        center.2 > 200,
        "expected radial start color, got {center:?}"
    );
}

#[test]
fn top_absent_path_uses_the_c_rel_move_y_quirk() {
    let mut surface = ImageSurface::create(Format::ARgb32, 20, 20).unwrap();
    {
        let cr = Context::new(&surface).unwrap();
        cr.set_line_width(2.0);
        cr.set_source_rgba(1.0, 0.0, 0.0, 1.0);
        // C's missing-TOP `rel_move_to(w - 2r, y)` moves by y = 2 here, so the
        // right line runs from (11, 4) to (11, 14), not from (11, 2).
        draw_rect_on_sides(&cr, 1.0, 2.0, 10.0, 10.0, 0.0, BorderSides::RIGHT);
        cr.stroke().unwrap();
    }
    assert_eq!(pixel(&mut surface, 11, 3).3, 0);
    assert_eq!(pixel(&mut surface, 11, 13).3, 255);
}
