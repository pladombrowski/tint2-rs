//! Exact tint2 17.0.2 defaults.

use tint2_config::{
    Asb, Background, BatteryConfig, BorderSides, ButtonConfig, Color, Config, Element, ExecpConfig,
    Gradient, GradientKind, LauncherConfig, Layer, MonitorSelection, MouseAction, Offset, Position,
    SeparatorConfig, SeparatorStyle, SizeVariable, StrutPolicy, SystraySort, TaskState,
    TaskbarMode, TaskbarState, TooltipConfig,
};

#[test]
fn panel_defaults_match_c() {
    let c = Config::default_tint2();
    assert_eq!(c.panel.items, ""); // until parsed
    assert_eq!(c.panel.window_name, "tint2");
    assert_eq!(c.panel.layer, Layer::Bottom);
    assert_eq!(c.panel.strut_policy, StrutPolicy::FollowSize);
    assert_eq!(c.panel.autohide_height, 5);
    assert_eq!(c.panel.position, Position::CENTER);
    assert!(c.panel.horizontal);
    assert_eq!(c.panel.monitor, MonitorSelection::Index(0));
    assert_eq!(c.mouse.left, MouseAction::ToggleIconify);
    assert_eq!(c.mouse.middle, MouseAction::None);
    assert_eq!(c.mouse.tilt_left, MouseAction::None);
    assert_eq!(c.mouse.tilt_right, MouseAction::None);
    assert_eq!(c.task.maximum_width, 0);
    assert!(!c.task.tooltip);
    assert_eq!(c.taskbar.mode, TaskbarMode::SingleDesktop);
    assert_eq!(c.systray.sort, SystraySort::Left2Right);
    assert_eq!(c.systray.icon_asb, Asb::new(100, 0, 0));
    assert_eq!(c.systray.monitor, MonitorSelection::Index(0));
    assert_eq!(c.tooltip.font_color.alpha, 1.0);
    assert_eq!(c.execps.len(), 0);
    // background 0 must exist and be fully transparent
    assert_eq!(c.backgrounds.len(), 1);
    assert_eq!(c.backgrounds[0].fill.alpha, 0.0);
    assert_eq!(c.backgrounds[0].border_mask, BorderSides::ALL);
    assert_eq!(c.backgrounds[0].radius, 0);
    assert_eq!(c.gradients.len(), 1);
    assert_eq!(c.gradients[0].kind, GradientKind::Vertical);
    assert_eq!(c.gradients[0].from.offsets_y.len(), 1);
    assert_eq!(c.gradients[0].to.offsets_y.len(), 1);
    assert!(c.gradients[0].stops.is_empty());
}

#[test]
fn panel_position_is_a_bitflag_like_c() {
    let p = Position::CENTER | Position::LEFT;
    assert!(p.contains(Position::CENTER));
    assert!(p.contains(Position::LEFT));
    assert!(!p.contains(Position::RIGHT));
    assert_eq!(p & Position::LEFT, Position::LEFT);
    assert_eq!(Position::default(), Position::CENTER);

    let mut q = Position::BOTTOM;
    q |= Position::RIGHT;
    assert!(q.contains(Position::BOTTOM | Position::RIGHT));
}

#[test]
fn finalize_applies_config_only_defaults() {
    let mut c = Config::default_tint2();
    c.finalize(1920, 1080);

    // Legacy config: no panel_position, no panel_items.
    assert_eq!(c.panel.position, Position::BOTTOM);
    assert!(c.panel.horizontal);
    assert_eq!(c.panel.items, "T");

    // init_taskbar().
    assert!(c.task.text && c.task.icon);
    assert_eq!(c.task.thumbnail_width, 210);
    assert_eq!(c.task.font.as_deref(), Some("sans 9"));
    // init_taskbar_panel().
    assert_eq!(c.task.icon_asb[0], Asb::new(100, 0, 0));
    assert_eq!(c.task.icon_asb[1], c.task.icon_asb[0]);
    assert_eq!(c.task.icon_asb[2], c.task.icon_asb[0]);
    assert_eq!(c.task.icon_asb[3], c.task.icon_asb[1]);
    assert_eq!(c.task.background, [0, 0, 0, 0]);
    assert_eq!(
        c.task.font_color[TaskState::Normal as usize],
        Color {
            rgb: [1.0, 1.0, 1.0],
            alpha: 1.0,
        }
    );

    // Font fallbacks.
    assert_eq!(c.taskbar.name.font.as_deref(), Some("sans Bold 10"));
    assert_eq!(c.clock.time1_font.as_deref(), Some("sans Bold 10"));
    assert_eq!(c.clock.time2_font.as_deref(), Some("sans 9"));
    assert_eq!(c.battery.bat1_font.as_deref(), Some("sans 9"));
    assert_eq!(c.battery.bat2_font.as_deref(), Some("sans 9"));
    assert_eq!(c.battery.bat1_format.as_deref(), Some("%p"));
    assert_eq!(c.battery.bat2_format.as_deref(), Some("%t"));
    assert_eq!(c.tooltip.font.as_deref(), Some("sans 10"));
}

#[test]
fn finalize_keeps_explicit_state_and_fonts() {
    let mut c = Config::default_tint2();
    c.panel.items_set = true;
    c.panel.items = "LC".to_owned();
    c.panel.position_set = true;
    c.panel.position = Position::TOP | Position::LEFT;
    c.panel.horizontal = false;
    c.task.text = true;
    c.task.icon = false;
    c.task.font = Some("DejaVu Sans 12".to_owned());
    c.task.asb_mask = 1 << 1; // active only
    c.task.icon_asb[1] = Asb::new(80, 25, -5);
    c.clock.time1_font = Some("mono 8".to_owned());
    c.finalize(1920, 1080);

    assert_eq!(c.panel.items, "LC");
    assert_eq!(c.panel.position, Position::TOP | Position::LEFT);
    assert!(!c.panel.horizontal);
    assert!(c.task.text);
    assert!(!c.task.icon);
    assert_eq!(c.task.font.as_deref(), Some("DejaVu Sans 12"));
    // Explicit active state is preserved; normal is defaulted, then the
    // unset states copy from normal/active exactly like init_taskbar_panel.
    assert_eq!(c.task.icon_asb[1], Asb::new(80, 25, -5));
    assert_eq!(c.task.icon_asb[0], Asb::new(100, 0, 0));
    assert_eq!(c.task.icon_asb[2], c.task.icon_asb[0]);
    assert_eq!(c.task.icon_asb[3], c.task.icon_asb[1]);
    assert_eq!(c.clock.time1_font.as_deref(), Some("mono 8"));
}

#[test]
fn finalize_is_idempotent() {
    let mut c = Config::default_tint2();
    c.finalize(1920, 1080);
    let once = c.clone();
    c.finalize(1920, 1080);
    assert_eq!(c, once);
}

#[test]
fn constructors_match_c() {
    let battery = BatteryConfig::default();
    assert_eq!(battery.percentage_hide, 101);
    assert!(battery.tooltip);
    assert!(battery.bat1_font.is_none());
    assert!(battery.bat2_font.is_none());
    assert!(battery.bat1_format.is_none());
    assert!(battery.bat2_format.is_none());
    assert_eq!(battery.background, 0);

    let tooltip = TooltipConfig::default();
    assert_eq!(tooltip.background, 0);
    assert_eq!(tooltip.padding_x, 0);
    assert_eq!(tooltip.padding_y, 0);
    assert_eq!(tooltip.show_timeout_ms, 0);
    assert_eq!(tooltip.hide_timeout_ms, 0);
    assert_eq!(tooltip.font_color.rgb, [1.0, 1.0, 1.0]);
    assert_eq!(tooltip.font_color.alpha, 1.0);

    let execp = ExecpConfig::default();
    assert_eq!(execp.interval, 30);
    assert!(execp.cache_icon);
    assert!(execp.centered);
    assert_eq!(execp.font_color.alpha, 0.5);
    assert_eq!(execp.monitor, MonitorSelection::All);
    assert_eq!(execp.background, 0);
    assert_eq!(execp.padding_xlr, 0);
    assert!(!execp.has_user_tooltip);

    let button = ButtonConfig::default();
    assert!(button.centered);
    assert_eq!(button.font_color.alpha, 0.5);
    assert_eq!(button.background, 0);
    assert!(!button.has_font);

    let launcher = LauncherConfig::default();
    assert_eq!(launcher.icon_asb, Asb::new(100, 0, 0));
    assert!(!launcher.tooltip);
    assert!(!launcher.icon_theme_override);
    assert!(launcher.item_apps.is_empty());
    assert!(launcher.apps_dirs.is_empty());

    let separator = SeparatorConfig::default();
    assert_eq!(separator.color.rgb, [0.5, 0.5, 0.5]);
    assert_eq!(separator.color.alpha, 0.9);
    assert_eq!(separator.style, SeparatorStyle::Dots);
    assert_eq!(separator.thickness, 3);
    assert_eq!(separator.padding_xlr, 1);
    assert_eq!(separator.background, 0);
}

#[test]
fn gradient_constructors_match_init_gradient() {
    fn check(
        offset: &Offset,
        constant: Option<f64>,
        element: Element,
        variable: SizeVariable,
        multiplier: f64,
    ) {
        assert_eq!(offset.constant, constant);
        assert_eq!(offset.element, element);
        assert_eq!(offset.variable, variable);
        assert_eq!(offset.multiplier, multiplier);
    }

    let vertical = Gradient::new(GradientKind::Vertical);
    assert_eq!(vertical.kind, GradientKind::Vertical);
    assert!(vertical.from.offsets_x.is_empty());
    assert!(vertical.from.offsets_r.is_empty());
    assert_eq!(vertical.from.offsets_y.len(), 1);
    check(
        &vertical.from.offsets_y[0],
        Some(0.0),
        Element::Own,
        SizeVariable::Width,
        0.0,
    );
    assert_eq!(vertical.to.offsets_y.len(), 1);
    check(
        &vertical.to.offsets_y[0],
        None,
        Element::Own,
        SizeVariable::Height,
        1.0,
    );

    let horizontal = Gradient::new(GradientKind::Horizontal);
    assert_eq!(horizontal.kind, GradientKind::Horizontal);
    assert_eq!(horizontal.from.offsets_x.len(), 1);
    check(
        &horizontal.from.offsets_x[0],
        Some(0.0),
        Element::Own,
        SizeVariable::Width,
        0.0,
    );
    assert_eq!(horizontal.to.offsets_x.len(), 1);
    check(
        &horizontal.to.offsets_x[0],
        None,
        Element::Own,
        SizeVariable::Width,
        1.0,
    );

    let radial = Gradient::new(GradientKind::Radial);
    assert_eq!(radial.kind, GradientKind::Radial);
    check(
        &radial.from.offsets_x[0],
        None,
        Element::Own,
        SizeVariable::CenterX,
        1.0,
    );
    check(
        &radial.from.offsets_y[0],
        None,
        Element::Own,
        SizeVariable::CenterY,
        1.0,
    );
    check(
        &radial.from.offsets_r[0],
        Some(0.0),
        Element::Own,
        SizeVariable::Width,
        0.0,
    );
    check(
        &radial.to.offsets_x[0],
        None,
        Element::Own,
        SizeVariable::CenterX,
        1.0,
    );
    check(
        &radial.to.offsets_y[0],
        None,
        Element::Own,
        SizeVariable::CenterY,
        1.0,
    );
    check(
        &radial.to.offsets_r[0],
        None,
        Element::Own,
        SizeVariable::Radius,
        1.0,
    );
}

#[test]
fn finalize_copies_ui_scale_into_panel() {
    let mut c = Config::default_tint2();
    c.ui_scale_dpi_ref = 96.0;
    c.ui_scale_monitor_size_ref = 1080.0;
    c.finalize(1920, 1080);
    assert_eq!(c.panel.scale_dpi_ref, 96.0);
    assert_eq!(c.panel.scale_screen_ref, 1080.0);
}

#[test]
fn finalize_taskbar_backgrounds_match_init_taskbar_panel() {
    let normal = TaskbarState::Normal as usize;
    let active = TaskbarState::Active as usize;

    // Active-only is discarded when normal is unset.
    let mut c = Config::default_tint2();
    c.taskbar.background_mask = 1 << active;
    c.taskbar.background[active] = 7;
    c.taskbar.background_name_mask = 1 << active;
    c.taskbar.background_name[active] = 7;
    c.finalize(1920, 1080);
    assert_eq!(c.taskbar.background, [0, 0]);
    assert_eq!(c.taskbar.background_name, [0, 0]);

    // Normal-only copies to active.
    let mut c = Config::default_tint2();
    c.taskbar.background_mask = 1 << normal;
    c.taskbar.background[normal] = 2;
    c.taskbar.background_name_mask = 1 << normal;
    c.taskbar.background_name[normal] = 3;
    c.finalize(1920, 1080);
    assert_eq!(c.taskbar.background, [2, 2]);
    assert_eq!(c.taskbar.background_name, [3, 3]);

    // Both explicit are preserved, including an explicit active 0.
    let mut c = Config::default_tint2();
    c.taskbar.background_mask = (1 << normal) | (1 << active);
    c.taskbar.background = [2, 0];
    c.taskbar.background_name_mask = (1 << normal) | (1 << active);
    c.taskbar.background_name = [3, 0];
    c.finalize(1920, 1080);
    assert_eq!(c.taskbar.background, [2, 0]);
    assert_eq!(c.taskbar.background_name, [3, 0]);
}

#[test]
fn taskbar_background_setters_match_c_parser() {
    // Repeated normal: the first value sticks to active, the second updates
    // normal only -> [3, 2], matching config.c.
    let mut c = Config::default_tint2();
    c.taskbar.set_background_id(TaskbarState::Normal, 2);
    c.taskbar.set_background_id(TaskbarState::Normal, 3);
    c.taskbar.set_background_name_id(TaskbarState::Normal, 2);
    c.taskbar.set_background_name_id(TaskbarState::Normal, 3);
    c.finalize(1920, 1080);
    assert_eq!(c.taskbar.background, [3, 2]);
    assert_eq!(c.taskbar.background_name, [3, 2]);

    // normal, explicit active, then normal: active is unchanged.
    let mut c = Config::default_tint2();
    c.taskbar.set_background_id(TaskbarState::Normal, 2);
    c.taskbar.set_background_id(TaskbarState::Active, 7);
    c.taskbar.set_background_id(TaskbarState::Normal, 3);
    c.taskbar.set_background_name_id(TaskbarState::Normal, 2);
    c.taskbar.set_background_name_id(TaskbarState::Active, 7);
    c.taskbar.set_background_name_id(TaskbarState::Normal, 3);
    c.finalize(1920, 1080);
    assert_eq!(c.taskbar.background, [3, 7]);
    assert_eq!(c.taskbar.background_name, [3, 7]);

    // Active-only is discarded by finalize because normal was never set.
    let mut c = Config::default_tint2();
    c.taskbar.set_background_id(TaskbarState::Active, 7);
    c.taskbar.set_background_name_id(TaskbarState::Active, 7);
    c.finalize(1920, 1080);
    assert_eq!(c.taskbar.background, [0, 0]);
    assert_eq!(c.taskbar.background_name, [0, 0]);

    // Explicit active 0 after a normal key is preserved.
    let mut c = Config::default_tint2();
    c.taskbar.set_background_id(TaskbarState::Normal, 2);
    c.taskbar.set_background_id(TaskbarState::Active, 0);
    c.finalize(1920, 1080);
    assert_eq!(c.taskbar.background, [2, 0]);

    // Both explicit values are preserved.
    let mut c = Config::default_tint2();
    c.taskbar.set_background_id(TaskbarState::Normal, 2);
    c.taskbar.set_background_id(TaskbarState::Active, 5);
    c.taskbar.set_background_name_id(TaskbarState::Normal, 3);
    c.taskbar.set_background_name_id(TaskbarState::Active, 6);
    c.finalize(1920, 1080);
    assert_eq!(c.taskbar.background, [2, 5]);
    assert_eq!(c.taskbar.background_name, [3, 6]);

    // Active first, then normal: the first-normal implicit copy must not
    // overwrite the already assigned active value. finalize is idempotent.
    let mut c = Config::default_tint2();
    c.taskbar.set_background_id(TaskbarState::Active, 7);
    c.taskbar.set_background_id(TaskbarState::Normal, 2);
    c.taskbar.set_background_name_id(TaskbarState::Active, 7);
    c.taskbar.set_background_name_id(TaskbarState::Normal, 2);
    c.finalize(1920, 1080);
    assert_eq!(c.taskbar.background, [2, 7]);
    assert_eq!(c.taskbar.background_name, [2, 7]);
    let once = c.clone();
    c.finalize(1920, 1080);
    assert_eq!(c, once);
}

#[test]
fn finalize_keeps_explicit_task_colors_and_taskbar_backgrounds() {
    let mut c = Config::default_tint2();
    c.task.font_color_mask = (1 << TaskState::Normal as usize) | (1 << TaskState::Active as usize);
    c.task.font_color[TaskState::Normal as usize] = Color::rgb8(1, 2, 3);
    c.task.font_color[TaskState::Active as usize] = Color::rgb8(4, 5, 6);
    c.taskbar.background_mask =
        (1 << TaskbarState::Normal as usize) | (1 << TaskbarState::Active as usize);
    c.taskbar.background = [2, 5];
    c.taskbar.background_name_mask =
        (1 << TaskbarState::Normal as usize) | (1 << TaskbarState::Active as usize);
    c.taskbar.background_name = [3, 4];
    c.finalize(1920, 1080);

    assert_eq!(
        c.task.font_color[TaskState::Normal as usize],
        Color::rgb8(1, 2, 3)
    );
    assert_eq!(
        c.task.font_color[TaskState::Active as usize],
        Color::rgb8(4, 5, 6)
    );
    assert_eq!(
        c.task.font_color[TaskState::Iconified as usize],
        c.task.font_color[TaskState::Normal as usize]
    );
    assert_eq!(
        c.task.font_color[TaskState::Urgent as usize],
        c.task.font_color[TaskState::Active as usize]
    );
    assert_eq!(c.taskbar.background, [2, 5]);
    assert_eq!(c.taskbar.background_name, [3, 4]);
}

#[test]
fn finalize_inherits_task_background_states() {
    let mut c = Config::default_tint2();
    c.task.background = [2, 3, 4, 5];
    c.task.background_mask = (1 << TaskState::Normal as usize)
        | (1 << TaskState::Active as usize)
        | (1 << TaskState::Iconified as usize);
    c.finalize(1920, 1080);
    // Urgent was unset, so it inherits active; the explicit iconified stays.
    assert_eq!(c.task.background, [2, 3, 4, 3]);
}

#[test]
fn finalize_inherits_border_states_like_c() {
    let red = Color::rgb8(255, 0, 0).with_alpha(1.0);
    let blue = Color::rgb8(0, 0, 255).with_alpha(1.0);
    let green = Color::rgb8(0, 255, 0).with_alpha(1.0);

    // Border set, explicit hover; pressed inherits the explicit hover.
    let mut c = Config::default_tint2();
    c.backgrounds.push(Background::default());
    c.backgrounds[1].border = red;
    c.backgrounds[1].border_hover = blue;
    c.backgrounds[1].border_hover_set = true;
    c.finalize(1920, 1080);
    assert_eq!(c.backgrounds[1].border_hover, blue);
    assert_eq!(c.backgrounds[1].border_pressed, blue);

    // Both explicit and distinct: both are preserved.
    let mut c = Config::default_tint2();
    c.backgrounds.push(Background::default());
    c.backgrounds[1].border = red;
    c.backgrounds[1].border_hover = blue;
    c.backgrounds[1].border_hover_set = true;
    c.backgrounds[1].border_pressed = green;
    c.backgrounds[1].border_pressed_set = true;
    c.finalize(1920, 1080);
    assert_eq!(c.backgrounds[1].border_hover, blue);
    assert_eq!(c.backgrounds[1].border_pressed, green);
}

#[test]
fn finalize_inherits_background_states_like_c() {
    // Only the fill was set: hover inherits fill, pressed inherits hover.
    let red = Color::rgb8(255, 0, 0).with_alpha(1.0);
    let mut c = Config::default_tint2();
    c.backgrounds.push(Background::default());
    c.backgrounds[1].fill = red;
    c.finalize(1920, 1080);
    assert_eq!(c.backgrounds[1].fill_hover, red);
    assert_eq!(c.backgrounds[1].fill_pressed, red);
    assert_eq!(c.backgrounds[1].border_hover, Color::TRANSPARENT);
    assert_eq!(c.backgrounds[1].border_pressed, Color::TRANSPARENT);

    // Explicit hover overrides inheritance; pressed still derives from the
    // (now explicit) hover.
    let blue = Color::rgb8(0, 0, 255).with_alpha(1.0);
    let mut c = Config::default_tint2();
    c.backgrounds.push(Background::default());
    c.backgrounds[1].fill = red;
    c.backgrounds[1].fill_hover = blue;
    c.backgrounds[1].fill_hover_set = true;
    c.finalize(1920, 1080);
    assert_eq!(c.backgrounds[1].fill_hover, blue);
    assert_eq!(c.backgrounds[1].fill_pressed, blue);

    // Explicit pressed is kept even when hover is inherited.
    let green = Color::rgb8(0, 255, 0).with_alpha(1.0);
    let mut c = Config::default_tint2();
    c.backgrounds.push(Background::default());
    c.backgrounds[1].fill = red;
    c.backgrounds[1].fill_pressed = green;
    c.backgrounds[1].fill_pressed_set = true;
    c.finalize(1920, 1080);
    assert_eq!(c.backgrounds[1].fill_hover, red);
    assert_eq!(c.backgrounds[1].fill_pressed, green);
}

#[test]
fn finalize_background_inheritance_is_idempotent() {
    let mut c = Config::default_tint2();
    c.backgrounds.push(Background::default());
    c.backgrounds[1].fill = Color::rgb8(10, 20, 30).with_alpha(0.4);
    c.backgrounds[1].border = Color::rgb8(40, 50, 60).with_alpha(0.8);
    c.finalize(1920, 1080);
    let once = c.clone();
    c.finalize(1920, 1080);
    assert_eq!(c, once);
}

#[test]
fn builtin_background_stays_transparent() {
    let mut c = Config::default_tint2();
    c.finalize(1920, 1080);
    assert_eq!(c.backgrounds[0].fill, Color::TRANSPARENT);
    assert_eq!(c.backgrounds[0].fill_hover, Color::TRANSPARENT);
    assert_eq!(c.backgrounds[0].fill_pressed, Color::TRANSPARENT);
    assert_eq!(c.backgrounds[0].border, Color::TRANSPARENT);
    assert_eq!(c.backgrounds[0].border_hover, Color::TRANSPARENT);
    assert_eq!(c.backgrounds[0].border_pressed, Color::TRANSPARENT);
}

#[test]
fn monitor_selection_resolves_like_c() {
    let monitors = vec![
        vec!["eDP-1".to_owned()],
        vec!["HDMI-1".to_owned(), "HDMI-A-1".to_owned()],
    ];
    assert_eq!(
        MonitorSelection::All.resolve(&monitors, None),
        MonitorSelection::All
    );
    assert_eq!(
        MonitorSelection::Primary.resolve(&monitors, Some(1)),
        MonitorSelection::Index(1)
    );
    assert_eq!(
        MonitorSelection::Primary.resolve(&monitors, None),
        MonitorSelection::Index(0)
    );
    assert_eq!(
        MonitorSelection::Name("HDMI-A-1".to_owned()).resolve(&monitors, None),
        MonitorSelection::Index(1)
    );
    assert_eq!(
        MonitorSelection::Name("missing".to_owned()).resolve(&monitors, None),
        MonitorSelection::All
    );
    assert_eq!(
        MonitorSelection::Index(1).resolve(&monitors, None),
        MonitorSelection::Index(1)
    );
}

#[test]
fn monitor_selection_token_mapping_matches_c() {
    assert_eq!(
        MonitorSelection::from_config_token("all"),
        MonitorSelection::All
    );
    assert_eq!(
        MonitorSelection::from_config_token("primary"),
        MonitorSelection::Primary
    );
    // C returns atoi(value) - 1 for positive numbers.
    assert_eq!(
        MonitorSelection::from_config_token("1"),
        MonitorSelection::Index(0)
    );
    assert_eq!(
        MonitorSelection::from_config_token("2"),
        MonitorSelection::Index(1)
    );
    assert_eq!(
        MonitorSelection::from_config_token("0"),
        MonitorSelection::All
    );
    assert_eq!(
        MonitorSelection::from_config_token("-1"),
        MonitorSelection::All
    );
    assert_eq!(
        MonitorSelection::from_config_token("HDMI-1"),
        MonitorSelection::Name("HDMI-1".to_owned())
    );
    assert_eq!(
        MonitorSelection::from_config_token("2abc"),
        MonitorSelection::Name("2abc".to_owned())
    );
}
