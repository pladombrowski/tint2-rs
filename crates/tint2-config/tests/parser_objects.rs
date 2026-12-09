//! Object widgets, legacy activation and config.c quirks.

use tint2_config::{Config, MonitorSelection, MouseAction, SeparatorStyle, parse_str};

#[test]
fn every_c_key_is_recognized() {
    let keys = include_str!("data/c_keys.txt");
    for key in keys.lines().filter(|line| !line.is_empty()) {
        let mut config = Config::default_tint2();
        let report = parse_str(&mut config, &format!("{key} = 1\n")).unwrap();
        assert!(
            report.unknown_keys.is_empty(),
            "missing parser arm for {key}; warnings={:?}",
            report.warnings
        );
    }
}

#[test]
fn objects_are_created_by_new_and_duplicate_keys_win() {
    let mut config = Config::default_tint2();
    let text = "\
execp = new
execp_name = a
execp_padding = 1 2
execp_padding = 5 0
button = new
button_text = one
button = new
button_text = two
separator = new
separator_style = line
separator = new
separator_style = dots
";
    parse_str(&mut config, text).unwrap();
    assert_eq!(config.execps.len(), 1);
    assert_eq!(config.execps[0].padding_xlr, 5);
    assert_eq!(config.buttons.len(), 2);
    assert_eq!(config.buttons[1].text.as_deref(), Some("two"));
    assert_eq!(config.separators.len(), 2);
    assert_eq!(config.separators[1].style, SeparatorStyle::Dots);
}

#[test]
fn key_before_new_creates_an_implicit_object_with_warning() {
    let mut config = Config::default_tint2();
    let report = parse_str(
        &mut config,
        "execp_name = implicit\nexecp = new\nexecp_name = explicit\n",
    )
    .unwrap();
    assert_eq!(config.execps.len(), 2);
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("should start with 'execp = new'"))
    );
}

#[test]
fn legacy_systray_is_appended_once_and_panel_items_resets_tracking() {
    // Two legacy-style systray keys append S only once.
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "systray_padding = 1\nsystray_padding = 2 3 4\n",
    )
    .unwrap();
    assert_eq!(config.panel.items, "S");
    assert_eq!(
        (
            config.systray.padding_xlr,
            config.systray.padding_y,
            config.systray.padding_x
        ),
        (2, 3, 4)
    );

    // `systray = 1` enables the flag, so padding does not append again.
    let mut config = Config::default_tint2();
    parse_str(&mut config, "systray = 1\nsystray_padding = 0\n").unwrap();
    assert_eq!(config.panel.items, "S");

    // An explicit panel_items disables every legacy append.
    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_items = TL\nsystray_padding = 1\n").unwrap();
    assert_eq!(config.panel.items, "TL");

    // panel_items resets the tracking from its own S.
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "systray_padding = 1\npanel_items = T\nsystray_padding = 1\n",
    )
    .unwrap();
    assert_eq!(config.panel.items, "T");
}

#[test]
fn legacy_battery_appends_b_only_for_old_configs() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "battery = 1\n").unwrap();
    assert_eq!(config.panel.items, "B");

    let mut config = Config::default_tint2();
    parse_str(&mut config, "battery = 0\n").unwrap();
    assert_eq!(config.panel.items, "");

    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_items = T\nbattery = 1\n").unwrap();
    assert_eq!(config.panel.items, "T");
}

#[test]
fn legacy_time1_format_appends_c_even_when_empty() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "time1_format =\n").unwrap();
    assert_eq!(config.panel.items, "C");
    assert_eq!(config.clock.time1_format, None);
}

#[test]
fn clock_empty_values_do_not_clear_existing_ones() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "time1_format = %H:%M\ntime1_timezone = UTC\ntime1_timezone =\ntime2_format = %S\ntime2_format =\nclock_lclick_command = x\nclock_lclick_command =\n",
    )
    .unwrap();
    assert_eq!(config.clock.time1_format.as_deref(), Some("%H:%M"));
    assert_eq!(config.clock.time1_timezone.as_deref(), Some("UTC"));
    assert_eq!(config.clock.time2_format.as_deref(), Some("%S"));
    assert_eq!(config.clock.lclick_command.as_deref(), Some("x"));
    // time1_format appends the legacy C once; time2_format does not.
    assert_eq!(config.panel.items, "C");
}

#[test]
fn execp_name_is_truncated_to_20_bytes_and_warns() {
    let mut config = Config::default_tint2();
    let report = parse_str(
        &mut config,
        "execp = new\nexecp_name = abcdefghijklmnopqrstuvwxyz\n",
    )
    .unwrap();
    assert_eq!(config.execps[0].name, "abcdefghijklmnopqrst");
    assert!(report.warnings.iter().any(|warning| warning
        == "tint2: execp_name cannot be more than 20 bytes: 'abcdefghijklmnopqrstuvwxyz'"));

    // Truncation never splits a UTF-8 code point: 19 bytes + a 2-byte 'é'
    // would be 21, so only the first 19 bytes are kept.
    let mut config = Config::default_tint2();
    let name = format!("{}é", "a".repeat(19));
    let report = parse_str(&mut config, &format!("execp = new\nexecp_name = {name}\n")).unwrap();
    assert_eq!(config.execps[0].name, "a".repeat(19));
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("cannot be more than 20 bytes"))
    );
}

#[test]
fn execp_name_resets_and_accepts_up_to_20_bytes() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "execp = new\nexecp_name = abcdefghijklmnopqrst\nexecp_name =\n",
    )
    .unwrap();
    assert_eq!(config.execps[0].name, "");
}

#[test]
fn negative_execp_interval_and_icon_sizes_warn_and_leave_values() {
    let mut config = Config::default_tint2();
    let report = parse_str(
        &mut config,
        "execp = new\nexecp_icon_w = 7\nexecp_interval = -5\nexecp_icon_w = -1\nexecp_icon_h = -2\n",
    )
    .unwrap();
    assert_eq!(config.execps[0].interval, 0);
    assert_eq!(config.execps[0].icon_w, 7);
    assert_eq!(config.execps[0].icon_h, 0);
    assert_eq!(
        report.warnings,
        [
            "tint2: execp_interval must be an integer >= 0",
            "tint2: execp_icon_w must be an integer >= 0",
            "tint2: execp_icon_h must be an integer >= 0",
        ]
    );
}

#[test]
fn execp_and_button_commands_are_cleared_by_an_empty_value() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "execp = new\nexecp_command = a\nexecp_command =\nexecp_lclick_command = x\nexecp_lclick_command =\nbutton = new\nbutton_text = t\nbutton_rclick_command = y\nbutton_rclick_command =\n",
    )
    .unwrap();
    assert_eq!(config.execps[0].command, None);
    assert_eq!(config.execps[0].lclick_command, None);
    assert_eq!(config.buttons[0].rclick_command, None);
}

#[test]
fn execp_tooltip_is_stored_even_when_empty() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "execp = new\nexecp_tooltip =\n").unwrap();
    let execp = &config.execps[0];
    assert_eq!(execp.tooltip.as_deref(), Some(""));
    assert!(execp.has_user_tooltip);
}

#[test]
fn tooltip_timeouts_are_seconds_times_1000_truncated() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "tooltip_show_timeout = 1.5\ntooltip_hide_timeout = 0.25\n",
    )
    .unwrap();
    assert_eq!(config.tooltip.show_timeout_ms, 1500);
    assert_eq!(config.tooltip.hide_timeout_ms, 250);
}

#[test]
fn unknown_mouse_action_warns_and_keeps_the_previous_action() {
    let mut config = Config::default_tint2();
    let report = parse_str(&mut config, "mouse_left = close\nmouse_left = bogus\n").unwrap();
    assert_eq!(config.mouse.left, MouseAction::Close);
    assert_eq!(
        report.warnings,
        ["tint2: Error: unrecognized action 'bogus'. Please fix your config file."]
    );
}

#[test]
fn invalid_separator_style_warns_and_keeps_the_previous_style() {
    let mut config = Config::default_tint2();
    let report = parse_str(
        &mut config,
        "separator = new\nseparator_style = line\nseparator_style = nope\n",
    )
    .unwrap();
    assert_eq!(config.separators[0].style, SeparatorStyle::Line);
    assert_eq!(
        report.warnings,
        ["tint2: Invalid separator_style value: nope"]
    );
}

#[test]
fn implicit_objects_warn_once_per_type() {
    let mut config = Config::default_tint2();
    let report = parse_str(
        &mut config,
        "execp_name = a\nexecp_name = b\nbutton_text = x\nbutton_text = y\nseparator_size = 1\nseparator_size = 2\n",
    )
    .unwrap();
    assert_eq!(config.execps.len(), 1);
    assert_eq!(config.buttons.len(), 1);
    assert_eq!(config.separators.len(), 1);
    for (needle, expected) in [
        ("execp items should start", 1),
        ("button items should start", 1),
        ("separator items should start", 1),
    ] {
        assert_eq!(
            report
                .warnings
                .iter()
                .filter(|warning| warning.contains(needle))
                .count(),
            expected,
            "{needle}"
        );
    }
}

#[test]
fn duplicate_systray_name_filter_warns_and_replaces() {
    let mut config = Config::default_tint2();
    let report = parse_str(
        &mut config,
        "systray_name_filter = first\nsystray_name_filter = second\n",
    )
    .unwrap();
    assert_eq!(config.systray.name_filter.as_deref(), Some("second"));
    assert_eq!(
        report.warnings,
        [
            "tint2: Error: duplicate option 'systray_name_filter'. Please use it only once. See https://gitlab.com/o9000/tint2/issues/652"
        ]
    );
}

#[test]
fn panel_size_tokens_stay_raw_and_resolve_per_monitor() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_size = 95% 80\n").unwrap();
    config.finalize(3440, 1440);
    assert_eq!((config.panel.width, config.panel.height), (95, 80));
    assert!(config.panel.fractional_width);
    assert!(!config.panel.fractional_height);
    assert_eq!(config.panel.resolve_size(3440, 1440, 1.0), (3268, 80));
}

#[test]
fn resolve_size_scales_only_non_fractional_axes() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_size = 95% 80\n").unwrap();
    config.finalize(1920, 1080);
    // 95% of 1920 = 1824 (not scaled); 80 * 2 = 160.
    assert_eq!(config.panel.resolve_size(1920, 1080, 2.0), (1824, 160));
}

#[test]
fn resolve_size_scales_before_the_monitor_clamp() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_size = 3000 32\npanel_margin = 10 0\n").unwrap();
    config.finalize(1920, 1080);
    // 3000 * 0.5 = 1500; 1500 + 10 <= 1920 so the margin clamp leaves it.
    assert_eq!(config.panel.resolve_size(1920, 1080, 0.5), (1500, 16));
}

#[test]
fn resolve_size_vertical_scales_thickness_only() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "panel_size = 100% 152\npanel_position = center left vertical\n",
    )
    .unwrap();
    config.finalize(1920, 1080);
    // Long dimension is 100% (not scaled); thickness 152 * 2 = 304.
    assert_eq!(config.panel.resolve_size(1920, 1080, 2.0), (304, 1080));
}

#[test]
fn resolve_size_vertical_scales_non_fractional_long_axis() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "panel_size = 100 152\npanel_position = center left vertical\n",
    )
    .unwrap();
    config.finalize(1920, 1080);
    // Token 1 is the non-fractional long dimension (100 * 2 = 200) and token 2
    // is the non-fractional thickness (152 * 2 = 304): both axes scale.
    assert_eq!(config.panel.resolve_size(1920, 1080, 2.0), (304, 200));
}

#[test]
fn resolve_size_vertical_scales_non_fractional_long_axis_with_fractional_thickness() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "panel_size = 100 50%\npanel_position = center left vertical\n",
    )
    .unwrap();
    config.finalize(1920, 1080);
    // The non-fractional long axis scales (100 * 2 = 200); the fractional
    // thickness stays monitor-relative (50% of 1920 = 960).
    assert_eq!(config.panel.resolve_size(1920, 1080, 2.0), (960, 200));
}

#[test]
fn resolve_size_sanitizes_non_finite_or_negative_scale() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_size = 300 32\n").unwrap();
    config.finalize(1920, 1080);
    assert_eq!(config.panel.resolve_size(1920, 1080, 2.0), (600, 64));
    for scale in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -2.0, 0.0] {
        assert_eq!(
            config.panel.resolve_size(1920, 1080, scale),
            (300, 32),
            "scale={scale}"
        );
    }
}

#[test]
fn panel_size_vertical_transposes_tokens() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "panel_size = 100% 152\npanel_position = center left vertical\n",
    )
    .unwrap();
    config.finalize(1920, 1080);
    assert_eq!((config.panel.width, config.panel.height), (100, 152));
    assert_eq!(config.panel.resolve_size(1920, 1080, 1.0), (152, 1080));
}

#[test]
fn panel_size_vertical_both_percent() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "panel_size = 50% 50%\npanel_position = center left vertical\n",
    )
    .unwrap();
    config.finalize(1920, 1080);
    assert_eq!(config.panel.resolve_size(1920, 1080, 1.0), (960, 540));
}

#[test]
fn panel_size_clamps_into_the_monitor_with_margins() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_size = 2000 32\npanel_margin = 10 0\n").unwrap();
    config.finalize(1920, 1080);
    assert_eq!((config.panel.width, config.panel.height), (2000, 32));
    assert_eq!(config.panel.resolve_size(1920, 1080, 1.0), (1910, 32));
}

#[test]
fn panel_size_defaults_horizontal_stay_raw() {
    let mut config = Config::default_tint2();
    config.finalize(1920, 1080);
    assert_eq!((config.panel.width, config.panel.height), (100, 32));
    assert!(config.panel.fractional_width);
    assert!(!config.panel.fractional_height);
    assert_eq!(config.panel.resolve_size(1920, 1080, 1.0), (1920, 32));
    assert_eq!(config.task.maximum_width, 1920);
    assert_eq!(config.task.maximum_height, 1080);
}

#[test]
fn panel_size_defaults_vertical_stay_raw() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_position = center left vertical\n").unwrap();
    config.finalize(1920, 1080);
    // Task 11 mapping: token 1 is the long dimension, so its absent default is
    // 100% long; token 2 is thickness, defaulting to 140.
    assert_eq!((config.panel.width, config.panel.height), (100, 140));
    assert!(config.panel.fractional_width);
    assert!(!config.panel.fractional_height);
    assert_eq!(config.panel.resolve_size(1920, 1080, 1.0), (140, 1080));
}

#[test]
fn vertical_zero_tokens_get_long_default() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "panel_size = 0 0\npanel_position = center left vertical\n",
    )
    .unwrap();
    config.finalize(1920, 1080);
    // The parser already turned width 0 into 100%; finalize defaults the
    // zero thickness token to 140.
    assert_eq!((config.panel.width, config.panel.height), (100, 140));
    assert!(config.panel.fractional_width);
    assert!(!config.panel.fractional_height);
    assert_eq!(config.panel.resolve_size(1920, 1080, 1.0), (140, 1080));
}

#[test]
fn vertical_explicit_long_and_zero_thickness() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "panel_size = 100 0\npanel_position = center left vertical\n",
    )
    .unwrap();
    config.finalize(1920, 1080);
    assert_eq!((config.panel.width, config.panel.height), (100, 140));
    assert!(!config.panel.fractional_width);
    assert!(!config.panel.fractional_height);
    assert_eq!(config.panel.resolve_size(1920, 1080, 1.0), (140, 100));
}

#[test]
fn finalize_with_different_screens_keeps_raw_tokens() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_size = 95% 80\n").unwrap();
    config.finalize(1920, 1080);
    let first = config.clone();

    config.finalize(3440, 1440);
    assert_eq!(config, first, "finalize is idempotent across screen sizes");
    assert_eq!(config.panel.resolve_size(1920, 1080, 1.0), (1824, 80));
    assert_eq!(config.panel.resolve_size(3440, 1440, 1.0), (3268, 80));
}

#[test]
fn extreme_negative_margin_does_not_panic() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_margin = -2147483648 -2147483648\n").unwrap();
    config.finalize(1920, 1080);
    let (width, height) = config.panel.resolve_size(1920, 1080, 1.0);
    assert_eq!(width, i32::MAX, "percentage result saturates");
    assert_eq!(height, 32);
}

#[test]
fn extreme_fractional_size_does_not_panic() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "panel_size = 999999999999999999999% 32\n").unwrap();
    config.finalize(1920, 1080);
    assert_eq!(config.panel.width, i32::MAX);
    assert_eq!(config.panel.resolve_size(1920, 1080, 1.0), (1920, 32));
}

#[test]
fn extreme_pixel_size_clamps_without_panic() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "panel_size = 2147483647 2147483647\npanel_margin = 1 1\n",
    )
    .unwrap();
    config.finalize(1920, 1080);
    assert_eq!(config.panel.resolve_size(1920, 1080, 1.0), (1919, 1079));
}

#[test]
fn explicit_task_maximum_size_is_kept() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "task_maximum_size = 300 32\n").unwrap();
    config.finalize(3440, 1440);
    assert_eq!(config.task.maximum_width, 300);
    assert_eq!(config.task.maximum_height, 32);
}

#[test]
fn finalize_keeps_raw_monitor_selections() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "panel_monitor = primary\nsystray_monitor = 2\nexecp = new\nexecp_monitor = HDMI-1\n",
    )
    .unwrap();
    config.finalize(1920, 1080);
    assert_eq!(config.panel.monitor, MonitorSelection::Primary);
    assert_eq!(config.systray.monitor, MonitorSelection::Index(1));
    assert_eq!(
        config.execps[0].monitor,
        MonitorSelection::Name("HDMI-1".to_owned())
    );
}

#[test]
fn battery_low_status_and_hide_match_c() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "battery_low_status = 50\nbattery_hide = 0\nbattery_tooltip = 0\n",
    )
    .unwrap();
    assert_eq!(config.battery.low_status, 50);
    assert_eq!(config.battery.percentage_hide, 101);
    assert!(!config.battery.tooltip);

    let mut config = Config::default_tint2();
    parse_str(&mut config, "battery_low_status = 150\n").unwrap();
    assert_eq!(config.battery.low_status, 0);

    let mut config = Config::default_tint2();
    parse_str(&mut config, "battery_low_status = -1\n").unwrap();
    assert_eq!(config.battery.low_status, 0);
}

#[test]
fn launcher_paths_expand_tilde_and_theme_stays_some() {
    let mut config = Config::default_tint2();
    parse_str(
        &mut config,
        "launcher_item_app = ~/apps/x.desktop\nlauncher_apps_dir = ~/.local/share/applications\nlauncher_icon_theme =\n",
    )
    .unwrap();
    assert!(!config.launcher.item_apps[0].starts_with('~'));
    assert!(config.launcher.item_apps[0].ends_with("/apps/x.desktop"));
    assert!(!config.launcher.apps_dirs[0].starts_with('~'));
    assert_eq!(config.launcher.icon_theme.as_deref(), Some(""));
}

#[test]
fn panel_items_unknown_letters_warn_without_unknown_keys() {
    let mut config = Config::default_tint2();
    let report = parse_str(&mut config, "panel_items = TX\n").unwrap();
    assert!(report.unknown_keys.is_empty());
    assert_eq!(
        report.warnings,
        ["tint2: invalid panel_items character 'X'"]
    );
}
