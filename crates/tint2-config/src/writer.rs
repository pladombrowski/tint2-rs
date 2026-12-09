//! Deterministic `key = value` writer for tint2 configurations.
//!
//! The writer exists for tests and for a future `--dump-config`; it is not a
//! `tint2conf` replacement. Its exact round-trip guarantee
//! (`parse_str(default, write_config(&parsed)) == parsed`) is scoped to the 13
//! bundled fixtures: `tests/fixtures/nordic.tint2rc` plus every theme in
//! `assets/themes/`. The output has a canonical key order independent of the
//! input file order; other parsed, finalized or programmatically built configs
//! are best-effort debug dumps.
//!
//! Known limitations outside that contract:
//!
//! * Finalization state has no config representation: default fonts are filled
//!   while `has_font` stays `false` (reparse sets it `true`), hover/pressed and
//!   task per-state values are inherited, and `PanelConfig::scale_dpi_ref` /
//!   `scale_screen_ref` are copied from the global scale values.
//! * Colors whose `f64` channels are not representable in `#rrggbb` are
//!   quantized. The default separator color (`0.5/0.5/0.5`) is omitted so the
//!   parser default reproduces it; other such colors are programmatic.
//! * `has_content_tint` depends on parse order: a task background assigned
//!   before its referenced background gets a tint weight parses `false`, while
//!   the writer emits backgrounds first and the reparse computes `true`.
//! * Fields with no config key are dropped: gradient control points, background
//!   0 radius, mouse tilt actions, and the C `Maximize`/`Restore` actions.
//! * Timeouts are six-decimal seconds, so sub-millisecond input digits can
//!   shift the parsed millisecond value by one. `color_stop` offsets no longer
//!   use the old six-decimal truncation: they use the shortest round-trippable
//!   `f64` percentage, so parse-origin offsets with 2, 6 and 12+ decimal
//!   places keep their precision; arbitrary programmatic offsets can still
//!   change by one ulp.
//! * Non-finite values: NaN is written as `0` (no config token exists);
//!   `+inf`/`-inf` are written as `1e400`/`-1e400`, which `c_atof` reads back
//!   as the same infinities. Derived percentages (`#rrggbb` alpha and tint
//!   weights) quantize or saturate non-finite input.
//! * `panel_items` and `panel_position` are always emitted, so a default or
//!   keyless config gains `items_set`/`position_set = true`.
//! * Values are single-line raw text: newlines would break the format and
//!   trailing spaces are stripped by the parser; the writer does not escape.
//!   An embedded `\r` is preserved by the parser and written raw, but it is not
//!   escaped and may be treated as a line break by other readers. A debug
//!   assertion rejects newlines in tests.
//!
//! The output is deterministic: fixed field order, no map iteration, one
//! `key = value` per line with single spaces, `\n` line endings and a trailing
//! newline.

use crate::model::*;

/// Serializes `config` as a deterministic tint2rc-style document.
///
/// Exact round-trip is guaranteed only for the bundled fixtures; see the
/// module docs for the limitation list. `panel_items` and `panel_position` are
/// always emitted, so a config parsed without those keys gains
/// `items_set`/`position_set = true` on a writer round-trip.
pub fn write_config(config: &Config) -> String {
    let mut writer = Writer::new();
    writer.gradients(config);
    writer.backgrounds(config);
    writer.panel(config);
    writer.taskbar(config);
    writer.task(config);
    writer.systray(config);
    writer.launcher(config);
    writer.clock(config);
    writer.battery(config);
    writer.tooltip(config);
    writer.execps(config);
    writer.buttons(config);
    writer.separators(config);
    writer.mouse(config);
    writer.out
}

/// Accumulates the serialized document.
struct Writer {
    out: String,
}

impl Writer {
    fn new() -> Self {
        Writer { out: String::new() }
    }

    /// Emits a section header like `themes/tint2rc`.
    fn group(&mut self, name: &str) {
        self.out
            .push_str("#-------------------------------------\n# ");
        self.out.push_str(name);
        self.out
            .push_str("\n#-------------------------------------\n");
    }

    fn line(&mut self, key: &str, value: &str) {
        debug_assert!(
            !value.contains('\n'),
            "writer value for {key} must stay on a single line"
        );
        self.out.push_str(key);
        self.out.push_str(" = ");
        self.out.push_str(value);
        self.out.push('\n');
    }

    fn int(&mut self, key: &str, value: i32) {
        self.line(key, &value.to_string());
    }

    fn boolean(&mut self, key: &str, value: bool) {
        self.int(key, value as i32);
    }

    fn optional(&mut self, key: &str, value: Option<&str>) {
        if let Some(value) = value {
            self.line(key, value);
        }
    }

    /// `key = first second`, for keys without a spacing token.
    fn pair(&mut self, key: &str, first: i32, second: i32) {
        self.line(key, &format!("{first} {second}"));
    }

    /// `key = xlr y spacing`, for keys that read all three tokens.
    fn triple(&mut self, key: &str, first: i32, second: i32, third: i32) {
        self.line(key, &format!("{first} {second} {third}"));
    }

    fn color(&mut self, key: &str, color: Color) {
        self.line(key, &color_text(color));
    }

    fn asb(&mut self, key: &str, asb: Asb) {
        self.line(key, &asb_text(asb));
    }

    /// Seconds with six decimals, as read by the `atof` timeout keys.
    fn seconds(&mut self, key: &str, milliseconds: i32) {
        self.line(key, &format!("{:.6}", f64::from(milliseconds) / 1000.0));
    }
}

/// `#rrggbb` from the quantized channels plus the alpha percentage.
fn color_text(color: Color) -> String {
    let (red, green, blue) = color.rgb8_tuple();
    format!(
        "#{red:02x}{green:02x}{blue:02x} {}",
        percent_int(color.alpha)
    )
}

/// Whole percent for an `atoi(value) / 100.0` weighted ratio.
fn percent_int(ratio: f64) -> i32 {
    (ratio * 100.0).round() as i32
}

/// Raw `f64` text that [`crate::parser::parse_str`] reads back.
///
/// `c_atof` has no NaN token, so NaN is written as `0`; infinities use an
/// exponent that overflows to the same infinity during parsing.
fn float_text(value: f64) -> String {
    if value.is_nan() {
        "0".to_owned()
    } else if value == f64::INFINITY {
        "1e400".to_owned()
    } else if value == f64::NEG_INFINITY {
        "-1e400".to_owned()
    } else {
        value.to_string()
    }
}

fn asb_text(asb: Asb) -> String {
    format!("{} {} {}", asb.alpha, asb.saturation, asb.brightness)
}

/// Border letters in the `TBLR` order used by `themes/tint2rc`.
fn border_letters(mask: BorderSides) -> String {
    let mut letters = String::new();
    for (side, letter) in [
        (BorderSides::TOP, 'T'),
        (BorderSides::BOTTOM, 'B'),
        (BorderSides::LEFT, 'L'),
        (BorderSides::RIGHT, 'R'),
    ] {
        if mask.contains(side) {
            letters.push(letter);
        }
    }
    letters
}

fn monitor_text(monitor: &MonitorSelection) -> String {
    match monitor {
        MonitorSelection::All => "all".to_owned(),
        MonitorSelection::Primary => "primary".to_owned(),
        MonitorSelection::Index(index) => index.saturating_add(1).to_string(),
        MonitorSelection::Name(name) => name.clone(),
    }
}

fn gradient_kind_text(kind: GradientKind) -> &'static str {
    match kind {
        GradientKind::Vertical => "vertical",
        GradientKind::Horizontal => "horizontal",
        GradientKind::Radial => "radial",
    }
}

fn layer_text(layer: Layer) -> &'static str {
    match layer {
        Layer::Bottom => "bottom",
        Layer::Normal => "normal",
        Layer::Top => "top",
    }
}

fn strut_policy_text(policy: StrutPolicy) -> &'static str {
    match policy {
        StrutPolicy::Minimum => "minimum",
        StrutPolicy::FollowSize => "follow_size",
        StrutPolicy::None => "none",
    }
}

fn taskbar_mode_text(mode: TaskbarMode) -> &'static str {
    match mode {
        TaskbarMode::SingleDesktop => "single_desktop",
        TaskbarMode::MultiDesktop => "multi_desktop",
    }
}

/// `None` for `NoSort`, which has no valid config token.
fn taskbar_sort_text(sort: TaskbarSort) -> Option<&'static str> {
    match sort {
        TaskbarSort::NoSort => None,
        TaskbarSort::Center => Some("center"),
        TaskbarSort::Title => Some("title"),
        TaskbarSort::Application => Some("application"),
        TaskbarSort::Lru => Some("lru"),
        TaskbarSort::Mrv => Some("mru"),
    }
}

fn alignment_text(alignment: Alignment) -> &'static str {
    match alignment {
        Alignment::Left => "left",
        Alignment::Center => "center",
        Alignment::Right => "right",
    }
}

fn systray_sort_text(sort: SystraySort) -> &'static str {
    match sort {
        SystraySort::Ascending => "ascending",
        SystraySort::Descending => "descending",
        SystraySort::Left2Right => "left2right",
        SystraySort::Right2Left => "right2left",
    }
}

fn separator_style_text(style: SeparatorStyle) -> &'static str {
    match style {
        SeparatorStyle::Empty => "empty",
        SeparatorStyle::Line => "line",
        SeparatorStyle::Dots => "dots",
    }
}

/// Config tokens accepted by C `get_action`.
///
/// `Maximize` and `Restore` exist in the C enum but are unreachable from a
/// config file (no token parses to them); they are written best-effort.
fn mouse_action_text(action: MouseAction) -> &'static str {
    match action {
        MouseAction::None => "none",
        MouseAction::Close => "close",
        MouseAction::Toggle => "toggle",
        MouseAction::Iconify => "iconify",
        MouseAction::Shade => "shade",
        MouseAction::ToggleIconify => "toggle_iconify",
        MouseAction::MaximizeRestore => "maximize_restore",
        MouseAction::Maximize => "maximize",
        MouseAction::Restore => "restore",
        MouseAction::DesktopLeft => "desktop_left",
        MouseAction::DesktopRight => "desktop_right",
        MouseAction::NextTask => "next_task",
        MouseAction::PrevTask => "prev_task",
    }
}

/// Task-state key: bare `task_<suffix>` for normal, `task_<state>_<suffix>`
/// otherwise.
fn task_key(state: TaskState, suffix: &str) -> String {
    match state {
        TaskState::Normal => format!("task_{suffix}"),
        TaskState::Active => format!("task_active_{suffix}"),
        TaskState::Iconified => format!("task_iconified_{suffix}"),
        TaskState::Urgent => format!("task_urgent_{suffix}"),
    }
}

impl Writer {
    /// Built-in gradient 0 is implicit; its control keys appear before the
    /// first `gradient` line, which is why this group comes first.
    fn gradients(&mut self, config: &Config) {
        self.group("Gradients");
        if let Some(gradient) = config.gradients.first()
            && gradient != &Gradient::default()
        {
            self.gradient_colors(gradient);
        }
        for gradient in config.gradients.iter().skip(1) {
            self.line("gradient", gradient_kind_text(gradient.kind));
            self.gradient_colors(gradient);
        }
    }

    fn gradient_colors(&mut self, gradient: &Gradient) {
        self.color("start_color", gradient.start_color);
        self.color("end_color", gradient.end_color);
        for stop in &gradient.stops {
            self.line(
                "color_stop",
                &format!(
                    "{} {}",
                    float_text(stop.offset * 100.0),
                    color_text(stop.color)
                ),
            );
        }
    }

    /// Built-in background 0 is implicit; its keys appear before the first
    /// `rounded` line, which opens background 1.
    fn backgrounds(&mut self, config: &Config) {
        self.group("Backgrounds");
        if let Some(background) = config.backgrounds.first()
            && background != &Background::default()
        {
            self.background_fields(background);
        }
        for background in config.backgrounds.iter().skip(1) {
            self.int("rounded", background.radius);
            self.background_fields(background);
        }
    }

    /// Fields shared by background 0 and the `rounded`-opened backgrounds.
    ///
    /// Hover/pressed colors are written only when the parse flags are set:
    /// unset values are inherited by the next `rounded` line, exactly as in
    /// the original parse. `border_sides` comes before `border_width` because
    /// the parser zeroes the width when the sides mask is empty.
    fn background_fields(&mut self, background: &Background) {
        self.line("border_sides", &border_letters(background.border_mask));
        self.int("border_width", background.border_width);
        if background.border_content_tint_weight != 0.0 {
            self.int(
                "border_content_tint_weight",
                percent_int(background.border_content_tint_weight),
            );
        }
        if background.fill_content_tint_weight != 0.0 {
            self.int(
                "background_content_tint_weight",
                percent_int(background.fill_content_tint_weight),
            );
        }
        self.color("background_color", background.fill);
        self.color("border_color", background.border);
        if background.fill_hover_set {
            self.color("background_color_hover", background.fill_hover);
        }
        if background.border_hover_set {
            self.color("border_color_hover", background.border_hover);
        }
        if background.fill_pressed_set {
            self.color("background_color_pressed", background.fill_pressed);
        }
        if background.border_pressed_set {
            self.color("border_color_pressed", background.border_pressed);
        }
        for (state, key) in [
            (MouseState::Normal, "gradient_id"),
            (MouseState::Over, "gradient_id_hover"),
            (MouseState::Down, "gradient_id_pressed"),
        ] {
            if let Some(id) = background.gradient_ids[state as usize] {
                self.int(key, id as i32);
            }
        }
    }

    fn panel(&mut self, config: &Config) {
        self.group("Panel");
        let panel = &config.panel;
        self.line("panel_items", &panel.items);
        if panel.width != 0
            || panel.height != 0
            || panel.fractional_width
            || panel.fractional_height
        {
            let mut size = panel.width.to_string();
            if panel.fractional_width {
                size.push('%');
            }
            size.push(' ');
            size.push_str(&panel.height.to_string());
            if panel.fractional_height {
                size.push('%');
            }
            self.line("panel_size", &size);
        }
        self.pair("panel_margin", panel.margin_x, panel.margin_y);
        self.triple(
            "panel_padding",
            panel.padding_xlr,
            panel.padding_y,
            panel.padding_x,
        );
        self.int("panel_background_id", panel.background as i32);
        let vertical = if panel.position.contains(Position::TOP) {
            "top"
        } else if panel.position.contains(Position::BOTTOM) {
            "bottom"
        } else {
            "center"
        };
        let horizontal = if panel.position.contains(Position::LEFT) {
            "left"
        } else if panel.position.contains(Position::RIGHT) {
            "right"
        } else {
            "center"
        };
        self.line(
            "panel_position",
            &format!(
                "{vertical} {horizontal} {}",
                if panel.horizontal {
                    "horizontal"
                } else {
                    "vertical"
                }
            ),
        );
        self.line("panel_layer", layer_text(panel.layer));
        self.line("panel_monitor", &monitor_text(&panel.monitor));
        self.boolean("panel_dock", panel.dock);
        self.boolean("panel_pivot_struts", panel.pivot_struts);
        if panel.window_name != "tint2" {
            self.line("panel_window_name", &panel.window_name);
        }
        self.boolean("wm_menu", panel.wm_menu);
        self.boolean("autohide", panel.autohide);
        self.seconds("autohide_show_timeout", panel.autohide_show_ms);
        self.seconds("autohide_hide_timeout", panel.autohide_hide_ms);
        self.int("autohide_height", panel.autohide_height);
        self.boolean("panel_shrink", panel.shrink);
        self.line("strut_policy", strut_policy_text(panel.strut_policy));
        self.boolean("font_shadow", panel.font_shadow);
        self.boolean("mouse_effects", panel.mouse_effects);
        self.asb("mouse_hover_icon_asb", panel.mouse_over_asb);
        self.asb("mouse_pressed_icon_asb", panel.mouse_pressed_asb);
        self.boolean("disable_transparency", panel.disable_transparency);
        self.int("urgent_nb_of_blink", panel.urgent_blink_count);
        if config.ui_scale_dpi_ref != 0.0 {
            self.line(
                "scale_relative_to_dpi",
                &float_text(config.ui_scale_dpi_ref),
            );
        }
        if config.ui_scale_monitor_size_ref != 0.0 {
            self.line(
                "scale_relative_to_screen_height",
                &float_text(config.ui_scale_monitor_size_ref),
            );
        }
    }

    fn taskbar(&mut self, config: &Config) {
        self.group("Taskbar");
        let taskbar = &config.taskbar;
        self.line("taskbar_mode", taskbar_mode_text(taskbar.mode));
        self.boolean("taskbar_distribute_size", taskbar.distribute_size);
        self.triple(
            "taskbar_padding",
            taskbar.padding_xlr,
            taskbar.padding_y,
            taskbar.padding_x,
        );
        emit_taskbar_backgrounds(
            self,
            "taskbar_background_id",
            "taskbar_active_background_id",
            taskbar.background_mask,
            taskbar.background,
        );
        self.boolean("taskbar_name", taskbar.name.enabled);
        self.boolean("taskbar_hide_inactive_tasks", taskbar.hide_inactive_tasks);
        self.boolean(
            "taskbar_hide_different_monitor",
            taskbar.hide_different_monitor,
        );
        self.boolean(
            "taskbar_hide_different_desktop",
            taskbar.hide_different_desktop,
        );
        self.boolean("taskbar_hide_if_empty", taskbar.hide_if_empty);
        self.boolean(
            "taskbar_always_show_all_desktop_tasks",
            taskbar.always_show_all_desktop_tasks,
        );
        self.pair(
            "taskbar_name_padding",
            taskbar.name.padding_xlr,
            taskbar.name.padding_y,
        );
        emit_taskbar_backgrounds(
            self,
            "taskbar_name_background_id",
            "taskbar_name_active_background_id",
            taskbar.background_name_mask,
            taskbar.background_name,
        );
        self.optional("taskbar_name_font", taskbar.name.font.as_deref());
        self.color("taskbar_name_font_color", taskbar.name.font_color);
        self.color(
            "taskbar_name_active_font_color",
            taskbar.name.active_font_color,
        );
        if let Some(sort) = taskbar_sort_text(taskbar.sort) {
            self.line("taskbar_sort_order", sort);
        }
        self.line("task_align", alignment_text(taskbar.alignment));
    }

    fn task(&mut self, config: &Config) {
        self.group("Task");
        let task = &config.task;
        self.boolean("task_text", task.text);
        self.boolean("task_icon", task.icon);
        self.boolean("task_centered", task.centered);
        if task.maximum_width != 0 || task.maximum_height != 0 {
            self.pair("task_maximum_size", task.maximum_width, task.maximum_height);
        }
        self.triple(
            "task_padding",
            task.padding_xlr,
            task.padding_y,
            task.padding_x,
        );
        self.optional("task_font", task.font.as_deref());
        self.boolean("task_tooltip", task.tooltip);
        self.boolean("task_thumbnail", task.thumbnail);
        if task.thumbnail_width != 0 {
            self.int("task_thumbnail_size", task.thumbnail_width);
        }
        for state in TaskState::ALL {
            let index = state as usize;
            if task.font_color_mask & (1 << index) != 0 {
                self.color(&task_key(state, "font_color"), task.font_color[index]);
            }
        }
        for state in TaskState::ALL {
            let index = state as usize;
            if task.asb_mask & (1 << index) != 0 {
                self.asb(&task_key(state, "icon_asb"), task.icon_asb[index]);
            }
        }
        for state in TaskState::ALL {
            let index = state as usize;
            if task.background_mask & (1 << index) != 0 {
                self.int(
                    &task_key(state, "background_id"),
                    task.background[index] as i32,
                );
            }
        }
    }

    fn systray(&mut self, config: &Config) {
        self.group("Systray");
        let systray = &config.systray;
        self.triple(
            "systray_padding",
            systray.padding_xlr,
            systray.padding_y,
            systray.padding_x,
        );
        self.int("systray_background_id", systray.background as i32);
        self.line("systray_sort", systray_sort_text(systray.sort));
        self.int("systray_icon_size", systray.icon_size);
        self.asb("systray_icon_asb", systray.icon_asb);
        self.line("systray_monitor", &monitor_text(&systray.monitor));
        self.optional("systray_name_filter", systray.name_filter.as_deref());
    }

    fn launcher(&mut self, config: &Config) {
        self.group("Launcher");
        let launcher = &config.launcher;
        self.triple(
            "launcher_padding",
            launcher.padding_xlr,
            launcher.padding_y,
            launcher.padding_x,
        );
        self.int("launcher_background_id", launcher.background as i32);
        self.int(
            "launcher_icon_background_id",
            launcher.icon_background as i32,
        );
        self.int("launcher_icon_size", launcher.icon_size);
        for app in &launcher.item_apps {
            self.line("launcher_item_app", app);
        }
        for directory in &launcher.apps_dirs {
            self.line("launcher_apps_dir", directory);
        }
        self.optional("launcher_icon_theme", launcher.icon_theme.as_deref());
        self.boolean("launcher_icon_theme_override", launcher.icon_theme_override);
        self.asb("launcher_icon_asb", launcher.icon_asb);
        self.boolean("launcher_tooltip", launcher.tooltip);
        if config.startup_notifications {
            self.boolean("startup_notifications", true);
        }
    }

    fn clock(&mut self, config: &Config) {
        self.group("Clock");
        let clock = &config.clock;
        self.optional("time1_format", clock.time1_format.as_deref());
        self.optional("time2_format", clock.time2_format.as_deref());
        self.optional("time1_timezone", clock.time1_timezone.as_deref());
        self.optional("time2_timezone", clock.time2_timezone.as_deref());
        self.optional("clock_tooltip", clock.tooltip_format.as_deref());
        self.optional("clock_tooltip_timezone", clock.tooltip_timezone.as_deref());
        self.optional("time1_font", clock.time1_font.as_deref());
        self.optional("time2_font", clock.time2_font.as_deref());
        self.color("clock_font_color", clock.font_color);
        self.triple(
            "clock_padding",
            clock.padding_xlr,
            clock.padding_y,
            clock.padding_x,
        );
        self.int("clock_background_id", clock.background as i32);
        self.optional("clock_lclick_command", clock.lclick_command.as_deref());
        self.optional("clock_mclick_command", clock.mclick_command.as_deref());
        self.optional("clock_rclick_command", clock.rclick_command.as_deref());
        self.optional("clock_uwheel_command", clock.uwheel_command.as_deref());
        self.optional("clock_dwheel_command", clock.dwheel_command.as_deref());
    }

    fn battery(&mut self, config: &Config) {
        self.group("Battery");
        let battery = &config.battery;
        self.optional("bat1_format", battery.bat1_format.as_deref());
        self.optional("bat2_format", battery.bat2_format.as_deref());
        self.optional("bat1_font", battery.bat1_font.as_deref());
        self.optional("bat2_font", battery.bat2_font.as_deref());
        self.color("battery_font_color", battery.font_color);
        self.triple(
            "battery_padding",
            battery.padding_xlr,
            battery.padding_y,
            battery.padding_x,
        );
        self.int("battery_background_id", battery.background as i32);
        self.int("battery_hide", battery.percentage_hide);
        self.boolean("battery_tooltip", battery.tooltip);
        self.int("battery_low_status", i32::from(battery.low_status));
        self.optional("battery_low_cmd", battery.low_cmd.as_deref());
        self.optional("battery_full_cmd", battery.full_cmd.as_deref());
        self.optional("ac_connected_cmd", battery.ac_connected_cmd.as_deref());
        self.optional(
            "ac_disconnected_cmd",
            battery.ac_disconnected_cmd.as_deref(),
        );
        self.optional("battery_lclick_command", battery.lclick_command.as_deref());
        self.optional("battery_mclick_command", battery.mclick_command.as_deref());
        self.optional("battery_rclick_command", battery.rclick_command.as_deref());
        self.optional("battery_uwheel_command", battery.uwheel_command.as_deref());
        self.optional("battery_dwheel_command", battery.dwheel_command.as_deref());
    }

    fn tooltip(&mut self, config: &Config) {
        self.group("Tooltip");
        let tooltip = &config.tooltip;
        self.optional("tooltip_font", tooltip.font.as_deref());
        self.color("tooltip_font_color", tooltip.font_color);
        self.int("tooltip_background_id", tooltip.background as i32);
        self.pair("tooltip_padding", tooltip.padding_x, tooltip.padding_y);
        self.seconds("tooltip_show_timeout", tooltip.show_timeout_ms);
        self.seconds("tooltip_hide_timeout", tooltip.hide_timeout_ms);
    }

    fn execps(&mut self, config: &Config) {
        self.group("Executors");
        for execp in &config.execps {
            self.line("execp", "new");
            self.line("execp_name", &execp.name);
            self.optional("execp_command", execp.command.as_deref());
            self.int("execp_interval", execp.interval);
            self.line("execp_monitor", &monitor_text(&execp.monitor));
            self.boolean("execp_has_icon", execp.has_icon);
            self.boolean("execp_cache_icon", execp.cache_icon);
            self.int("execp_icon_w", execp.icon_w);
            self.int("execp_icon_h", execp.icon_h);
            if execp.has_user_tooltip {
                self.line("execp_tooltip", execp.tooltip.as_deref().unwrap_or(""));
            }
            self.boolean("execp_centered", execp.centered);
            self.optional("execp_font", execp.font.as_deref());
            self.color("execp_font_color", execp.font_color);
            self.int("execp_continuous", execp.continuous);
            self.boolean("execp_markup", execp.has_markup);
            self.optional("execp_lclick_command", execp.lclick_command.as_deref());
            self.optional("execp_mclick_command", execp.mclick_command.as_deref());
            self.optional("execp_rclick_command", execp.rclick_command.as_deref());
            self.optional("execp_uwheel_command", execp.uwheel_command.as_deref());
            self.optional("execp_dwheel_command", execp.dwheel_command.as_deref());
            self.triple(
                "execp_padding",
                execp.padding_xlr,
                execp.padding_y,
                execp.padding_x,
            );
            self.int("execp_background_id", execp.background as i32);
        }
    }

    fn buttons(&mut self, config: &Config) {
        self.group("Buttons");
        for button in &config.buttons {
            self.line("button", "new");
            self.optional("button_icon", button.icon_name.as_deref());
            self.optional("button_text", button.text.as_deref());
            self.optional("button_tooltip", button.tooltip.as_deref());
            self.boolean("button_centered", button.centered);
            self.int("button_max_icon_size", button.max_icon_size);
            self.optional("button_font", button.font.as_deref());
            self.color("button_font_color", button.font_color);
            self.optional("button_lclick_command", button.lclick_command.as_deref());
            self.optional("button_mclick_command", button.mclick_command.as_deref());
            self.optional("button_rclick_command", button.rclick_command.as_deref());
            self.optional("button_uwheel_command", button.uwheel_command.as_deref());
            self.optional("button_dwheel_command", button.dwheel_command.as_deref());
            self.triple(
                "button_padding",
                button.padding_xlr,
                button.padding_y,
                button.padding_x,
            );
            self.int("button_background_id", button.background as i32);
        }
    }

    fn separators(&mut self, config: &Config) {
        self.group("Separators");
        let default_color = SeparatorConfig::default().color;
        for separator in &config.separators {
            self.line("separator", "new");
            self.line("separator_style", separator_style_text(separator.style));
            // The default separator color is 0.5/0.5/0.5, which has no exact
            // `#rrggbb` representation; omitting it keeps the parser default.
            if separator.color != default_color {
                self.color("separator_color", separator.color);
            }
            self.int("separator_size", separator.thickness);
            self.triple(
                "separator_padding",
                separator.padding_xlr,
                separator.padding_y,
                separator.padding_x,
            );
            self.int("separator_background_id", separator.background as i32);
        }
    }

    fn mouse(&mut self, config: &Config) {
        self.group("Mouse");
        let mouse = &config.mouse;
        self.line("mouse_left", mouse_action_text(mouse.left));
        self.line("mouse_middle", mouse_action_text(mouse.middle));
        self.line("mouse_right", mouse_action_text(mouse.right));
        self.line("mouse_scroll_up", mouse_action_text(mouse.scroll_up));
        self.line("mouse_scroll_down", mouse_action_text(mouse.scroll_down));
    }
}

/// Emits the normal key when bit 0 is set, then the active key for bit 1.
///
/// The parser copies the first normal value to active by itself, so writing
/// both stored values in this order reproduces the mask.
fn emit_taskbar_backgrounds(
    writer: &mut Writer,
    normal_key: &str,
    active_key: &str,
    mask: u8,
    backgrounds: [usize; TaskbarState::COUNT],
) {
    if mask & 1 != 0 {
        writer.int(
            normal_key,
            backgrounds[TaskbarState::Normal as usize] as i32,
        );
    }
    if mask & 2 != 0 {
        writer.int(
            active_key,
            backgrounds[TaskbarState::Active as usize] as i32,
        );
    }
}
