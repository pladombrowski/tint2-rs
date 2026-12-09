//! Exact tint2 17.0.2 default values.
//!
//! Values are ported from `default_panel()`, `default_taskbar()`,
//! `default_taskbarname()`, `default_systray()`, `default_launcher()`,
//! `default_clock()`, `default_battery()`, `default_tooltip()`,
//! `create_separator()`, `create_button()`, `create_execp()`,
//! `init_background()`, `init_gradient()` and `init_*()`.
//!
//! [`Config::default_tint2`] is the state *before* the config file is read
//! (C `default_panel()` and friends). [`Config::finalize`] applies the
//! post-parse defaults from `config_read_file()` and `init_*()`; it lives in
//! [`crate::finalize`] because it needs the reference monitor geometry.

use crate::model::*;

/// Applies a point-size delta and an optional bold weight to [`DEFAULT_FONT`].
///
/// C manipulates the Pango font description directly; this model stores raw
/// Pango font strings, so the size token is rewritten while keeping the
/// family. [`DEFAULT_FONT`] is `"sans 10"`, producing `"sans 9"` for
/// `(-1, false)` and `"sans Bold 10"` for `(0, true)`.
fn font_variant(delta_points: i32, bold: bool) -> String {
    let mut tokens: Vec<&str> = DEFAULT_FONT.split_whitespace().collect();
    let size = tokens
        .pop()
        .and_then(|token| token.parse::<f64>().ok())
        .unwrap_or(10.0)
        + f64::from(delta_points);
    let mut result = if tokens.is_empty() {
        "sans".to_owned()
    } else {
        tokens.join(" ")
    };
    if bold {
        result.push_str(" Bold");
    }
    result.push(' ');
    result.push_str(&size.to_string());
    result
}

/// Default font minus one point (C `pango_font_description_get_size() -
/// PANGO_SCALE`).
pub fn default_font_minus_one_point() -> String {
    font_variant(-1, false)
}

/// Default font, bold, same size.
pub fn default_font_bold() -> String {
    font_variant(0, true)
}

impl Default for Position {
    /// C `default_panel()` sets `panel_position = CENTER` before parsing.
    fn default() -> Self {
        Position::CENTER
    }
}

impl Default for MonitorSelection {
    /// C zero-initializes `panel_config.monitor` to monitor index 0.
    fn default() -> Self {
        MonitorSelection::Index(0)
    }
}

impl Default for Background {
    /// C `init_background()`: zeroed colors, all border sides enabled.
    fn default() -> Self {
        Background {
            fill: Color::TRANSPARENT,
            border: Color::TRANSPARENT,
            fill_hover: Color::TRANSPARENT,
            border_hover: Color::TRANSPARENT,
            fill_pressed: Color::TRANSPARENT,
            border_pressed: Color::TRANSPARENT,
            fill_hover_set: false,
            border_hover_set: false,
            fill_pressed_set: false,
            border_pressed_set: false,
            border_mask: BorderSides::ALL,
            border_width: 0,
            radius: 0,
            gradient_ids: [None; MouseState::COUNT],
            fill_content_tint_weight: 0.0,
            border_content_tint_weight: 0.0,
        }
    }
}

impl Gradient {
    /// C `init_gradient()`: creates the control points for `kind`.
    pub fn new(kind: GradientKind) -> Self {
        let constant = |value: f64| Offset {
            constant: Some(value),
            ..Offset::default()
        };
        let relative = |element: Element, variable: SizeVariable| Offset {
            constant: None,
            element,
            variable,
            multiplier: 1.0,
        };
        let (from, to) = match kind {
            GradientKind::Vertical => (
                ControlPoint {
                    offsets_y: vec![constant(0.0)],
                    ..ControlPoint::default()
                },
                ControlPoint {
                    offsets_y: vec![relative(Element::Own, SizeVariable::Height)],
                    ..ControlPoint::default()
                },
            ),
            GradientKind::Horizontal => (
                ControlPoint {
                    offsets_x: vec![constant(0.0)],
                    ..ControlPoint::default()
                },
                ControlPoint {
                    offsets_x: vec![relative(Element::Own, SizeVariable::Width)],
                    ..ControlPoint::default()
                },
            ),
            GradientKind::Radial => (
                ControlPoint {
                    offsets_x: vec![relative(Element::Own, SizeVariable::CenterX)],
                    offsets_y: vec![relative(Element::Own, SizeVariable::CenterY)],
                    offsets_r: vec![constant(0.0)],
                },
                ControlPoint {
                    offsets_x: vec![relative(Element::Own, SizeVariable::CenterX)],
                    offsets_y: vec![relative(Element::Own, SizeVariable::CenterY)],
                    offsets_r: vec![relative(Element::Own, SizeVariable::Radius)],
                },
            ),
        };
        Gradient {
            kind,
            start_color: Color::TRANSPARENT,
            end_color: Color::TRANSPARENT,
            stops: Vec::new(),
            from,
            to,
        }
    }
}

impl Default for Gradient {
    /// C `default_panel()` appends `init_gradient(GRADIENT_VERTICAL)`.
    fn default() -> Self {
        Gradient::new(GradientKind::Vertical)
    }
}

impl Default for PanelConfig {
    /// C `default_panel()` before any config file is read.
    fn default() -> Self {
        PanelConfig {
            items: String::new(),
            width: 0,
            height: 0,
            fractional_width: false,
            fractional_height: false,
            margin_x: 0,
            margin_y: 0,
            padding_xlr: 0,
            padding_y: 0,
            padding_x: 0,
            background: 0,
            position: Position::CENTER,
            horizontal: true,
            monitor: MonitorSelection::Index(0),
            layer: Layer::Bottom,
            dock: false,
            pivot_struts: false,
            window_name: "tint2".to_owned(),
            wm_menu: false,
            autohide: false,
            autohide_show_ms: 0,
            autohide_hide_ms: 0,
            autohide_height: 5,
            shrink: false,
            strut_policy: StrutPolicy::FollowSize,
            font_shadow: false,
            mouse_effects: true,
            mouse_over_asb: Asb::new(100, 0, 10),
            mouse_pressed_asb: Asb::new(100, 0, 0),
            disable_transparency: false,
            scale_dpi_ref: 0.0,
            scale_screen_ref: 0.0,
            urgent_blink_count: 14,
            position_set: false,
            items_set: false,
        }
    }
}

impl Default for SystrayConfig {
    /// C `default_systray()`.
    fn default() -> Self {
        SystrayConfig {
            padding_xlr: 0,
            padding_y: 0,
            padding_x: 0,
            background: 0,
            sort: SystraySort::Left2Right,
            icon_size: 0,
            icon_asb: Asb::new(100, 0, 0),
            monitor: MonitorSelection::Index(0),
            name_filter: None,
        }
    }
}

impl Default for LauncherConfig {
    /// C `default_launcher()`.
    fn default() -> Self {
        LauncherConfig {
            padding_xlr: 0,
            padding_y: 0,
            padding_x: 0,
            background: 0,
            icon_background: 0,
            icon_size: 0,
            item_apps: Vec::new(),
            apps_dirs: Vec::new(),
            icon_theme: None,
            icon_theme_override: false,
            icon_asb: Asb::new(100, 0, 0),
            tooltip: false,
        }
    }
}

impl Default for BatteryConfig {
    /// C `default_battery()`.
    fn default() -> Self {
        BatteryConfig {
            bat1_format: None,
            bat2_format: None,
            bat1_font: None,
            bat1_has_font: false,
            bat2_font: None,
            bat2_has_font: false,
            font_color: Color::TRANSPARENT,
            padding_xlr: 0,
            padding_y: 0,
            padding_x: 0,
            background: 0,
            percentage_hide: 101,
            tooltip: true,
            low_status: 0,
            low_cmd: None,
            full_cmd: None,
            ac_connected_cmd: None,
            ac_disconnected_cmd: None,
            lclick_command: None,
            mclick_command: None,
            rclick_command: None,
            uwheel_command: None,
            dwheel_command: None,
        }
    }
}

impl Default for TooltipConfig {
    /// C `default_tooltip()`.
    fn default() -> Self {
        TooltipConfig {
            font: None,
            has_font: false,
            font_color: Color {
                rgb: [1.0, 1.0, 1.0],
                alpha: 1.0,
            },
            background: 0,
            padding_x: 0,
            padding_y: 0,
            show_timeout_ms: 0,
            hide_timeout_ms: 0,
        }
    }
}

impl Default for ExecpConfig {
    /// C `create_execp()`.
    fn default() -> Self {
        ExecpConfig {
            name: String::new(),
            command: None,
            interval: 30,
            monitor: MonitorSelection::All,
            has_icon: false,
            cache_icon: true,
            icon_w: 0,
            icon_h: 0,
            has_user_tooltip: false,
            tooltip: None,
            centered: true,
            font: None,
            has_font: false,
            font_color: Color {
                rgb: [0.0, 0.0, 0.0],
                alpha: 0.5,
            },
            continuous: 0,
            has_markup: false,
            lclick_command: None,
            mclick_command: None,
            rclick_command: None,
            uwheel_command: None,
            dwheel_command: None,
            padding_xlr: 0,
            padding_y: 0,
            padding_x: 0,
            background: 0,
        }
    }
}

impl Default for ButtonConfig {
    /// C `create_button()`.
    fn default() -> Self {
        ButtonConfig {
            icon_name: None,
            text: None,
            tooltip: None,
            centered: true,
            max_icon_size: 0,
            font: None,
            has_font: false,
            font_color: Color {
                rgb: [0.0, 0.0, 0.0],
                alpha: 0.5,
            },
            lclick_command: None,
            mclick_command: None,
            rclick_command: None,
            uwheel_command: None,
            dwheel_command: None,
            padding_xlr: 0,
            padding_y: 0,
            padding_x: 0,
            background: 0,
        }
    }
}

impl Default for SeparatorConfig {
    /// C `create_separator()`.
    fn default() -> Self {
        SeparatorConfig {
            style: SeparatorStyle::Dots,
            color: Color {
                rgb: [0.5, 0.5, 0.5],
                alpha: 0.9,
            },
            thickness: 3,
            padding_xlr: 1,
            padding_y: 0,
            padding_x: 0,
            background: 0,
        }
    }
}

impl Default for MouseConfig {
    /// C `default_panel()`: `mouse_left = TOGGLE_ICONIFY`, the rest zero.
    fn default() -> Self {
        MouseConfig {
            left: MouseAction::ToggleIconify,
            middle: MouseAction::None,
            right: MouseAction::None,
            scroll_up: MouseAction::None,
            scroll_down: MouseAction::None,
            tilt_left: MouseAction::None,
            tilt_right: MouseAction::None,
        }
    }
}

impl Config {
    /// The exact C state before a config file is read: `default_panel()` and
    /// all widget `default_*()` functions, including background 0 (fully
    /// transparent) and gradient 0 (vertical).
    pub fn default_tint2() -> Self {
        Config {
            backgrounds: vec![Background::default()],
            gradients: vec![Gradient::default()],
            panel: PanelConfig::default(),
            taskbar: TaskbarConfig::default(),
            task: TaskConfig::default(),
            systray: SystrayConfig::default(),
            launcher: LauncherConfig::default(),
            clock: ClockConfig::default(),
            battery: BatteryConfig::default(),
            tooltip: TooltipConfig::default(),
            execps: Vec::new(),
            buttons: Vec::new(),
            separators: Vec::new(),
            mouse: MouseConfig::default(),
            ui_scale_dpi_ref: 0.0,
            ui_scale_monitor_size_ref: 0.0,
            startup_notifications: false,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config::default_tint2()
    }
}
