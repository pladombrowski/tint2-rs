//! Writer round-trip tests over every bundled config.

use std::path::{Path, PathBuf};

use tint2_config::{BorderSides, Config, ParseReport, SeparatorConfig, parse_str, write_config};

fn parse(text: &str) -> (Config, ParseReport) {
    let mut config = Config::default_tint2();
    let report = parse_str(&mut config, text).expect("parsing is infallible");
    (config, report)
}

fn bundled_fixtures() -> Vec<(String, String)> {
    let mut fixtures = vec![(
        "nordic.tint2rc".to_owned(),
        include_str!("../../../tests/fixtures/nordic.tint2rc").to_owned(),
    )];
    let themes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/themes");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&themes)
        .expect("read assets/themes")
        .map(|entry| entry.expect("theme entry").path())
        .filter(|path| path.to_str().is_some_and(|path| path.ends_with("tint2rc")))
        .collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("utf-8 theme name")
            .to_owned();
        let text = std::fs::read_to_string(&path).expect("read theme");
        fixtures.push((name, text));
    }
    fixtures
}

#[test]
fn every_bundled_config_round_trips_through_the_writer() {
    let fixtures = bundled_fixtures();
    assert_eq!(
        fixtures.len(),
        13,
        "expected nordic plus 12 themes, found {}",
        fixtures.len()
    );

    for (name, text) in fixtures {
        let (original, report) = parse(&text);
        assert!(
            report.unknown_keys.is_empty(),
            "{name} input: {:?}",
            report.warnings
        );

        let output = write_config(&original);
        assert!(output.ends_with('\n'), "{name}: missing trailing newline");

        let (reparsed, report) = parse(&output);
        assert!(
            report.unknown_keys.is_empty(),
            "{name} output: {:?}\n{output}",
            report.warnings
        );
        assert!(
            report.warnings.is_empty(),
            "{name} output warnings: {:?}\n{output}",
            report.warnings
        );
        assert_eq!(
            original, reparsed,
            "{name} does not round-trip through the writer\n{output}"
        );
        assert_eq!(
            write_config(&reparsed),
            output,
            "{name}: writer must be idempotent"
        );
    }
}

#[test]
fn gradients_are_written_before_backgrounds() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/themes/horizontal-text-only.tint2rc");
    let text = std::fs::read_to_string(path).expect("read theme");
    let (config, report) = parse(&text);
    assert!(report.unknown_keys.is_empty());
    assert!(config.gradients.len() > 1);

    let output = write_config(&config);
    let first_gradient = output
        .lines()
        .position(|line| line.starts_with("gradient = "))
        .expect("a gradient line");
    let first_rounded = output
        .lines()
        .position(|line| line.starts_with("rounded = "))
        .expect("a rounded line");
    assert!(
        first_gradient < first_rounded,
        "gradients must be parsed before background gradient references\n{output}"
    );

    let rounded = output
        .lines()
        .filter(|line| line.starts_with("rounded = "))
        .count();
    assert_eq!(rounded, config.backgrounds.len() - 1);
}

#[test]
fn writer_never_emits_task_normal_keys() {
    let text = include_str!("../../../tests/fixtures/nordic.tint2rc");
    let (config, report) = parse(text);
    assert!(report.unknown_keys.is_empty());
    let output = write_config(&config);
    assert!(
        !output.contains("task_normal_"),
        "task_normal_* keys are ignored by the parser and must not be written\n{output}"
    );
}

const SYNTHETIC: &str = "\
start_color = #000000 0
end_color = #000001 0
color_stop = 10.000000 #000002 0
gradient = horizontal
start_color = #112233 70
end_color = #445566 80
color_stop = 33.333333 #778899 90

background_color = #010203 0
background_color_hover = #0a0b0c 0
border_color_pressed = #0d0e0f 20
rounded = 7
border_width = 2
border_sides = tb
background_color = #111111 100
border_color = #222222 60
gradient_id = 1
gradient_id_hover = 1
border_content_tint_weight = 25
background_content_tint_weight = 50

rounded = 3
border_width = 1
border_sides = l
background_color = #333333 80
border_color = #444444 90
background_color_hover = #abcdef 40
background_color_pressed = #fedcba 50
border_color_pressed = #00ff00 10

rounded = 2
border_sides = tblr
background_color = #555555 70
border_color = #666666 80

panel_items = TLBC
panel_size = 120% 40%
panel_margin = 1 2
panel_padding = 3 4 5
panel_background_id = 1
panel_position = top right horizontal
panel_layer = top
panel_monitor = DisplayPort-2
panel_dock = 1
panel_pivot_struts = 1
panel_window_name = mypanel
wm_menu = 1
autohide = 1
autohide_show_timeout = 1.25
autohide_hide_timeout = 0.75
autohide_height = 4
panel_shrink = 1
strut_policy = minimum
font_shadow = 1
mouse_effects = 0
mouse_hover_icon_asb = 90 10 20
mouse_pressed_icon_asb = 80 -10 -20
disable_transparency = 1
urgent_nb_of_blink = 5
scale_relative_to_dpi = 1.5
scale_relative_to_screen_height = 2.25

taskbar_mode = multi_desktop
taskbar_distribute_size = 1
taskbar_padding = 5 6 7
taskbar_background_id = 1
taskbar_active_background_id = 2
taskbar_name = 1
taskbar_name_padding = 4 2
taskbar_name_background_id = 2
taskbar_name_active_background_id = 3
taskbar_name_font = Sans Bold 11
taskbar_name_font_color = #aaaaaa 90
taskbar_name_active_font_color = #bbbbbb 80
taskbar_hide_inactive_tasks = 1
taskbar_hide_different_monitor = 1
taskbar_hide_different_desktop = 1
taskbar_hide_if_empty = 1
taskbar_always_show_all_desktop_tasks = 1
taskbar_sort_order = title
task_align = center

task_text = 1
task_icon = 0
task_centered = 1
task_maximum_size = 200 40
task_padding = 3 4 5
task_font = Sans 9
task_tooltip = 0
task_thumbnail = 1
task_thumbnail_size = 200
task_font_color = #ffffff 100
task_active_font_color = #ffff00 90
task_iconified_font_color = #00ffff 80
task_urgent_font_color = #ff0000 70
task_icon_asb = 100 0 0
task_active_icon_asb = 90 10 20
task_iconified_icon_asb = 80 -10 -20
task_urgent_icon_asb = 70 0 10
task_background_id = 0
task_active_background_id = 1
task_iconified_background_id = 2
task_urgent_background_id = 3
task_normal_font_color = #123456 70
task_normal_icon_asb = 1 2 3
task_normal_background_id = 2

systray_padding = 1 2 3
systray_background_id = 1
systray_sort = descending
systray_icon_size = 20
systray_icon_asb = 95 -5 5
systray_monitor = primary
systray_name_filter = ^foo

launcher_padding = 1 2 3
launcher_background_id = 1
launcher_icon_background_id = 2
launcher_icon_size = 18
launcher_item_app = a.desktop
launcher_item_app = b.desktop
launcher_apps_dir = /usr/share/applications
launcher_apps_dir = ~/Applications
launcher_icon_theme = Adwaita
launcher_icon_theme_override = 1
launcher_icon_asb = 100 5 -5
launcher_tooltip = 1
startup_notifications = 1

time1_format = %H:%M
time2_format = %A %d %B
time1_timezone = UTC
time2_timezone = America/Sao_Paulo
time1_font = Sans Bold 10
time2_font = Sans 8
clock_font_color = #eeeeee 95
clock_padding = 2 3 4
clock_background_id = 1
clock_tooltip = %A = %d
clock_tooltip_timezone = UTC
clock_lclick_command = clock-a --x=1
clock_mclick_command = clock-b
clock_rclick_command = clock-c
clock_uwheel_command = clock-d
clock_dwheel_command = clock-e

battery_low_status = 15
battery_lclick_command = bat-a
battery_mclick_command = bat-b
battery_rclick_command = bat-c
battery_uwheel_command = bat-d
battery_dwheel_command = bat-e
battery_low_cmd = low
battery_full_cmd = full
ac_connected_cmd = ac-on
ac_disconnected_cmd = ac-off
bat1_font = Sans 8
bat2_font = Sans 7
bat1_format = %p
bat2_format = %t
battery_font_color = #cccccc 85
battery_padding = 1 2 3
battery_background_id = 1
battery_hide = 90
battery_tooltip = 0

tooltip_show_timeout = 0.3
tooltip_hide_timeout = 0.7
tooltip_padding = 2 3
tooltip_background_id = 1
tooltip_font_color = #abcdef 88
tooltip_font = Sans 10

execp = new
execp_name = status
execp_command = echo a=b
execp_interval = 5
execp_monitor = 1
execp_has_icon = 1
execp_cache_icon = 1
execp_icon_w = 16
execp_icon_h = 18
execp_tooltip = 
execp_centered = 0
execp_font = Sans 9
execp_font_color = #123456 77
execp_continuous = 2
execp_markup = 1
execp_lclick_command = exe-a
execp_mclick_command = exe-b
execp_rclick_command = exe-c
execp_uwheel_command = exe-d
execp_dwheel_command = exe-e
execp_padding = 2 3 4
execp_background_id = 1

button = new
button_icon = /tmp/icon.png
button_text = a=b
button_tooltip = tip = value
button_centered = 0
button_max_icon_size = 24
button_font = Sans 9
button_font_color = #654321 66
button_lclick_command = btn-a
button_mclick_command = btn-b
button_rclick_command = btn-c
button_uwheel_command = btn-d
button_dwheel_command = btn-e
button_padding = 1 2 3
button_background_id = 2

separator = new
separator_style = line
separator_color = #999999 80
separator_size = 2
separator_padding = 1 2 3
separator_background_id = 1

mouse_left = toggle_iconify
mouse_middle = none
mouse_right = maximize_restore
mouse_scroll_up = desktop_left
mouse_scroll_down = desktop_right
";

#[test]
fn synthetic_config_round_trips_and_preserves_flags() {
    let (original, report) = parse(SYNTHETIC);
    assert!(
        report.unknown_keys.is_empty(),
        "synthetic input: {:?}",
        report.warnings
    );
    assert_eq!(original.task.font_color_mask, 0b1111);
    assert_eq!(original.task.asb_mask, 0b1111);
    assert_eq!(original.task.background_mask, 0b1111);
    assert!(original.task.has_content_tint);
    assert_eq!(original.taskbar.background_mask, 0b11);
    assert_eq!(original.taskbar.background_name_mask, 0b11);
    assert_eq!(original.backgrounds[1].radius, 7);
    assert!(original.backgrounds[0].fill_hover_set);
    assert!(original.backgrounds[0].border_pressed_set);
    assert!(!original.backgrounds[0].fill_pressed_set);
    assert!(original.backgrounds[2].fill_hover_set);
    assert!(!original.backgrounds[2].border_hover_set);
    assert!(original.backgrounds[2].fill_pressed_set);
    assert!(original.backgrounds[2].border_pressed_set);
    assert_eq!(original.backgrounds[2].radius, 3);
    assert_eq!(original.backgrounds[3].radius, 2);
    assert!(original.execps[0].has_user_tooltip);
    assert_eq!(original.execps[0].tooltip.as_deref(), Some(""));
    assert_eq!(
        original.buttons[0].icon_name.as_deref(),
        Some("/tmp/icon.png")
    );
    assert_eq!(original.clock.time1_timezone.as_deref(), Some("UTC"));
    assert_eq!(original.battery.low_status, 15);
    assert_eq!(
        original.panel.monitor,
        tint2_config::MonitorSelection::Name("DisplayPort-2".to_owned())
    );
    assert_eq!(
        original.systray.monitor,
        tint2_config::MonitorSelection::Primary
    );
    assert!(original.startup_notifications);

    let output = write_config(&original);
    assert!(!output.contains("task_normal_"));
    assert!(output.contains("background_color_hover = #0a0b0c 0\n"));
    assert!(output.contains("border_color_pressed = #0d0e0f 20\n"));
    assert!(output.contains("taskbar_background_id = 1\n"));
    assert!(output.contains("taskbar_active_background_id = 2\n"));
    assert!(output.contains("taskbar_name_background_id = 2\n"));
    assert!(output.contains("taskbar_name_active_background_id = 3\n"));
    assert!(output.contains("background_color_hover = #abcdef 40\n"));
    assert!(output.contains("background_color_pressed = #fedcba 50\n"));
    assert!(output.contains("border_color_pressed = #00ff00 10\n"));
    assert!(output.contains("task_active_font_color = #ffff00 90\n"));
    assert!(output.contains("task_iconified_icon_asb = 80 -10 -20\n"));
    assert!(output.contains("task_urgent_background_id = 3\n"));
    assert!(output.contains("execp = new\n"));
    assert!(output.contains("execp_tooltip = \n"));
    assert!(output.contains("button = new\n"));
    assert!(output.contains("separator = new\n"));
    assert!(output.contains("panel_monitor = DisplayPort-2\n"));
    assert!(output.contains("systray_monitor = primary\n"));
    assert!(output.contains("startup_notifications = 1\n"));
    assert!(output.contains("mouse_right = maximize_restore\n"));

    let (reparsed, report) = parse(&output);
    assert!(
        report.unknown_keys.is_empty(),
        "synthetic output: {:?}\n{output}",
        report.warnings
    );
    assert!(
        report.warnings.is_empty(),
        "synthetic output warnings: {:?}\n{output}",
        report.warnings
    );
    assert_eq!(
        original, reparsed,
        "synthetic config does not round-trip\n{output}"
    );
    assert_eq!(write_config(&reparsed), output);
}

#[test]
fn empty_border_sides_round_trip_with_nonzero_width() {
    let text = "\
panel_items = T
panel_position = bottom center horizontal
panel_background_id = 1
rounded = 0
border_sides =
border_width = 2
";
    let (original, report) = parse(text);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let background = &original.backgrounds[1];
    assert_eq!(background.border_mask, BorderSides::default());
    assert_eq!(background.border_width, 2);

    let output = write_config(&original);
    let sides = output
        .find("border_sides = \n")
        .expect("an empty border_sides line");
    let width = output
        .find("border_width = 2\n")
        .expect("the border width line");
    assert!(
        sides < width,
        "border_sides must precede border_width\n{output}"
    );

    let (reparsed, report) = parse(&output);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(original, reparsed);
}

#[test]
fn default_separator_color_round_trips_by_omission() {
    let text = "\
panel_items = T
panel_position = bottom center horizontal
separator = new
";
    let (original, report) = parse(text);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(original.separators.len(), 1);
    assert_eq!(
        original.separators[0].color,
        SeparatorConfig::default().color
    );

    let output = write_config(&original);
    assert!(
        !output.contains("separator_color = "),
        "0.5 channels are not representable in #rrggbb\n{output}"
    );
    let (reparsed, report) = parse(&output);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(original, reparsed);
}

#[test]
fn explicit_separator_color_is_preserved() {
    let text = "\
panel_items = T
panel_position = bottom center horizontal
separator = new
separator_color = #808080 90
";
    let (original, report) = parse(text);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_ne!(
        original.separators[0].color,
        SeparatorConfig::default().color
    );

    let output = write_config(&original);
    assert!(
        output.contains("separator_color = #808080 90\n"),
        "an explicit non-default color must not be omitted\n{output}"
    );
    let (reparsed, report) = parse(&output);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(original, reparsed);
}

#[test]
fn embedded_carriage_returns_are_written_raw() {
    let text = "panel_items = T\npanel_position = bottom center horizontal\n\
panel_window_name = a\rb\n";
    let (original, report) = parse(text);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(original.panel.window_name, "a\rb");

    let output = write_config(&original);
    assert!(output.contains("panel_window_name = a\rb\n"), "{output}");
    let (reparsed, report) = parse(&output);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(original, reparsed);
}

#[test]
fn default_config_only_gains_presence_flags() {
    let default = Config::default_tint2();
    assert!(!default.panel.items_set);
    assert!(!default.panel.position_set);
    let output = write_config(&default);
    assert!(output.ends_with('\n'));

    let (reparsed, report) = parse(&output);
    assert!(report.unknown_keys.is_empty(), "{:?}", report.warnings);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);

    let mut expected = default.clone();
    expected.panel.items_set = true;
    expected.panel.position_set = true;
    assert_eq!(
        expected, reparsed,
        "only items_set/position_set may differ\n{output}"
    );
    assert_eq!(write_config(&reparsed), output);
}

#[test]
fn finalized_nordic_dump_parses_without_warnings() {
    let text = include_str!("../../../tests/fixtures/nordic.tint2rc");
    let (mut config, report) = parse(text);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    config.finalize(3440, 1440);

    let output = write_config(&config);
    assert!(output.ends_with('\n'));

    let (reparsed, report) = parse(&output);
    assert!(
        report.unknown_keys.is_empty(),
        "{:?}\n{output}",
        report.warnings
    );
    assert!(
        report.warnings.is_empty(),
        "{:?}\n{output}",
        report.warnings
    );

    // Finalization fills the taskbar-name font while leaving has_font false;
    // the dump reparses it as an explicit font. Equality is intentionally not
    // asserted: a finalized config is a debug dump.
    assert_eq!(config.taskbar.name.font.as_deref(), Some("sans Bold 10"));
    assert!(!config.taskbar.name.has_font);
    assert!(reparsed.taskbar.name.has_font);
    assert_ne!(config, reparsed);
}

#[test]
fn color_stop_offsets_round_trip_with_two_six_and_twelve_decimals() {
    let text = "\
panel_items = T
panel_position = bottom center horizontal
gradient = vertical
start_color = #000000 50
end_color = #000000 50
color_stop = 50.00 #111111 50
color_stop = 70.000000 #222222 60
color_stop = 33.333333333333 #333333 70
color_stop = 0.000000000001 #444444 80
color_stop = 99.999999999999 #555555 90
";
    let (original, report) = parse(text);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(original.gradients[1].stops.len(), 5);

    let output = write_config(&original);
    assert!(output.contains("color_stop = 50 #111111 50\n"), "{output}");
    assert!(output.contains("color_stop = 70 #222222 60\n"), "{output}");
    assert!(
        output.contains("color_stop = 33.333333333333 #333333 70\n"),
        "{output}"
    );

    let (reparsed, report) = parse(&output);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(original, reparsed);
}

#[test]
fn non_finite_scales_use_parseable_tokens() {
    let text = "\
panel_items = T
panel_position = bottom center horizontal
scale_relative_to_dpi = 1e400
scale_relative_to_screen_height = -1e400
";
    let (original, report) = parse(text);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert!(original.ui_scale_dpi_ref.is_infinite());
    assert!(original.ui_scale_dpi_ref > 0.0);
    assert!(original.ui_scale_monitor_size_ref.is_infinite());
    assert!(original.ui_scale_monitor_size_ref < 0.0);

    let output = write_config(&original);
    assert!(
        output.contains("scale_relative_to_dpi = 1e400\n"),
        "{output}"
    );
    assert!(
        output.contains("scale_relative_to_screen_height = -1e400\n"),
        "{output}"
    );
    assert!(
        !output.contains("inf") && !output.contains("NaN"),
        "{output}"
    );

    let (reparsed, report) = parse(&output);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(original, reparsed);

    // NaN has no config token; the writer emits 0 and documents the loss.
    let mut nan_config = Config::default_tint2();
    nan_config.ui_scale_dpi_ref = f64::NAN;
    let output = write_config(&nan_config);
    assert!(
        output.contains("scale_relative_to_dpi = 0\n"),
        "NaN must not be written as text\n{output}"
    );
    assert!(!output.contains("NaN"), "{output}");
}
