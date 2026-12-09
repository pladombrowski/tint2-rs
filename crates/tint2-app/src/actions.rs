//! Mouse-action parsing, task action plans and window dispatch, ported from C
//! `src/config.c::get_action`, `src/mouse_actions.c` and
//! `src/taskbar/task.c::task_handle_mouse_event`.
//!
//! [`MouseAction`] and its single config-string table
//! ([`MouseAction::from_config_str`]) live in `tint2-config`, so the config
//! parser and this dispatcher cannot drift. The variants and their order are
//! C's `MouseAction` from `common.h` exactly. `maximize` and `restore` exist
//! only as enum values: C's `get_action` accepts neither.
//!
//! Semantics are pure ([`plan_task_action`], [`plan_taskbar_click`],
//! [`handles_click`]) and the X11 senders only execute the resulting commands,
//! so the action tests can assert C's exact message order without a server.

use tint2_config::{BatteryConfig, ButtonConfig, ClockConfig, Config, MouseConfig, TaskbarMode};
use tint2_x11::{
    ALL_DESKTOPS, Desktops, X11, X11Error, activate_window, change_window_desktop, close_window,
    get_window_desktop, iconify_window, toggle_window_state,
};
use x11rb::protocol::xproto::{
    ButtonPressEvent, ButtonReleaseEvent, ConnectionExt as _, EventMask, Window,
};

pub use tint2_config::MouseAction;

/// Parses a config action token with C `get_action`'s exact string set.
///
/// `maximize` and `restore` are deliberately not accepted; C also leaves the
/// action unchanged (here `None`) and logs the unrecognized-action error.
/// Callers that need C's diagnostic use the returned `Option`.
pub fn parse_action(value: &str) -> Option<MouseAction> {
    MouseAction::from_config_str(value)
}

/// What `tint2_handles_click` found under the pointer, in C's search order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickKind {
    Task,
    Launcher,
    Taskbar,
    Clock,
    Battery,
    Execp,
    Button,
    /// Panel background, freespace, separator or any other passive area.
    Other,
}

/// C `tint2_handles_click` for one hit area.
///
/// A task consumes a button only when its configured action is not `None`;
/// launchers only button 1; taskbars only button 1 in multi-desktop mode;
/// clock/battery only buttons with a command; execp/button always consume.
pub fn handles_click(kind: ClickKind, button: u8, config: &Config) -> bool {
    match kind {
        ClickKind::Task => {
            (1..=5).contains(&button)
                && mouse_action_for_button(&config.mouse, button) != MouseAction::None
        }
        ClickKind::Launcher => button == 1,
        ClickKind::Taskbar => button == 1 && config.taskbar.mode == TaskbarMode::MultiDesktop,
        ClickKind::Clock => clock_command(&config.clock, button).is_some(),
        ClickKind::Battery => battery_command(&config.battery, button).is_some(),
        ClickKind::Execp | ClickKind::Button => true,
        ClickKind::Other => false,
    }
}

/// C `handle_mouse_release_event`'s button switch. Buttons outside 1..=7 keep
/// the initialised `TOGGLE_ICONIFY`, exactly like C.
pub fn mouse_action_for_button(mouse: &MouseConfig, button: u8) -> MouseAction {
    match button {
        1 => mouse.left,
        2 => mouse.middle,
        3 => mouse.right,
        4 => mouse.scroll_up,
        5 => mouse.scroll_down,
        6 => mouse.tilt_left,
        7 => mouse.tilt_right,
        _ => MouseAction::ToggleIconify,
    }
}

/// Configured clock command for one button, C `clock_action`.
pub fn clock_command(clock: &ClockConfig, button: u8) -> Option<&String> {
    match button {
        1 => clock.lclick_command.as_ref(),
        2 => clock.mclick_command.as_ref(),
        3 => clock.rclick_command.as_ref(),
        4 => clock.uwheel_command.as_ref(),
        5 => clock.dwheel_command.as_ref(),
        _ => None,
    }
}

/// Configured battery command for one button, C `battery_action`.
pub fn battery_command(battery: &BatteryConfig, button: u8) -> Option<&String> {
    match button {
        1 => battery.lclick_command.as_ref(),
        2 => battery.mclick_command.as_ref(),
        3 => battery.rclick_command.as_ref(),
        4 => battery.uwheel_command.as_ref(),
        5 => battery.dwheel_command.as_ref(),
        _ => None,
    }
}

/// Configured button command for one button, C `button_action`.
pub fn button_command(button_config: &ButtonConfig, button: u8) -> Option<&String> {
    match button {
        1 => button_config.lclick_command.as_ref(),
        2 => button_config.mclick_command.as_ref(),
        3 => button_config.rclick_command.as_ref(),
        4 => button_config.uwheel_command.as_ref(),
        5 => button_config.dwheel_command.as_ref(),
        _ => None,
    }
}

/// One `_NET_WM_STATE` toggle used by shade/maximize actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateToggle {
    Shaded,
    MaximizedVert,
    MaximizedHorz,
}

/// One X request produced by a task action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowCommand {
    Close(Window),
    Activate(Window),
    Iconify(Window),
    ToggleState { window: Window, state: StateToggle },
    ChangeDesktop { window: Window, desktop: u32 },
}

/// What a taskbar release must do before/after dispatching the configured
/// action, C `handle_mouse_release_event`'s multi-desktop block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskbarClickPlan {
    /// Desktop to switch to before the action, if any.
    pub switch_desktop: Option<usize>,
    /// After a switch `ToggleIconify` only activates a non-active task.
    pub activate_only: bool,
    /// Whether the configured action still runs.
    pub perform_action: bool,
}

/// Pure multi-desktop click semantics for one taskbar.
///
/// A non-current taskbar switches first for every action except `Close`,
/// `DesktopLeft` and `DesktopRight`. After that switch `ToggleIconify` only
/// activates; every other action still runs exactly once.
pub fn plan_taskbar_click(
    mode: TaskbarMode,
    taskbar_desktop: usize,
    current_desktop: usize,
    action: MouseAction,
    dragged: bool,
) -> TaskbarClickPlan {
    if dragged {
        // C returns before both the desktop switch and task action when the
        // click ended a drag.
        return TaskbarClickPlan::default();
    }
    let switch = mode == TaskbarMode::MultiDesktop
        && taskbar_desktop != current_desktop
        && !matches!(
            action,
            MouseAction::Close | MouseAction::DesktopLeft | MouseAction::DesktopRight
        );
    if switch && action == MouseAction::ToggleIconify {
        TaskbarClickPlan {
            switch_desktop: Some(taskbar_desktop),
            activate_only: true,
            perform_action: false,
        }
    } else {
        TaskbarClickPlan {
            switch_desktop: switch.then_some(taskbar_desktop),
            activate_only: false,
            perform_action: true,
        }
    }
}

/// Everything `task_handle_mouse_event` needs beyond the clicked window.
#[derive(Clone, Copy, Debug)]
pub struct TaskActionContext {
    pub window: Window,
    /// `_NET_WM_DESKTOP` of the clicked task instance.
    pub desktop: u32,
    pub current_desktop: usize,
    pub num_desktops: u32,
    pub active_window: Option<Window>,
    /// Neighbor for `NextTask`/`PrevTask`; `None` logs and does nothing.
    pub next_window: Option<Window>,
    pub prev_window: Option<Window>,
}

/// Pure C `task_handle_mouse_event`: the exact requests for one task action.
///
/// `DesktopRight` stops at the last real desktop (safe divergence from C's
/// off-by-one). Sticky tasks never move desktops. Missing next/previous
/// neighbors log and no-op instead of dereferencing NULL as C does.
pub fn plan_task_action(action: MouseAction, context: &TaskActionContext) -> Vec<WindowCommand> {
    let win = context.window;
    match action {
        MouseAction::None => Vec::new(),
        MouseAction::Close => vec![WindowCommand::Close(win)],
        MouseAction::Toggle => vec![WindowCommand::Activate(win)],
        MouseAction::Iconify => vec![WindowCommand::Iconify(win)],
        MouseAction::ToggleIconify => {
            if context.active_window == Some(win) {
                vec![WindowCommand::Iconify(win)]
            } else {
                vec![WindowCommand::Activate(win)]
            }
        }
        MouseAction::Shade => vec![WindowCommand::ToggleState {
            window: win,
            state: StateToggle::Shaded,
        }],
        MouseAction::MaximizeRestore | MouseAction::Maximize | MouseAction::Restore => vec![
            WindowCommand::ToggleState {
                window: win,
                state: StateToggle::MaximizedVert,
            },
            WindowCommand::ToggleState {
                window: win,
                state: StateToggle::MaximizedHorz,
            },
        ],
        MouseAction::DesktopLeft | MouseAction::DesktopRight => {
            if context.desktop == ALL_DESKTOPS {
                tint2_core::tint2_log!("task action: sticky window has no desktop neighbor");
                return Vec::new();
            }
            let target = if action == MouseAction::DesktopLeft {
                desktop_left(context.desktop, context.num_desktops)
            } else {
                desktop_right(context.desktop, context.num_desktops)
            };
            let Some(target) = target else {
                return Vec::new();
            };
            let mut commands = vec![WindowCommand::ChangeDesktop {
                window: win,
                desktop: target,
            }];
            if target as usize == context.current_desktop {
                commands.push(WindowCommand::Activate(win));
            }
            commands
        }
        MouseAction::NextTask => match context.next_window {
            Some(next) => vec![WindowCommand::Activate(next)],
            None => {
                tint2_core::tint2_log!("task action: next_task has no neighbor");
                Vec::new()
            }
        },
        MouseAction::PrevTask => match context.prev_window {
            Some(prev) => vec![WindowCommand::Activate(prev)],
            None => {
                tint2_core::tint2_log!("task action: prev_task has no neighbor");
                Vec::new()
            }
        },
    }
}

/// The desktop index left of `window_desktop`, or `None` at the boundary.
///
/// C stops at desktop 0. This also refuses out-of-range values such as
/// `ALL_DESKTOPS` (0xFFFF_FFFF) instead of sending `desktop - 1` like C would.
pub fn desktop_left(window_desktop: u32, num_desktops: u32) -> Option<u32> {
    if num_desktops == 0 || window_desktop == 0 || window_desktop >= num_desktops {
        None
    } else {
        Some(window_desktop - 1)
    }
}

/// The desktop index right of `window_desktop`, or `None` at the boundary.
///
/// Divergence from C: C only checks `desktop == num_desktops`, so a window on
/// the last desktop (`num_desktops - 1`) is moved to the non-existent desktop
/// `num_desktops`. This stops at `num_desktops - 1`.
pub fn desktop_right(window_desktop: u32, num_desktops: u32) -> Option<u32> {
    match window_desktop.checked_add(1) {
        Some(next) if next < num_desktops => Some(next),
        _ => None,
    }
}

/// Applies a window action with the C senders.
///
/// Returns whether anything was sent: `None`, the desktop boundary cases and
/// `NextTask`/`PrevTask` return `false`. `NextTask`/`PrevTask` need the task
/// list and are completed by [`dispatch_task_action_with_context`].
///
/// `ToggleIconify` minimizes only when `win` is the active window; otherwise
/// it activates, matching `task_handle_mouse_event`. `MaximizeRestore`,
/// `Maximize` and `Restore` all toggle both maximized states in C's order
/// (VERT then HORZ), so they are intentionally identical for now.
pub fn dispatch_window_action(
    x11: &X11,
    win: Window,
    action: MouseAction,
    desktops: &Desktops,
    active_win: Option<Window>,
) -> Result<bool, X11Error> {
    let context = TaskActionContext {
        window: win,
        desktop: get_window_desktop(x11, win, desktops),
        current_desktop: desktops.current,
        num_desktops: desktops.count as u32,
        active_window: active_win,
        next_window: None,
        prev_window: None,
    };
    dispatch_task_action_with_context(x11, action, &context)
}

/// Executes the pure plan from [`plan_task_action`] with C's EWMH senders.
pub fn dispatch_task_action_with_context(
    x11: &X11,
    action: MouseAction,
    context: &TaskActionContext,
) -> Result<bool, X11Error> {
    let commands = plan_task_action(action, context);
    execute_window_commands(x11, &commands)?;
    Ok(!commands.is_empty())
}

/// Sends every planned command in order.
pub fn execute_window_commands(x11: &X11, commands: &[WindowCommand]) -> Result<(), X11Error> {
    for command in commands {
        match *command {
            WindowCommand::Close(window) => close_window(x11, window)?,
            WindowCommand::Activate(window) => activate_window(x11, window)?,
            WindowCommand::Iconify(window) => iconify_window(x11, window)?,
            WindowCommand::ToggleState { window, state } => {
                let atom = match state {
                    StateToggle::Shaded => x11.atoms.net_wm_state_shaded,
                    StateToggle::MaximizedVert => x11.atoms.net_wm_state_maximized_vert,
                    StateToggle::MaximizedHorz => x11.atoms.net_wm_state_maximized_horz,
                };
                toggle_window_state(x11, window, atom)?;
            }
            WindowCommand::ChangeDesktop { window, desktop } => {
                change_window_desktop(x11, window, desktop)?;
            }
        }
    }
    Ok(())
}

/// Window-only task action dispatch with no taskbar neighbors.
///
/// The application uses [`dispatch_task_action_with_context`] so
/// `NextTask`/`PrevTask` can see the clicked taskbar.
pub fn dispatch_task_action(
    x11: &X11,
    win: Window,
    action: MouseAction,
    desktops: &Desktops,
    active_win: Option<Window>,
) -> Result<bool, X11Error> {
    dispatch_window_action(x11, win, action, desktops, active_win)
}

/// Plan-compatible name for desktop actions. In C, `desktop_left` and
/// `desktop_right` are window actions (`task_handle_mouse_event` moves the
/// task's window), so this delegates to [`dispatch_window_action`].
pub fn dispatch_desktop_action(
    x11: &X11,
    win: Window,
    action: MouseAction,
    desktops: &Desktops,
    active_win: Option<Window>,
) -> Result<bool, X11Error> {
    dispatch_window_action(x11, win, action, desktops, active_win)
}

/// C `forward_click` for a button press: retarget to the root window with root
/// coordinates. C also calls `XUngrabPointer`; this port never grabs.
pub fn forward_click(x11: &X11, event: &ButtonPressEvent) -> Result<(), X11Error> {
    x11.conn.send_event(
        false,
        x11.root,
        EventMask::BUTTON_PRESS,
        forwarded_button_press(event, x11.root),
    )?;
    x11.flush()
}

/// C `forward_click` for a button release. C keeps the original event type and
/// sends it with `ButtonPressMask`; the retargeting is identical.
pub fn forward_release(x11: &X11, event: &ButtonReleaseEvent) -> Result<(), X11Error> {
    x11.conn.send_event(
        false,
        x11.root,
        EventMask::BUTTON_PRESS,
        forwarded_button_release(event, x11.root),
    )?;
    x11.flush()
}

/// Pure retargeting used by [`forward_click`], exposed for the action tests.
pub fn forwarded_button_press(event: &ButtonPressEvent, root: Window) -> ButtonPressEvent {
    ButtonPressEvent {
        event: root,
        root,
        event_x: event.root_x,
        event_y: event.root_y,
        ..*event
    }
}

/// Pure retargeting used by [`forward_release`].
pub fn forwarded_button_release(event: &ButtonReleaseEvent, root: Window) -> ButtonReleaseEvent {
    ButtonReleaseEvent {
        event: root,
        root,
        event_x: event.root_x,
        event_y: event.root_y,
        ..*event
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_c_action_string() {
        assert_eq!(parse_action("none"), Some(MouseAction::None));
        assert_eq!(parse_action("close"), Some(MouseAction::Close));
        assert_eq!(parse_action("toggle"), Some(MouseAction::Toggle));
        assert_eq!(parse_action("iconify"), Some(MouseAction::Iconify));
        assert_eq!(parse_action("shade"), Some(MouseAction::Shade));
        assert_eq!(
            parse_action("toggle_iconify"),
            Some(MouseAction::ToggleIconify)
        );
        assert_eq!(
            parse_action("maximize_restore"),
            Some(MouseAction::MaximizeRestore)
        );
        assert_eq!(parse_action("desktop_left"), Some(MouseAction::DesktopLeft));
        assert_eq!(
            parse_action("desktop_right"),
            Some(MouseAction::DesktopRight)
        );
        assert_eq!(parse_action("next_task"), Some(MouseAction::NextTask));
        assert_eq!(parse_action("prev_task"), Some(MouseAction::PrevTask));
    }

    #[test]
    fn canonical_parser_agrees_with_config_table() {
        let tokens = [
            "none",
            "close",
            "toggle",
            "iconify",
            "shade",
            "toggle_iconify",
            "maximize_restore",
            "desktop_left",
            "desktop_right",
            "next_task",
            "prev_task",
            "maximize",
            "restore",
            "",
            "Close",
            "desktop_up",
        ];
        for token in tokens {
            assert_eq!(
                parse_action(token),
                MouseAction::from_config_str(token),
                "token {token:?}"
            );
        }
    }

    #[test]
    fn maximize_and_restore_are_enum_only() {
        assert_eq!(parse_action("maximize"), None);
        assert_eq!(parse_action("restore"), None);
    }

    #[test]
    fn unknown_and_case_mismatched_actions_are_none() {
        assert_eq!(parse_action(""), None);
        assert_eq!(parse_action("Close"), None);
        assert_eq!(parse_action("close "), None);
        assert_eq!(parse_action("desktop_up"), None);
    }

    #[test]
    fn desktop_left_clamps_at_zero_and_out_of_range() {
        assert_eq!(desktop_left(0, 4), None);
        assert_eq!(desktop_left(1, 4), Some(0));
        assert_eq!(desktop_left(3, 4), Some(2));
        assert_eq!(desktop_left(4, 4), None);
        assert_eq!(desktop_left(0xFFFF_FFFF, 4), None);
        assert_eq!(desktop_left(2, 0), None);
    }

    #[test]
    fn desktop_right_stops_at_last_desktop() {
        assert_eq!(desktop_right(0, 4), Some(1));
        assert_eq!(desktop_right(2, 4), Some(3));
        assert_eq!(desktop_right(3, 4), None);
        assert_eq!(desktop_right(4, 4), None);
        assert_eq!(desktop_right(0xFFFF_FFFF, 4), None);
        assert_eq!(desktop_right(0, 1), None);
        assert_eq!(desktop_right(0, 0), None);
    }

    fn context(window: Window, desktop: u32) -> TaskActionContext {
        TaskActionContext {
            window,
            desktop,
            current_desktop: 0,
            num_desktops: 4,
            active_window: None,
            next_window: Some(2),
            prev_window: Some(3),
        }
    }

    #[test]
    fn task_action_plans_match_c_messages() {
        let ctx = context(1, 0);
        assert_eq!(
            plan_task_action(MouseAction::Close, &ctx),
            [WindowCommand::Close(1)]
        );
        assert_eq!(
            plan_task_action(MouseAction::Toggle, &ctx),
            [WindowCommand::Activate(1)]
        );
        assert_eq!(
            plan_task_action(MouseAction::Iconify, &ctx),
            [WindowCommand::Iconify(1)]
        );
        assert_eq!(
            plan_task_action(MouseAction::Shade, &ctx),
            [WindowCommand::ToggleState {
                window: 1,
                state: StateToggle::Shaded
            }]
        );
        assert_eq!(
            plan_task_action(MouseAction::MaximizeRestore, &ctx),
            [
                WindowCommand::ToggleState {
                    window: 1,
                    state: StateToggle::MaximizedVert
                },
                WindowCommand::ToggleState {
                    window: 1,
                    state: StateToggle::MaximizedHorz
                }
            ]
        );
    }

    #[test]
    fn toggle_iconify_activates_inactive_and_iconifies_active() {
        let mut ctx = context(1, 0);
        ctx.active_window = Some(2);
        assert_eq!(
            plan_task_action(MouseAction::ToggleIconify, &ctx),
            [WindowCommand::Activate(1)]
        );
        ctx.active_window = Some(1);
        assert_eq!(
            plan_task_action(MouseAction::ToggleIconify, &ctx),
            [WindowCommand::Iconify(1)]
        );
    }

    #[test]
    fn desktop_actions_clamp_and_activate_on_the_current_desktop() {
        let mut ctx = context(1, 2);
        ctx.current_desktop = 3;
        assert_eq!(
            plan_task_action(MouseAction::DesktopRight, &ctx),
            [
                WindowCommand::ChangeDesktop {
                    window: 1,
                    desktop: 3
                },
                WindowCommand::Activate(1)
            ]
        );
        ctx.desktop = 3;
        assert!(plan_task_action(MouseAction::DesktopRight, &ctx).is_empty());
        ctx.desktop = 0;
        assert!(plan_task_action(MouseAction::DesktopLeft, &ctx).is_empty());
        ctx.desktop = ALL_DESKTOPS;
        assert!(plan_task_action(MouseAction::DesktopRight, &ctx).is_empty());
    }

    #[test]
    fn next_and_prev_use_neighbors_and_noop_when_missing() {
        let mut ctx = context(1, 0);
        assert_eq!(
            plan_task_action(MouseAction::NextTask, &ctx),
            [WindowCommand::Activate(2)]
        );
        assert_eq!(
            plan_task_action(MouseAction::PrevTask, &ctx),
            [WindowCommand::Activate(3)]
        );
        ctx.next_window = None;
        ctx.prev_window = None;
        assert!(plan_task_action(MouseAction::NextTask, &ctx).is_empty());
        assert!(plan_task_action(MouseAction::PrevTask, &ctx).is_empty());
    }

    #[test]
    fn scroll_buttons_map_to_the_configured_actions() {
        let mut config = Config::default_tint2();
        config.mouse.scroll_up = MouseAction::DesktopLeft;
        config.mouse.scroll_down = MouseAction::NextTask;
        assert_eq!(
            mouse_action_for_button(&config.mouse, 4),
            MouseAction::DesktopLeft
        );
        assert_eq!(
            mouse_action_for_button(&config.mouse, 5),
            MouseAction::NextTask
        );
        assert_eq!(mouse_action_for_button(&config.mouse, 1), config.mouse.left);
        assert_eq!(
            mouse_action_for_button(&config.mouse, 6),
            config.mouse.tilt_left
        );
    }

    #[test]
    fn handles_click_follows_c_rules() {
        let mut config = Config::default_tint2();
        assert_eq!(config.mouse.left, MouseAction::ToggleIconify);
        assert!(handles_click(ClickKind::Task, 1, &config));
        assert!(!handles_click(ClickKind::Task, 2, &config));
        config.mouse.middle = MouseAction::Close;
        assert!(handles_click(ClickKind::Task, 2, &config));
        assert!(handles_click(ClickKind::Launcher, 1, &config));
        assert!(!handles_click(ClickKind::Launcher, 2, &config));
        assert!(!handles_click(ClickKind::Taskbar, 1, &config));
        config.taskbar.mode = TaskbarMode::MultiDesktop;
        assert!(handles_click(ClickKind::Taskbar, 1, &config));
        assert!(!handles_click(ClickKind::Taskbar, 2, &config));
        assert!(!handles_click(ClickKind::Clock, 1, &config));
        config.clock.lclick_command = Some("true".to_owned());
        assert!(handles_click(ClickKind::Clock, 1, &config));
        assert!(!handles_click(ClickKind::Clock, 2, &config));
        assert!(!handles_click(ClickKind::Battery, 5, &config));
        config.battery.dwheel_command = Some("true".to_owned());
        assert!(handles_click(ClickKind::Battery, 5, &config));
        assert!(handles_click(ClickKind::Execp, 3, &config));
        assert!(handles_click(ClickKind::Button, 4, &config));
        assert!(!handles_click(ClickKind::Other, 1, &config));
    }

    #[test]
    fn multi_desktop_click_switches_then_acts_exactly_as_c() {
        let multi = TaskbarMode::MultiDesktop;
        let plan = plan_taskbar_click(multi, 2, 0, MouseAction::Toggle, false);
        assert_eq!(plan.switch_desktop, Some(2));
        assert!(plan.perform_action);
        assert!(!plan.activate_only);

        let plan = plan_taskbar_click(multi, 2, 0, MouseAction::ToggleIconify, false);
        assert_eq!(plan.switch_desktop, Some(2));
        assert!(plan.activate_only);
        assert!(!plan.perform_action);

        for action in [
            MouseAction::Close,
            MouseAction::DesktopLeft,
            MouseAction::DesktopRight,
        ] {
            let plan = plan_taskbar_click(multi, 2, 0, action, false);
            assert_eq!(plan.switch_desktop, None, "{action:?} must not switch");
            assert!(plan.perform_action);
        }

        let plan = plan_taskbar_click(multi, 0, 0, MouseAction::Toggle, false);
        assert_eq!(plan.switch_desktop, None);
        assert!(plan.perform_action);

        let plan = plan_taskbar_click(TaskbarMode::SingleDesktop, 2, 0, MouseAction::Toggle, false);
        assert_eq!(plan.switch_desktop, None);
        assert!(plan.perform_action);

        let plan = plan_taskbar_click(multi, 2, 0, MouseAction::Toggle, true);
        assert_eq!(
            plan,
            TaskbarClickPlan::default(),
            "a release after a drag neither switches nor acts"
        );
    }

    #[test]
    fn forwarded_click_retargets_to_root_without_focus_changes() {
        let event = ButtonPressEvent {
            response_type: x11rb::protocol::xproto::BUTTON_PRESS_EVENT,
            detail: 3,
            sequence: 0,
            time: 1234,
            root: 0x55,
            event: 0x66,
            child: 0,
            root_x: 100,
            root_y: 200,
            event_x: 5,
            event_y: 6,
            state: x11rb::protocol::xproto::KeyButMask::BUTTON1,
            same_screen: true,
        };
        let forwarded = forwarded_button_press(&event, 0x55);
        assert_eq!(forwarded.event, 0x55);
        assert_eq!(forwarded.root, 0x55);
        assert_eq!((forwarded.event_x, forwarded.event_y), (100, 200));
        assert_eq!(forwarded.detail, 3);
        assert_eq!(forwarded.time, 1234);
    }
}
