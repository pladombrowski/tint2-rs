//! Tooltip provider precedence tests for the Task 23 registry.
//!
//! These are pure: they build the widget state without an X11 connection and
//! query [`TooltipProvider`] directly.

use std::time::Instant;

use tint2_app::runtime::execp::ExecpRuntime;
use tint2_app::runtime::tooltip::{
    ThumbnailRequest, TooltipContent, TooltipProvider, TooltipProviderContext,
};
use tint2_config::{
    BatteryConfig, ButtonConfig, ClockConfig, Config, ExecpConfig, LauncherConfig, TaskbarMode,
};
use tint2_ui::area::Area;
use tint2_ui::kind::AreaKind;
use tint2_ui::{
    BatteryView, BatteryWidget, ClockWidget, LauncherIcon, LauncherSpec, LauncherWidget, TaskView,
    TaskbarState,
};

fn test_area(kind: AreaKind) -> Area {
    let mut area = Area::new("test");
    area.kind = kind;
    area.on_screen = true;
    area.width = 40;
    area.height = 30;
    area
}

fn base_config() -> Config {
    let mut config = Config::default_tint2();
    config.finalize(1920, 1080);
    config
}

fn context<'a>(
    config: &'a Config,
    clock: Option<&'a ClockWidget>,
    battery: Option<&'a BatteryWidget>,
    launcher: Option<&'a LauncherWidget>,
    execps: &'a [ExecpRuntime],
) -> TooltipProviderContext<'a> {
    TooltipProviderContext {
        config,
        clock,
        battery,
        launcher,
        taskbars: None,
        execps,
        now: Instant::now(),
    }
}

#[test]
fn clock_tooltip_requires_the_format_and_the_widget_area() {
    let mut config = base_config();
    config.clock = ClockConfig {
        time1_format: Some("%H:%M".to_owned()),
        tooltip_format: Some("%A %d %B %Y".to_owned()),
        tooltip_timezone: Some("UTC".to_owned()),
        ..config.clock
    };
    let mut clock = ClockWidget::new(&config.clock, &config.backgrounds, 3);
    clock.update(0);
    assert!(!clock.tooltip_text.is_empty());

    let ctx = context(&config, Some(&clock), None, None, &[]);
    let area = test_area(AreaKind::Clock);
    assert_eq!(
        ctx.tooltip(3, &area),
        Some(TooltipContent::Text(clock.tooltip_text.clone()))
    );
    assert_eq!(
        ctx.tooltip(4, &area),
        None,
        "another area id is not this clock widget"
    );

    clock.tooltip_format = None;
    let ctx = context(&config, Some(&clock), None, None, &[]);
    assert_eq!(ctx.tooltip(3, &area), None, "clock_tooltip absent");
}

#[test]
fn battery_tooltip_is_gated_by_battery_tooltip() {
    let mut config = base_config();
    config.battery = BatteryConfig {
        tooltip: true,
        ..config.battery
    };
    let mut battery = BatteryWidget::new(&config.battery, &config.backgrounds, 5);
    battery.apply(&BatteryView {
        tooltip: "BAT0 42%".to_owned(),
        ..BatteryView::default()
    });

    let area = test_area(AreaKind::Battery);
    let ctx = context(&config, None, Some(&battery), None, &[]);
    assert_eq!(
        ctx.tooltip(5, &area),
        Some(TooltipContent::Text("BAT0 42%".to_owned()))
    );

    config.battery.tooltip = false;
    let ctx = context(&config, None, Some(&battery), None, &[]);
    assert_eq!(ctx.tooltip(5, &area), None, "battery_tooltip = 0");
}

#[test]
fn execp_user_tooltip_wins_and_an_empty_user_tooltip_suppresses_timing() {
    let config = base_config();
    let area = test_area(AreaKind::Execp { index: 0 });

    let mut user = ExecpConfig {
        has_user_tooltip: true,
        tooltip: Some("user text".to_owned()),
        ..ExecpConfig::default()
    };
    let mut runtime = ExecpRuntime::new(0, user.clone());
    runtime.tooltip_stderr = "stderr must lose to the user".to_owned();
    let ctx = context(&config, None, None, None, std::slice::from_ref(&runtime));
    assert_eq!(
        ctx.tooltip(0, &area),
        Some(TooltipContent::Text("user text".to_owned()))
    );

    user.tooltip = Some(String::new());
    let mut runtime = ExecpRuntime::new(0, user);
    runtime.tooltip_stderr = "stderr must also be suppressed".to_owned();
    let ctx = context(&config, None, None, None, std::slice::from_ref(&runtime));
    assert_eq!(
        ctx.tooltip(0, &area),
        None,
        "an empty execp_tooltip must suppress the timing fallback"
    );
}

#[test]
fn execp_falls_back_to_stderr_then_timing_text() {
    let config = base_config();
    let area = test_area(AreaKind::Execp { index: 0 });

    let mut runtime = ExecpRuntime::new(0, ExecpConfig::default());
    runtime.tooltip_stderr = "stderr tooltip".to_owned();
    let ctx = context(&config, None, None, None, std::slice::from_ref(&runtime));
    assert_eq!(
        ctx.tooltip(0, &area),
        Some(TooltipContent::Text("stderr tooltip".to_owned()))
    );

    runtime.tooltip_stderr.clear();
    let ctx = context(&config, None, None, None, std::slice::from_ref(&runtime));
    assert_eq!(
        ctx.tooltip(0, &area),
        Some(TooltipContent::Text(
            "Never updated. No update scheduled.".to_owned()
        )),
        "C timing text is the final fallback"
    );
}

#[test]
fn launcher_tooltip_is_gated_by_launcher_tooltip() {
    let mut config = base_config();
    config.launcher = LauncherConfig {
        tooltip: true,
        ..config.launcher
    };
    let spec = LauncherSpec {
        config_path: "test.desktop".to_owned(),
        cmd: "true".to_owned(),
        tooltip: "Launcher tip".to_owned(),
        on_screen: true,
        ..LauncherSpec::default()
    };
    let icon = LauncherIcon::new(2, &spec);
    let launcher = LauncherWidget::new(1, &config.launcher, 1.0, vec![icon]);
    let area = test_area(AreaKind::LauncherIcon { index: 0 });

    let ctx = context(&config, None, None, Some(&launcher), &[]);
    assert_eq!(
        ctx.tooltip(2, &area),
        Some(TooltipContent::Text("Launcher tip".to_owned()))
    );

    config.launcher.tooltip = false;
    let ctx = context(&config, None, None, Some(&launcher), &[]);
    assert_eq!(ctx.tooltip(2, &area), None, "launcher_tooltip = 0");

    config.launcher.tooltip = true;
    let empty = LauncherSpec {
        tooltip: String::new(),
        ..spec
    };
    let launcher =
        LauncherWidget::new(1, &config.launcher, 1.0, vec![LauncherIcon::new(2, &empty)]);
    let ctx = context(&config, None, None, Some(&launcher), &[]);
    assert_eq!(ctx.tooltip(2, &area), None, "empty tooltip is not mapped");
}

#[test]
fn button_tooltip_requires_non_empty_text() {
    let mut config = base_config();
    config.buttons.push(ButtonConfig {
        tooltip: Some("Button tip".to_owned()),
        ..ButtonConfig::default()
    });
    config.buttons.push(ButtonConfig {
        tooltip: Some(String::new()),
        ..ButtonConfig::default()
    });
    let area = test_area(AreaKind::Button { index: 0 });
    let ctx = context(&config, None, None, None, &[]);
    assert_eq!(
        ctx.tooltip(0, &area),
        Some(TooltipContent::Text("Button tip".to_owned()))
    );
    let missing = test_area(AreaKind::Button { index: 5 });
    assert_eq!(ctx.tooltip(0, &missing), None, "missing button config");
    let empty = test_area(AreaKind::Button { index: 1 });
    assert_eq!(ctx.tooltip(0, &empty), None, "empty button_tooltip");
    assert!(TooltipContent::Text(String::new()).is_empty());
}

#[test]
fn task_tooltip_uses_the_instance_title_and_task_tooltip_flag() {
    let mut config = base_config();
    config.task.tooltip = true;
    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::SingleDesktop, 0);
    let mut view = TaskView::default();
    view.title = "Task title".to_owned();
    view.window = 0x4242;
    state.views.insert(0, view);
    let ctx = TooltipProviderContext {
        config: &config,
        clock: None,
        battery: None,
        launcher: None,
        taskbars: Some(&state),
        execps: &[],
        now: Instant::now(),
    };
    let area = test_area(AreaKind::Task { handle: 42 });
    assert_eq!(
        ctx.tooltip(0, &area),
        Some(TooltipContent::TaskText {
            text: "Task title".to_owned(),
            window: 0x4242,
        })
    );
    config.task.tooltip = false;
    let ctx = TooltipProviderContext {
        config: &config,
        clock: None,
        battery: None,
        launcher: None,
        taskbars: Some(&state),
        execps: &[],
        now: Instant::now(),
    };
    assert_eq!(ctx.tooltip(0, &area), None, "task_tooltip = 0");

    // A task area without a rendering view has no title provider.
    config.task.tooltip = true;
    let ctx = TooltipProviderContext {
        config: &config,
        clock: None,
        battery: None,
        launcher: None,
        taskbars: Some(&state),
        execps: &[],
        now: Instant::now(),
    };
    let missing = test_area(AreaKind::Task { handle: 43 });
    assert_eq!(ctx.tooltip(9, &missing), None);
}

#[test]
fn task_thumbnail_enables_the_text_with_image_variant() {
    let mut config = base_config();
    config.task.tooltip = true;
    config.task.thumbnail = true;
    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::SingleDesktop, 0);
    let mut view = TaskView::default();
    view.title = "Thumbnail task".to_owned();
    view.window = 0x1234;
    state.views.insert(0, view);
    let ctx = TooltipProviderContext {
        config: &config,
        clock: None,
        battery: None,
        launcher: None,
        taskbars: Some(&state),
        execps: &[],
        now: Instant::now(),
    };
    let area = test_area(AreaKind::Task { handle: 42 });
    assert_eq!(
        ctx.tooltip(0, &area),
        Some(TooltipContent::TextWithImage {
            text: "Thumbnail task".to_owned(),
            image: ThumbnailRequest { window: 0x1234 },
        })
    );
    assert_eq!(
        ctx.tooltip(0, &area)
            .and_then(|content| content.image_request())
            .map(|request| request.window),
        Some(0x1234)
    );
}

#[test]
fn areas_without_a_provider_have_no_content() {
    let config = base_config();
    let ctx = context(&config, None, None, None, &[]);
    for kind in [
        AreaKind::Panel,
        AreaKind::Freespace,
        AreaKind::Launcher,
        AreaKind::Systray,
        AreaKind::Taskbar { desktop: 0 },
    ] {
        let area = test_area(kind);
        assert_eq!(ctx.tooltip(0, &area), None, "{kind:?} has no tooltip");
    }
}
