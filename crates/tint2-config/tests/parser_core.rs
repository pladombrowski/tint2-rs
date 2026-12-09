//! Core config parser behavior: backgrounds, gradients, panel, taskbar, task.

use tint2_config::{
    Alignment, Asb, BorderSides, Color, Config, ConfigError, GradientKind, Layer, MonitorSelection,
    Position, StrutPolicy, TaskState, TaskbarMode, TaskbarSort, parse_str,
};

#[test]
fn backgrounds_start_at_rounded_and_inherit_states() {
    let mut c = Config::default_tint2();
    let r = parse_str(
        &mut c,
        "rounded = 5\nbackground_color = #112233 40\nrounded = 2\n",
    );
    assert!(r.is_ok());
    assert_eq!(c.backgrounds.len(), 3); // built-in + 2
    assert_eq!(c.backgrounds[1].radius, 5);
    assert_eq!(c.backgrounds[1].fill.rgb8_tuple(), (0x11, 0x22, 0x33));
    assert!((c.backgrounds[1].fill.alpha - 0.4).abs() < 1e-9);
    assert_eq!(c.backgrounds[1].fill_hover, c.backgrounds[1].fill);
    // Inheritance happens only when the next `rounded` opens a background;
    // it copies values but leaves the explicit-configuration flags false.
    assert_eq!(c.backgrounds[1].border_hover, c.backgrounds[1].border);
    assert_eq!(c.backgrounds[1].fill_pressed, c.backgrounds[1].fill_hover);
    assert_eq!(
        c.backgrounds[1].border_pressed,
        c.backgrounds[1].border_hover
    );
    assert!(!c.backgrounds[1].fill_hover_set);
    assert!(!c.backgrounds[1].border_hover_set);
    assert!(!c.backgrounds[1].fill_pressed_set);
    assert!(!c.backgrounds[1].border_pressed_set);
    // Border geometry is untouched by color inheritance.
    assert_eq!(c.backgrounds[1].border_mask, BorderSides::ALL);
    assert_eq!(c.backgrounds[1].border_width, 0);
    assert_eq!(c.backgrounds[2].radius, 2);
}

#[test]
fn gradients_and_stops_parse() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "gradient = radial\nstart_color = #000000 100\nend_color = #ffffff 0\ncolor_stop = 50 #ff0000 100\n",
    )
    .unwrap();
    assert_eq!(c.gradients.len(), 2);
    let g = &c.gradients[1];
    assert_eq!(g.kind, GradientKind::Radial);
    assert_eq!(g.stops.len(), 1);
    assert!((g.stops[0].offset - 0.5).abs() < 1e-9);
}

#[test]
fn panel_size_vertical_keeps_raw_tokens_until_finalize() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "panel_size = 100% 152\npanel_position = center left vertical\n",
    )
    .unwrap();
    assert_eq!(c.panel.width, 100);
    assert_eq!(c.panel.height, 152);
    assert!(c.panel.fractional_width);
    assert!(!c.panel.fractional_height);
    assert_eq!(c.panel.position, Position::CENTER | Position::LEFT);
    assert!(!c.panel.horizontal);
}

#[test]
fn panel_padding_third_value_is_spacing() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "panel_padding = 5 2 7\n").unwrap();
    assert_eq!(
        (c.panel.padding_xlr, c.panel.padding_y, c.panel.padding_x),
        (5, 2, 7)
    );
}

#[test]
fn parse_line_reexport_keeps_glib_rules() {
    use tint2_config::parser::parse_line;

    assert_eq!(parse_line("# key = value"), None);
    assert_eq!(parse_line("\nkey = value"), None);
    assert_eq!(parse_line("no equals sign"), None);
    assert_eq!(
        parse_line("  key  = a=b  \r\n"),
        Some(("key".to_owned(), "a=b".to_owned()))
    );
    assert_eq!(
        parse_line("\tkey\t=\tvalue\t"),
        Some(("key".to_owned(), "value".to_owned()))
    );
    assert_eq!(
        parse_line("=value"),
        Some((String::new(), "value".to_owned()))
    );
    assert_eq!(parse_line("key="), Some(("key".to_owned(), String::new())));
}

#[test]
fn unknown_keys_keep_c_message_and_file_order() {
    let mut c = Config::default_tint2();
    let r = parse_str(&mut c, "foo = 1\nbackground_color = #fff\nbar = 2\n").unwrap();

    assert_eq!(r.unknown_keys, ["foo", "bar"]);
    assert_eq!(r.warnings.len(), 2);
    assert_eq!(
        r.warnings[0],
        "tint2: invalid option \"foo\",\n  upgrade tint2 or correct your config file"
    );
    assert_eq!(
        r.warnings[1],
        "tint2: invalid option \"bar\",\n  upgrade tint2 or correct your config file"
    );
}

#[test]
fn border_sides_empty_mask_disables_width() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "rounded = 0\nborder_width = 4\nborder_sides = lR\n").unwrap();
    assert_eq!(
        c.backgrounds[1].border_mask,
        BorderSides::LEFT | BorderSides::RIGHT
    );
    assert_eq!(c.backgrounds[1].border_width, 4);

    parse_str(&mut c, "border_sides = xyz\n").unwrap();
    assert!(c.backgrounds[1].border_mask.is_empty());
    assert_eq!(c.backgrounds[1].border_width, 0);
}

#[test]
fn gradient_ids_clamp_and_stay_unchanged_when_invalid() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "gradient = vertical\nrounded = 5\n").unwrap();
    assert_eq!(c.gradients.len(), 2);

    parse_str(&mut c, "gradient_id = 5\n").unwrap();
    assert_eq!(c.backgrounds[1].gradient_ids[0], None);

    parse_str(&mut c, "gradient_id = 1\n").unwrap();
    assert_eq!(c.backgrounds[1].gradient_ids[0], Some(1));

    parse_str(&mut c, "gradient_id = -1\n").unwrap();
    assert_eq!(c.backgrounds[1].gradient_ids[0], Some(1));

    parse_str(&mut c, "hover_gradient_id = 0\npressed_gradient_id = 9\n").unwrap();
    assert_eq!(c.backgrounds[1].gradient_ids[1], Some(0));
    assert_eq!(c.backgrounds[1].gradient_ids[2], None);
}

#[test]
fn hover_and_pressed_colors_are_inherited_only_between_rounded() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "rounded = 0\nbackground_color = #111111 10\nborder_color = #222222 20\n\
         background_color_hover = #333333 30\nrounded = 0\n",
    )
    .unwrap();

    // Explicit hover stays; unset pressed inherits the (explicit) hover.
    assert_eq!(c.backgrounds[1].fill_hover.rgb8_tuple(), (0x33, 0x33, 0x33));
    assert_eq!(c.backgrounds[1].fill_pressed, c.backgrounds[1].fill_hover);
    // Unset hover on background 1 inherited its normal border color.
    assert_eq!(c.backgrounds[1].border_hover, c.backgrounds[1].border);
    assert_eq!(
        c.backgrounds[1].border_hover.rgb8_tuple(),
        (0x22, 0x22, 0x22)
    );
    assert_eq!(
        c.backgrounds[1].border_pressed,
        c.backgrounds[1].border_hover
    );
    // The new background starts fresh and keeps its transparent colors.
    assert_eq!(c.backgrounds[2].fill, Color::TRANSPARENT);
    assert_eq!(c.backgrounds[2].fill_hover, Color::TRANSPARENT);
    assert!(!c.backgrounds[2].fill_hover_set);
}

#[test]
fn explicit_hover_and_pressed_colors_survive_rounded() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "rounded = 0\nbackground_color = #112233 40\nborder_color = #445566 40\n\
         background_color_hover = #010203 10\nborder_color_hover = #040506 20\n\
         background_color_pressed = #070809 30\nborder_color_pressed = #0a0b0c 40\n\
         rounded = 0\n",
    )
    .unwrap();

    let bg = &c.backgrounds[1];
    assert_eq!(bg.fill.rgb8_tuple(), (0x11, 0x22, 0x33));
    assert_eq!(bg.border.rgb8_tuple(), (0x44, 0x55, 0x66));
    assert_eq!(bg.fill_hover.rgb8_tuple(), (0x01, 0x02, 0x03));
    assert!((bg.fill_hover.alpha - 0.1).abs() < 1e-9);
    assert_eq!(bg.border_hover.rgb8_tuple(), (0x04, 0x05, 0x06));
    assert!((bg.border_hover.alpha - 0.2).abs() < 1e-9);
    assert_eq!(bg.fill_pressed.rgb8_tuple(), (0x07, 0x08, 0x09));
    assert!((bg.fill_pressed.alpha - 0.3).abs() < 1e-9);
    assert_eq!(bg.border_pressed.rgb8_tuple(), (0x0a, 0x0b, 0x0c));
    assert!((bg.border_pressed.alpha - 0.4).abs() < 1e-9);
    assert!(bg.fill_hover_set);
    assert!(bg.border_hover_set);
    assert!(bg.fill_pressed_set);
    assert!(bg.border_pressed_set);

    // The background opened by the second `rounded` is untouched.
    let fresh = &c.backgrounds[2];
    assert_eq!(fresh.fill, Color::TRANSPARENT);
    assert_eq!(fresh.border, Color::TRANSPARENT);
    assert_eq!(fresh.fill_hover, Color::TRANSPARENT);
    assert_eq!(fresh.border_hover, Color::TRANSPARENT);
    assert_eq!(fresh.fill_pressed, Color::TRANSPARENT);
    assert_eq!(fresh.border_pressed, Color::TRANSPARENT);
    assert!(!fresh.fill_hover_set);
    assert!(!fresh.border_hover_set);
    assert!(!fresh.fill_pressed_set);
    assert!(!fresh.border_pressed_set);
}

#[test]
fn parse_state_resumes_from_last_background_across_calls() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "rounded = 0\nbackground_color_hover = #112233 40\n\
         border_color_hover = #445566 40\n",
    )
    .unwrap();

    // A second call reconstructs ParseState from the last background's
    // flags; the explicit hover colors must not be overwritten by the
    // inheritance that `rounded` performs.
    parse_str(&mut c, "rounded = 0\n").unwrap();

    assert_eq!(c.backgrounds[1].fill_hover.rgb8_tuple(), (0x11, 0x22, 0x33));
    assert!((c.backgrounds[1].fill_hover.alpha - 0.4).abs() < 1e-9);
    assert_eq!(
        c.backgrounds[1].border_hover.rgb8_tuple(),
        (0x44, 0x55, 0x66)
    );
    assert_eq!(c.backgrounds[2].fill_hover, Color::TRANSPARENT);
    assert_eq!(c.backgrounds[2].border_hover, Color::TRANSPARENT);
}

#[test]
fn tint_weights_clamp_to_unit_range() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "rounded = 0\nbackground_content_tint_weight = 150\n\
         border_content_tint_weight = -20\n",
    )
    .unwrap();
    assert_eq!(c.backgrounds[1].fill_content_tint_weight, 1.0);
    assert_eq!(c.backgrounds[1].border_content_tint_weight, 0.0);
}

#[test]
fn invalid_gradient_type_warns_and_stays_vertical() {
    let mut c = Config::default_tint2();
    let r = parse_str(&mut c, "gradient = bogus\n").unwrap();
    assert_eq!(c.gradients.len(), 2);
    assert_eq!(c.gradients[1].kind, GradientKind::Vertical);
    assert_eq!(r.warnings.len(), 1);
    assert!(r.warnings[0].contains("Invalid gradient type: bogus"));
    assert!(r.unknown_keys.is_empty());
}

#[test]
fn gradient_color_defaults_and_stops() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "gradient = horizontal\nstart_color = #ffffff\nend_color = #000000 30\n\
         color_stop = 25 #102030\n",
    )
    .unwrap();
    let g = &c.gradients[1];
    assert!((g.start_color.alpha - 0.5).abs() < 1e-9);
    assert!((g.end_color.alpha - 0.3).abs() < 1e-9);
    assert_eq!(g.stops[0].color.rgb8_tuple(), (0x10, 0x20, 0x30));
    assert!((g.stops[0].color.alpha - 0.5).abs() < 1e-9);
    assert!((g.stops[0].offset - 0.25).abs() < 1e-9);
}

#[test]
fn panel_background_id_clamps_to_zero() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "panel_background_id = 1\n").unwrap();
    assert_eq!(c.panel.background, 0);

    parse_str(&mut c, "rounded = 0\npanel_background_id = 1\n").unwrap();
    assert_eq!(c.panel.background, 1);

    parse_str(&mut c, "panel_background_id = -3\n").unwrap();
    assert_eq!(c.panel.background, 0);

    parse_str(&mut c, "panel_background_id = 99\n").unwrap();
    assert_eq!(c.panel.background, 0);
}

#[test]
fn panel_position_missing_second_token_defaults_to_center() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "panel_position = top\n").unwrap();
    assert_eq!(c.panel.position, Position::TOP | Position::CENTER);
    assert!(c.panel.horizontal);
    assert!(c.panel.position_set);

    let mut c = Config::default_tint2();
    parse_str(&mut c, "panel_position = bottom right vertical\n").unwrap();
    assert_eq!(c.panel.position, Position::BOTTOM | Position::RIGHT);
    assert!(!c.panel.horizontal);
}

#[test]
fn panel_size_zero_becomes_full_width() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "panel_size = 0\n").unwrap();
    assert_eq!(c.panel.width, 100);
    assert!(c.panel.fractional_width);
    assert_eq!(c.panel.height, 0);

    let mut c = Config::default_tint2();
    parse_str(&mut c, "panel_size = 50% 60%\n").unwrap();
    assert_eq!((c.panel.width, c.panel.height), (50, 60));
    assert!(c.panel.fractional_width);
    assert!(c.panel.fractional_height);
}

#[test]
fn panel_margin_and_padding_follow_c_token_rules() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "panel_margin = 7\npanel_padding = 5 2\n").unwrap();
    assert_eq!((c.panel.margin_x, c.panel.margin_y), (7, 0));
    assert_eq!(
        (c.panel.padding_xlr, c.panel.padding_y, c.panel.padding_x),
        (5, 2, 5)
    );

    parse_str(&mut c, "panel_margin = 3 4\npanel_padding = 1 2 9\n").unwrap();
    assert_eq!((c.panel.margin_x, c.panel.margin_y), (3, 4));
    assert_eq!(
        (c.panel.padding_xlr, c.panel.padding_y, c.panel.padding_x),
        (1, 2, 9)
    );
}

#[test]
fn panel_autohide_strut_layer_and_window_name() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "autohide = 1\nautohide_show_timeout = 1.5\nautohide_hide_timeout = 0.25\n\
         autohide_height = 0\nstrut_policy = bogus\npanel_layer = top\n\
         panel_window_name =\n",
    )
    .unwrap();
    assert!(c.panel.autohide);
    assert_eq!(c.panel.autohide_show_ms, 1500);
    assert_eq!(c.panel.autohide_hide_ms, 250);
    assert_eq!(c.panel.autohide_height, 1);
    assert_eq!(c.panel.strut_policy, StrutPolicy::Minimum);
    assert_eq!(c.panel.layer, Layer::Top);
    assert_eq!(c.panel.window_name, "tint2");

    parse_str(
        &mut c,
        "strut_policy = none\npanel_layer = bottom\npanel_window_name = panel\n",
    )
    .unwrap();
    assert_eq!(c.panel.strut_policy, StrutPolicy::None);
    assert_eq!(c.panel.layer, Layer::Bottom);
    assert_eq!(c.panel.window_name, "panel");

    parse_str(&mut c, "strut_policy = follow_size\npanel_layer = normal\n").unwrap();
    assert_eq!(c.panel.strut_policy, StrutPolicy::FollowSize);
    assert_eq!(c.panel.layer, Layer::Normal);
}

#[test]
fn panel_monitor_stores_raw_selection() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "panel_monitor = all\n").unwrap();
    assert_eq!(c.panel.monitor, MonitorSelection::All);

    parse_str(&mut c, "panel_monitor = primary\n").unwrap();
    assert_eq!(c.panel.monitor, MonitorSelection::Primary);

    parse_str(&mut c, "panel_monitor = 2\n").unwrap();
    assert_eq!(c.panel.monitor, MonitorSelection::Index(1));

    parse_str(&mut c, "panel_monitor = DP-4\n").unwrap();
    assert_eq!(c.panel.monitor, MonitorSelection::Name("DP-4".to_owned()));
}

#[test]
fn scale_references_use_atof() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "scale_relative_to_dpi = 96.5\nscale_relative_to_screen_height = 1440\n",
    )
    .unwrap();
    assert!((c.ui_scale_dpi_ref - 96.5).abs() < 1e-9);
    assert!((c.ui_scale_monitor_size_ref - 1440.0).abs() < 1e-9);
}

#[test]
fn taskbar_repeated_normal_backgrounds_keep_active() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "rounded = 0\nrounded = 0\nrounded = 0\n\
         taskbar_background_id = 2\ntaskbar_background_id = 3\n",
    )
    .unwrap();
    assert_eq!(c.backgrounds.len(), 4);
    assert_eq!(c.taskbar.background, [3, 2]);
    assert_eq!(c.taskbar.background_mask, 0b11);
}

#[test]
fn taskbar_background_ids_clamp_to_zero() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "rounded = 0\ntaskbar_background_id = 9\n\
         taskbar_active_background_id = -1\n\
         taskbar_name_background_id = 7\n\
         taskbar_name_active_background_id = 1\n",
    )
    .unwrap();
    assert_eq!(c.taskbar.background, [0, 0]);
    assert_eq!(c.taskbar.background_name, [0, 1]);
}

#[test]
fn taskbar_mode_sort_and_alignment() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "taskbar_mode = multi_desktop\ntaskbar_sort_order = mru\ntask_align = center\n",
    )
    .unwrap();
    assert_eq!(c.taskbar.mode, TaskbarMode::MultiDesktop);
    assert_eq!(c.taskbar.sort, TaskbarSort::Mrv);
    assert_eq!(c.taskbar.alignment, Alignment::Center);

    parse_str(&mut c, "taskbar_sort_order = title\ntask_align = right\n").unwrap();
    assert_eq!(c.taskbar.sort, TaskbarSort::Title);
    assert_eq!(c.taskbar.alignment, Alignment::Right);

    parse_str(&mut c, "taskbar_mode = single_desktop\n").unwrap();
    assert_eq!(c.taskbar.mode, TaskbarMode::SingleDesktop);

    // Unknown values fall back like C.
    parse_str(
        &mut c,
        "taskbar_sort_order = whatever\ntask_align = whatever\n",
    )
    .unwrap();
    assert_eq!(c.taskbar.sort, TaskbarSort::NoSort);
    assert_eq!(c.taskbar.alignment, Alignment::Left);
}

#[test]
fn taskbar_padding_and_bool_flags() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "taskbar_padding = 3 4 5\ntaskbar_distribute_size = 1\n\
         taskbar_hide_inactive_tasks = 2\ntaskbar_hide_different_monitor = 1\n\
         taskbar_hide_different_desktop = 1\ntaskbar_hide_if_empty = 1\n\
         taskbar_always_show_all_desktop_tasks = 1\n",
    )
    .unwrap();
    assert_eq!(
        (
            c.taskbar.padding_xlr,
            c.taskbar.padding_y,
            c.taskbar.padding_x
        ),
        (3, 4, 5)
    );
    assert!(c.taskbar.distribute_size);
    assert!(c.taskbar.hide_inactive_tasks);
    assert!(c.taskbar.hide_different_monitor);
    assert!(c.taskbar.hide_different_desktop);
    assert!(c.taskbar.hide_if_empty);
    assert!(c.taskbar.always_show_all_desktop_tasks);

    parse_str(&mut c, "taskbar_distribute_size = 0\n").unwrap();
    assert!(!c.taskbar.distribute_size);
}

#[test]
fn taskbar_name_fonts_colors_and_padding() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "taskbar_name = 1\ntaskbar_name_padding = 3 4 9\n\
         taskbar_name_font = sans 12\ntaskbar_name_font_color = #abcdef\n\
         taskbar_name_active_font_color = #112233 40\n",
    )
    .unwrap();
    assert!(c.taskbar.name.enabled);
    // C reads only two taskbar_name_padding tokens; the third is ignored.
    assert_eq!(
        (
            c.taskbar.name.padding_xlr,
            c.taskbar.name.padding_y,
            c.taskbar.name.padding_x
        ),
        (3, 4, 3)
    );
    assert_eq!(c.taskbar.name.font.as_deref(), Some("sans 12"));
    assert!(c.taskbar.name.has_font);
    assert_eq!(c.taskbar.name.font_color.rgb8_tuple(), (0xab, 0xcd, 0xef));
    assert!((c.taskbar.name.font_color.alpha - 0.5).abs() < 1e-9);
    assert_eq!(
        c.taskbar.name.active_font_color.rgb8_tuple(),
        (0x11, 0x22, 0x33)
    );
    assert!((c.taskbar.name.active_font_color.alpha - 0.4).abs() < 1e-9);
}

#[test]
fn task_normal_family_is_recognized_but_silently_ignored() {
    // C matches `task.*_font_color`, but get_task_status("normal") is -1, so
    // the value is never applied and no warning is printed. tint2conf emits
    // these keys in the nordic fixture and bundled themes.
    let mut c = Config::default_tint2();
    let r = parse_str(&mut c, "task_normal_font_color = #ff0000\n").unwrap();
    assert!(r.unknown_keys.is_empty());
    assert!(r.warnings.is_empty());
    assert_eq!(
        c.task.font_color[TaskState::Normal as usize],
        Color::TRANSPARENT
    );
    assert_eq!(c.task.font_color_mask, 0);

    // Any other unrecognized state is also recognized and ignored.
    let r = parse_str(&mut c, "task_bogus_font_color = #010203\n").unwrap();
    assert!(r.unknown_keys.is_empty());
    assert!(r.warnings.is_empty());
    assert_eq!(c.task.font_color_mask, 0);

    parse_str(&mut c, "task_active_font_color = #00ff00\n").unwrap();
    assert_eq!(
        c.task.font_color[TaskState::Active as usize],
        Color::rgb8(0, 255, 0)
    );
    assert_eq!(
        c.task.font_color[TaskState::Active as usize].alpha,
        1.0,
        "task font colors default to full opacity"
    );
    assert_eq!(c.task.font_color_mask, 0b0010);

    parse_str(&mut c, "task_font_color = #0000ff 40\n").unwrap();
    assert_eq!(
        c.task.font_color[TaskState::Normal as usize].rgb8_tuple(),
        (0, 0, 255)
    );
    assert!((c.task.font_color[TaskState::Normal as usize].alpha - 0.4).abs() < 1e-9);
    assert_eq!(c.task.font_color_mask, 0b0011);
}

#[test]
fn task_icon_asb_family_sets_mask() {
    let mut c = Config::default_tint2();
    let r = parse_str(
        &mut c,
        "task_icon_asb = 80 10 -5\ntask_urgent_icon_asb = 50 -20 30\n",
    )
    .unwrap();
    assert!(r.unknown_keys.is_empty());
    assert_eq!(
        c.task.icon_asb[TaskState::Normal as usize],
        Asb::new(80, 10, -5)
    );
    assert_eq!(
        c.task.icon_asb[TaskState::Urgent as usize],
        Asb::new(50, -20, 30)
    );
    assert_eq!(c.task.asb_mask, 0b1001);

    let r = parse_str(&mut c, "task_normal_icon_asb = 1 2 3\n").unwrap();
    assert!(r.unknown_keys.is_empty());
    assert!(r.warnings.is_empty());
    assert_eq!(
        c.task.icon_asb[TaskState::Normal as usize],
        Asb::new(80, 10, -5),
        "task_normal_icon_asb is silently ignored"
    );
    assert_eq!(c.task.asb_mask, 0b1001);
}

#[test]
fn task_background_family_sets_mask_and_content_tint() {
    let mut c = Config::default_tint2();
    parse_str(
        &mut c,
        "rounded = 0\nbackground_content_tint_weight = 50\n\
         task_background_id = 1\ntask_active_background_id = 7\n\
         task_urgent_background_id = 1\n",
    )
    .unwrap();
    assert_eq!(
        c.task.background,
        [1, 0, 0, 1],
        "invalid ids clamp to zero, normal/urgent point at background 1"
    );
    assert_eq!(c.task.background_mask, 0b1011);
    assert!(c.task.has_content_tint);

    // C's `task.*_background_id` arm matches task_normal_background_id but
    // get_task_status("normal") is -1, so nothing is applied.
    let r = parse_str(&mut c, "task_normal_background_id = 0\n").unwrap();
    assert!(r.unknown_keys.is_empty());
    assert!(r.warnings.is_empty());
    assert_eq!(c.task.background, [1, 0, 0, 1]);
    assert_eq!(c.task.background_mask, 0b1011);
    assert!(c.task.has_content_tint);
}

#[test]
fn task_sizes_padding_font_and_tooltip() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "task_width = 120\n").unwrap();
    assert_eq!((c.task.maximum_width, c.task.maximum_height), (120, 30));

    parse_str(&mut c, "task_maximum_size = 200\n").unwrap();
    assert_eq!((c.task.maximum_width, c.task.maximum_height), (200, 200));

    parse_str(&mut c, "task_maximum_size = 300 40\n").unwrap();
    assert_eq!((c.task.maximum_width, c.task.maximum_height), (300, 40));

    parse_str(&mut c, "task_padding = 4 5 6\n").unwrap();
    assert_eq!(
        (c.task.padding_xlr, c.task.padding_y, c.task.padding_x),
        (4, 5, 6)
    );

    parse_str(&mut c, "task_font = sans 11\ntask_tooltip = 1\n").unwrap();
    assert_eq!(c.task.font.as_deref(), Some("sans 11"));
    assert!(c.task.has_font);
    assert!(c.task.tooltip);

    parse_str(&mut c, "task_thumbnail = 1\ntask_thumbnail_size = 0\n").unwrap();
    assert!(c.task.thumbnail);
    assert_eq!(c.task.thumbnail_width, 8);

    parse_str(&mut c, "task_thumbnail_size = 300\n").unwrap();
    assert_eq!(c.task.thumbnail_width, 300);
}

#[test]
fn legacy_tooltip_alias_sets_task_tooltip() {
    let mut c = Config::default_tint2();
    let r = parse_str(&mut c, "tooltip = 1\n").unwrap();
    assert!(r.unknown_keys.is_empty());
    assert!(c.task.tooltip);
}

#[test]
fn malformed_values_do_not_panic() {
    let mut c = Config::default_tint2();
    let r = parse_str(
        &mut c,
        "background_color =\nrounded =\nborder_sides =\npanel_size =\n\
         panel_position =\npanel_padding =\npanel_margin =\n\
         task_icon_asb =\ntask_maximum_size =\ntask_padding =\n\
         color_stop =\ngradient_id =\n=\n",
    )
    .unwrap();
    // The empty key is reported like any other invalid option.
    assert_eq!(r.unknown_keys, [""]);
    assert_eq!(c.backgrounds.len(), 2);
}

#[test]
fn parse_file_reads_config_without_finalizing() {
    let path = std::env::temp_dir().join(format!(
        "tint2-config-parser-{}.tint2rc",
        std::process::id()
    ));
    std::fs::write(
        &path,
        "rounded = 1\nbackground_color = #010203 25\npanel_padding = 2 3 4\n",
    )
    .unwrap();

    let result = tint2_config::parse_file(&path);
    let _ = std::fs::remove_file(&path);

    let (c, r) = result.unwrap();
    assert!(r.warnings.is_empty());
    assert_eq!(c.backgrounds.len(), 2);
    assert!((c.backgrounds[1].fill.alpha - 0.25).abs() < 1e-9);
    assert_eq!(
        (c.panel.padding_xlr, c.panel.padding_y, c.panel.padding_x),
        (2, 3, 4)
    );
    // finalize() is the caller's job: no position/items defaults were applied.
    assert!(!c.panel.position_set);
    assert!(!c.panel.items_set);
    assert_eq!(c.panel.items, "");
}

#[test]
fn parse_file_missing_path_reports_path_in_error() {
    let path = std::env::temp_dir().join(format!(
        "tint2-config-missing-{}.tint2rc",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);

    let error = match tint2_config::parse_file(&path) {
        Ok(_) => panic!("parsing a missing file must fail"),
        Err(error) => error,
    };

    let message = error.to_string();
    assert!(
        message.contains(&path.display().to_string()),
        "message must name the file: {message}"
    );
    match error {
        ConfigError::Io { path: reported, .. } => assert_eq!(reported, path),
    }
}

#[test]
fn saturating_numeric_values_do_not_panic() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "panel_size = 999999999999999999999\n").unwrap();
    assert_eq!(c.panel.width, i32::MAX);
    assert!(!c.panel.fractional_width);

    parse_str(&mut c, "autohide_show_timeout = 1e400\n").unwrap();
    assert_eq!(c.panel.autohide_show_ms, i32::MAX);

    parse_str(&mut c, "task_thumbnail_size = 2147483648\n").unwrap();
    assert_eq!(c.task.thumbnail_width, i32::MAX);
}

#[test]
fn warnings_keep_file_order_across_kinds() {
    let mut c = Config::default_tint2();
    let r = parse_str(&mut c, "aaa = 1\ngradient = bogus\nbbb = 2\n").unwrap();

    assert_eq!(r.unknown_keys, ["aaa", "bbb"]);
    assert_eq!(r.warnings.len(), 3);
    assert!(
        r.warnings[0].starts_with("tint2: invalid option \"aaa\""),
        "{:?}",
        r.warnings
    );
    assert!(
        r.warnings[1].contains("Invalid gradient type: bogus"),
        "{:?}",
        r.warnings
    );
    assert!(
        r.warnings[2].starts_with("tint2: invalid option \"bbb\""),
        "{:?}",
        r.warnings
    );
}

#[test]
fn parser_bookkeeping_flags_survive_second_parse_call() {
    let mut c = Config::default_tint2();
    parse_str(&mut c, "panel_items = TL\npanel_position = top left\n").unwrap();
    assert!(c.panel.items_set);
    assert!(c.panel.position_set);

    parse_str(&mut c, "panel_padding = 1\n").unwrap();
    assert!(c.panel.items_set);
    assert!(c.panel.position_set);
    assert_eq!(c.panel.items, "TL");
    assert_eq!(c.panel.position, Position::TOP | Position::LEFT);
}
