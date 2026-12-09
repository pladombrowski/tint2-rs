//! Task 27 action tests: task actions, multi-desktop click semantics, drag
//! order and urgent-task state. No X server is needed; the pure action plan
//! and taskbar runtime are driven against a simulated window manager.

use std::collections::{HashMap, HashSet};

use tint2_app::actions::{
    self, ClickKind, MouseAction, StateToggle, TaskActionContext, TaskbarClickPlan, WindowCommand,
    handles_click, mouse_action_for_button, plan_task_action, plan_taskbar_click,
};
use tint2_app::runtime::dnd::{self, DragSession, TaskDrag};
use tint2_app::runtime::taskbar::{TaskbarRuntime, aggregate_task_geometry};
use tint2_app::runtime::urgency::{UrgentTimer, next_urgent_tick};
use tint2_app::task_model::{ALL_DESKTOPS, Task, TaskModel};
use tint2_config::{Color, Config, TaskState, TaskbarMode, TaskbarSort};
use tint2_core::geometry::Rect;
use tint2_render::TextMetrics;
use tint2_ui::area::AreaTree;
use tint2_ui::{
    TaskInfo, TaskSpec, TaskbarState, VisibilityCtx, assemble_panel_area,
    layout_panel_with_taskbars, new_taskbar_state, panel_placement, sort_all, sort_taskbar_for_win,
};
use tint2_x11::{Desktops, Monitor, X11, is_live_display};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, CreateWindowAux, Window, WindowClass};

const DESKTOP0: usize = 0;

/// Simulated window-manager state applied from the pure command plans.
#[derive(Default)]
struct SimState {
    states: HashMap<Window, TaskState>,
    desks: HashMap<Window, u32>,
    closed: HashSet<Window>,
    toggles: Vec<(Window, StateToggle)>,
    last_commands: Vec<WindowCommand>,
}

struct TaskHarness {
    runtime: TaskbarRuntime,
    config: Config,
    sim: SimState,
    next_window: u32,
    next_title: u32,
}

impl TaskHarness {
    fn new() -> Self {
        Self::new_desktops(1)
    }

    fn new_desktops(count: usize) -> Self {
        Self::new_panels(count, vec![0])
    }

    fn new_panels(count: usize, panel_monitors: Vec<usize>) -> Self {
        let desktops = Desktops {
            count,
            current: 0,
            names: (0..count).map(|index| (index + 1).to_string()).collect(),
            viewports: None,
        };
        let monitors = panel_monitors
            .iter()
            .map(|&index| Monitor::new((index * 1280) as i32, 0, 1280, 800, index == 0))
            .collect();
        let model = TaskModel::new(desktops, monitors, panel_monitors, Vec::new(), 32);
        Self {
            runtime: TaskbarRuntime::new(model),
            config: Config::default_tint2(),
            sim: SimState::default(),
            next_window: 0x1000,
            next_title: 0,
        }
    }

    fn spawn(&mut self, title: &str) -> Window {
        self.spawn_on(title, 0)
    }

    fn spawn_on(&mut self, title: &str, desktop: usize) -> Window {
        self.spawn_on_panel(title, desktop, 0)
    }

    fn spawn_on_panel(&mut self, title: &str, desktop: usize, panel: usize) -> Window {
        self.next_window += 1;
        self.next_title += 1;
        let window = self.next_window;
        let window_monitor = self.runtime.model.absolute_monitor(panel);
        for taskbar_desktop in 0..self.runtime.model.num_desktops() {
            if desktop != taskbar_desktop {
                continue;
            }
            self.push_task(
                window,
                title,
                desktop,
                taskbar_desktop,
                panel,
                window_monitor,
            );
        }
        self.runtime.regroup();
        self.sim.states.insert(window, TaskState::Normal);
        self.sim.desks.insert(window, desktop as u32);
        window
    }

    fn spawn_sticky(&mut self, title: &str) -> Window {
        self.next_window += 1;
        let window = self.next_window;
        for taskbar_desktop in 0..self.runtime.model.num_desktops() {
            self.push_task(window, title, ALL_DESKTOPS as usize, taskbar_desktop, 0, 0);
        }
        self.runtime.regroup();
        self.sim.states.insert(window, TaskState::Normal);
        self.sim.desks.insert(window, ALL_DESKTOPS);
        window
    }

    /// Registers an externally created window on one panel/taskbar.
    fn register_existing(&mut self, window: Window, title: &str, panel: usize, desktop: usize) {
        let window_monitor = self.runtime.model.absolute_monitor(panel);
        self.push_task(window, title, desktop, desktop, panel, window_monitor);
        self.runtime.regroup();
        self.sim.states.insert(window, TaskState::Normal);
        self.sim.desks.insert(window, desktop as u32);
    }

    fn push_task(
        &mut self,
        window: Window,
        title: &str,
        desktop: usize,
        taskbar_desktop: usize,
        panel: usize,
        window_monitor: usize,
    ) {
        let id = self.runtime.model.tasks.len();
        self.runtime.model.tasks.push(Task {
            win: window,
            title: format!("{title}-{taskbar_desktop}"),
            application: "test".to_owned(),
            desktop: desktop as u32,
            taskbar_desktop,
            monitor: panel,
            window_monitor,
            panel_override: None,
            state: TaskState::Normal,
            urgent_tick: 0,
            last_activation: None,
            icon: None,
            icon_sizes: Vec::new(),
            mean_color: tint2_config::Color::TRANSPARENT,
            cached_rect: Rect::default(),
            thumbnail: None,
        });
        self.runtime
            .model
            .by_window
            .entry(window)
            .or_default()
            .push(id);
    }

    fn activate(&mut self, window: Window) {
        let Some(id) = self
            .runtime
            .model
            .tasks
            .iter()
            .position(|task| task.win == window)
        else {
            return;
        };
        self.runtime.model.active = Some(id);
        self.runtime.model.set_task_state(id, TaskState::Active);
        self.sim.states.insert(window, TaskState::Active);
        self.runtime.prune_urgent();
    }

    fn active(&self) -> Option<Window> {
        self.runtime.model.active_window()
    }

    fn window_state(&self, window: Window) -> TaskState {
        self.runtime
            .model
            .get_task(window)
            .map_or(TaskState::Normal, |task| task.state)
    }

    fn desktop_of(&self, window: Window) -> u32 {
        self.runtime
            .model
            .tasks
            .iter()
            .find(|task| task.win == window)
            .map_or(0, |task| task.desktop)
    }

    fn taskbar_desktop_of(&self, window: Window) -> usize {
        self.runtime
            .model
            .tasks
            .iter()
            .find(|task| task.win == window)
            .map_or(0, |task| task.taskbar_desktop)
    }

    fn current_desktop(&self) -> usize {
        self.runtime.model.desktops.current
    }

    fn set_taskbar_mode(&mut self, mode: TaskbarMode) {
        self.config.taskbar.mode = mode;
    }

    fn next_task(&mut self) -> Option<Window> {
        let next = self.runtime.neighbor_task(0, DESKTOP0, None, true)?;
        self.apply_commands(next, &[WindowCommand::Activate(next)]);
        Some(next)
    }

    fn prev_task(&mut self) -> Option<Window> {
        let prev = self.runtime.neighbor_task(0, DESKTOP0, None, false)?;
        self.apply_commands(prev, &[WindowCommand::Activate(prev)]);
        Some(prev)
    }

    fn apply_commands(&mut self, _window: Window, commands: &[WindowCommand]) {
        self.sim.last_commands.clear();
        self.sim.last_commands.extend_from_slice(commands);
        for command in commands {
            match *command {
                WindowCommand::Close(target) => {
                    self.sim.closed.insert(target);
                }
                WindowCommand::Activate(target) => {
                    self.activate(target);
                }
                WindowCommand::Iconify(target) => {
                    for task in &mut self.runtime.model.tasks {
                        if task.win == target {
                            task.state = TaskState::Iconified;
                        }
                    }
                    self.sim.states.insert(target, TaskState::Iconified);
                }
                WindowCommand::ToggleState { window, state } => {
                    self.sim.toggles.push((window, state));
                }
                WindowCommand::ChangeDesktop { window, desktop } => {
                    for task in &mut self.runtime.model.tasks {
                        if task.win == window && task.desktop != ALL_DESKTOPS {
                            task.desktop = desktop;
                            task.taskbar_desktop = desktop as usize;
                        }
                    }
                    self.sim.desks.insert(window, desktop);
                    self.runtime.regroup();
                }
            }
        }
    }

    /// Simulated release over a task button.
    fn click_task(&mut self, window: Window, button: u8) -> TaskbarClickPlan {
        self.release_task(window, button, false)
    }

    /// Simulated release with C `task_dragged` supplied.
    fn release_task(&mut self, window: Window, button: u8, dragged: bool) -> TaskbarClickPlan {
        let action = mouse_action_for_button(&self.config.mouse, button);
        let taskbar_desktop = self.taskbar_desktop_of(window);
        let plan = plan_taskbar_click(
            self.config.taskbar.mode,
            taskbar_desktop,
            self.current_desktop(),
            action,
            dragged,
        );
        if let Some(target) = plan.switch_desktop {
            self.runtime.model.desktops.current = target;
        }
        if plan.activate_only {
            if self.active() != Some(window) {
                self.apply_commands(window, &[WindowCommand::Activate(window)]);
            }
            return plan;
        }
        if plan.perform_action {
            let context = self.action_context(window, taskbar_desktop);
            let commands = plan_task_action(action, &context);
            self.apply_commands(window, &commands);
        }
        plan
    }

    fn dispatch_task_action(&mut self, window: Window, action: MouseAction) {
        let taskbar_desktop = self.taskbar_desktop_of(window);
        let context = self.action_context(window, taskbar_desktop);
        let commands = plan_task_action(action, &context);
        self.apply_commands(window, &commands);
    }

    fn action_context(&self, window: Window, taskbar_desktop: usize) -> TaskActionContext {
        let desktop = self
            .runtime
            .model
            .task_instance(window, 0, taskbar_desktop)
            .and_then(|id| self.runtime.model.tasks.get(id))
            .map_or(0, |task| task.desktop);
        TaskActionContext {
            window,
            desktop,
            current_desktop: self.current_desktop(),
            num_desktops: self.runtime.model.num_desktops() as u32,
            active_window: self.active(),
            next_window: self
                .runtime
                .neighbor_task(0, taskbar_desktop, Some(window), true),
            prev_window: self
                .runtime
                .neighbor_task(0, taskbar_desktop, Some(window), false),
        }
    }

    /// Simulated release over empty taskbar space.
    fn click_empty_taskbar(&mut self, button: u8, taskbar_desktop: usize) -> TaskbarClickPlan {
        let action = mouse_action_for_button(&self.config.mouse, button);
        let plan = plan_taskbar_click(
            self.config.taskbar.mode,
            taskbar_desktop,
            self.current_desktop(),
            action,
            false,
        );
        if let Some(target) = plan.switch_desktop {
            self.runtime.model.desktops.current = target;
        }
        plan
    }

    fn drag_from(&self, window: Window) -> TaskDrag {
        self.drag_from_on(window, 0, self.taskbar_desktop_of(window))
    }

    fn drag_from_on(&self, window: Window, panel: usize, desktop: usize) -> TaskDrag {
        TaskDrag {
            window,
            panel,
            desktop,
        }
    }

    fn taskbar_windows(&self, desktop: usize) -> Vec<Window> {
        self.taskbar_windows_on(0, desktop)
    }

    fn taskbar_windows_on(&self, panel: usize, desktop: usize) -> Vec<Window> {
        self.runtime
            .taskbar(panel, desktop)
            .iter()
            .filter_map(|id| self.runtime.model.tasks.get(*id))
            .map(|task| task.win)
            .collect()
    }
}

fn task_info(window: Window, title: &str) -> TaskInfo {
    TaskInfo {
        window,
        title: title.to_owned(),
        application: "test".to_owned(),
        desktop: 0,
        monitor: 0,
        state: TaskState::Normal,
        urgent_tick: 0,
        rect: Rect::default(),
        last_activation: None,
        icon: None,
        icon_sizes: Vec::new(),
        mean_color: Color::TRANSPARENT,
    }
}

/// Widget-layer taskbar with Title sorting, the same order the panel paints.
fn sorted_ui_state(tasks: &[(Window, &str)]) -> TaskbarState {
    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::SingleDesktop, 0);
    state.sort = TaskbarSort::Title;
    for &(window, title) in tasks {
        let id = state.add_test_task(0, task_info(window, title));
        state.visible.insert(id, true);
    }
    sort_all(&mut state);
    state
}

/// Builds the real widget taskbar state for one panel from the model and lays
/// it out, so geometry and `_NET_WM_ICON_GEOMETRY` inputs can be asserted.
/// X11 for the urgency-blink integration tests; skips unless
/// `TINT2_TEST_DISPLAY` points at a non-live lab.
fn test_x11() -> Option<X11> {
    let display = std::env::var("TINT2_TEST_DISPLAY").ok()?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping task action X11 test: refusing display {display:?}");
        return None;
    }
    Some(
        X11::connect_to_display(&display)
            .unwrap_or_else(|error| panic!("cannot connect to {display}: {error}")),
    )
}

fn create_test_window(x11: &X11) -> Window {
    let window = x11.conn.generate_id().expect("window id");
    x11.conn
        .create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            x11.root,
            0,
            0,
            10,
            10,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().override_redirect(1),
        )
        .expect("create test window");
    x11.flush().expect("flush window");
    window
}

fn ui_state_for_panel(runtime: &TaskbarRuntime, panel: usize) -> (TaskbarState, AreaTree) {
    let mut config = Config::default_tint2();
    config.finalize(1280, 800);
    let monitor = Monitor::new(0, 0, 1280, 800, true);
    let placement = panel_placement(&config, &monitor, panel);
    let (mut tree, panel_area, mut objects) = assemble_panel_area(&config, &placement, 1);
    let pairs: Vec<_> = objects.taskbars.iter().map(|&area| (area, None)).collect();
    let panel_monitor = runtime.model.absolute_monitor(panel);
    let mut state = new_taskbar_state(
        &config,
        true,
        1.0,
        monitor.width,
        monitor.height,
        placement.height,
        0,
        runtime.model.num_panels(),
        &pairs,
        &["1".to_owned()],
    );
    let specs: Vec<TaskSpec> = runtime
        .taskbar(panel, 0)
        .iter()
        .filter_map(|id| runtime.model.tasks.get(*id))
        .map(|task| TaskSpec {
            window: task.win,
            title: task.title.clone(),
            application: task.application.clone(),
            desktop: task.desktop,
            monitor: task.window_monitor,
            state: task.state,
            urgent_tick: task.urgent_tick,
            rect: task.cached_rect,
            last_activation: task.last_activation,
            icon: task.icon.clone(),
            icon_sizes: task.icon_sizes.clone(),
            mean_color: task.mean_color,
        })
        .collect();
    state.sync_tasks(&mut tree, &config, &[specs]);
    let visibility = VisibilityCtx {
        panel_monitor,
        ..VisibilityCtx::test()
    };
    state.update_visibility(&visibility);
    state.apply_visibility(&mut tree);
    layout_panel_with_taskbars(
        &mut tree,
        panel_area,
        &config,
        1.0,
        &TextMetrics::new(),
        &mut objects,
        None,
        &[],
        None,
        None,
        Some(&state),
    );
    (state, tree)
}

#[test]
fn toggle_iconify_minimizes_only_the_active_window() {
    let mut h = TaskHarness::new();
    let a = h.spawn("a");
    let b = h.spawn("b");
    h.activate(a);
    h.click_task(b, 1); // b not active -> activate b
    assert_eq!(h.active(), Some(b));
    h.click_task(b, 1); // b active -> iconify
    assert_eq!(h.window_state(b), TaskState::Iconified);
    assert_eq!(h.window_state(a), TaskState::Active);
}

#[test]
fn desktop_right_moves_to_next_desktop_and_not_past_the_end() {
    let mut h = TaskHarness::new_desktops(3);
    let a = h.spawn_on("a", 0);
    h.dispatch_task_action(a, MouseAction::DesktopRight);
    assert_eq!(h.desktop_of(a), 1);
    h.dispatch_task_action(a, MouseAction::DesktopRight);
    h.dispatch_task_action(a, MouseAction::DesktopRight);
    assert_eq!(h.desktop_of(a), 2);
    h.dispatch_task_action(a, MouseAction::DesktopRight);
    assert_eq!(
        h.desktop_of(a),
        2,
        "desktop_right stops at the last desktop"
    );
}

#[test]
fn click_on_empty_taskbar_switches_desktop_in_multi_mode() {
    let mut h = TaskHarness::new_desktops(2);
    h.set_taskbar_mode(TaskbarMode::MultiDesktop);
    let plan = h.click_empty_taskbar(1, 1);
    assert_eq!(plan.switch_desktop, Some(1));
    assert_eq!(h.current_desktop(), 1);
}

#[test]
fn next_prev_task_wraps_and_never_crashes_when_empty() {
    let mut h = TaskHarness::new();
    assert_eq!(h.next_task(), None); // no panic
    assert_eq!(h.prev_task(), None);
    let a = h.spawn("a");
    let b = h.spawn("b");
    h.activate(a);
    assert_eq!(h.next_task(), Some(b));
    assert_eq!(h.next_task(), Some(a));
    assert_eq!(h.prev_task(), Some(b));
}

#[test]
fn next_prev_follow_the_sorted_visible_taskbar_order() {
    let mut h = TaskHarness::new();
    let mike = h.spawn("Mike");
    let alpha = h.spawn("Alpha");
    let zulu = h.spawn("Zulu");
    let state = sorted_ui_state(&[(mike, "Mike"), (alpha, "Alpha"), (zulu, "Zulu")]);
    h.runtime
        .set_visible_orders(vec![state.visible_taskbar_orders()]);
    h.activate(alpha);

    // Sorted order is Alpha, Mike, Zulu, not the model spawn order
    // Mike, Alpha, Zulu.
    assert_eq!(h.next_task(), Some(mike), "sorted successor of Alpha");
    assert_eq!(h.next_task(), Some(zulu));
    assert_eq!(h.next_task(), Some(alpha), "wrap to the first sorted task");
    assert_eq!(h.prev_task(), Some(zulu), "wrapped predecessor");
}

#[test]
fn next_prev_fallback_to_model_order_without_widget_order() {
    let mut h = TaskHarness::new();
    let mike = h.spawn("Mike");
    let alpha = h.spawn("Alpha");
    let zulu = h.spawn("Zulu");
    h.activate(alpha);
    assert_eq!(h.next_task(), Some(zulu), "model order, not title order");
    assert_eq!(h.prev_task(), Some(alpha));
    let _ = mike;
}

#[test]
fn next_prev_refresh_after_rename_and_sort_taskbar_for_win() {
    let mut h = TaskHarness::new();
    let mike = h.spawn("Mike");
    let alpha = h.spawn("Alpha");
    let zulu = h.spawn("Zulu");
    let mut state = sorted_ui_state(&[(mike, "Mike"), (alpha, "Alpha"), (zulu, "Zulu")]);
    h.runtime
        .set_visible_orders(vec![state.visible_taskbar_orders()]);
    h.activate(alpha);

    let mike_id = *state
        .tasks
        .iter()
        .find(|(_, info)| info.window == mike)
        .map(|(id, _)| id)
        .expect("Mike task id");
    state.tasks.get_mut(&mike_id).expect("Mike info").title = "Aardvark".to_owned();
    assert!(sort_taskbar_for_win(&mut state, mike, Rect::default()));
    h.runtime
        .set_visible_orders(vec![state.visible_taskbar_orders()]);
    assert_eq!(
        h.prev_task(),
        Some(mike),
        "Aardvark is Alpha's sorted predecessor after the rename"
    );
    assert_eq!(h.next_task(), Some(alpha), "back to Alpha");
    assert_eq!(
        h.next_task(),
        Some(zulu),
        "Alpha's sorted successor after Aardvark moved to the front"
    );
}

#[test]
fn close_toggle_iconify_shade_and_maximize_emit_c_messages() {
    let mut h = TaskHarness::new();
    let a = h.spawn("a");
    let b = h.spawn("b");

    h.dispatch_task_action(a, MouseAction::Close);
    assert_eq!(h.sim.last_commands, [WindowCommand::Close(a)]);
    assert!(h.sim.closed.contains(&a));

    h.dispatch_task_action(b, MouseAction::Toggle);
    assert_eq!(h.sim.last_commands, [WindowCommand::Activate(b)]);
    assert_eq!(h.active(), Some(b));

    h.dispatch_task_action(a, MouseAction::Iconify);
    assert_eq!(h.sim.last_commands, [WindowCommand::Iconify(a)]);
    assert_eq!(h.window_state(a), TaskState::Iconified);

    h.dispatch_task_action(a, MouseAction::Shade);
    assert_eq!(
        h.sim.last_commands,
        [WindowCommand::ToggleState {
            window: a,
            state: StateToggle::Shaded
        }]
    );
    assert_eq!(h.sim.toggles.last(), Some(&(a, StateToggle::Shaded)));

    h.dispatch_task_action(a, MouseAction::MaximizeRestore);
    assert_eq!(
        h.sim.last_commands,
        [
            WindowCommand::ToggleState {
                window: a,
                state: StateToggle::MaximizedVert
            },
            WindowCommand::ToggleState {
                window: a,
                state: StateToggle::MaximizedHorz
            }
        ],
        "maximize toggles VERT then HORZ"
    );
}

#[test]
fn sticky_tasks_never_move_desktop() {
    let mut h = TaskHarness::new_desktops(3);
    let sticky = h.spawn_sticky("sticky");
    h.config.mouse.right = MouseAction::DesktopRight;
    h.activate(sticky);
    let plan = h.click_task(sticky, 3);
    assert!(plan.perform_action);
    assert_eq!(h.desktop_of(sticky), ALL_DESKTOPS);
    assert!(h.sim.last_commands.is_empty());
}

#[test]
fn noncurrent_taskbar_switches_then_acts_and_close_does_not_switch() {
    let mut h = TaskHarness::new_desktops(3);
    h.set_taskbar_mode(TaskbarMode::MultiDesktop);
    h.config.mouse.left = MouseAction::Toggle;
    h.config.mouse.middle = MouseAction::Close;
    h.config.mouse.right = MouseAction::DesktopRight;
    let a = h.spawn_on("a", 1);

    let plan = h.click_task(a, 1);
    assert_eq!(plan.switch_desktop, Some(1));
    assert!(plan.perform_action);
    assert_eq!(h.current_desktop(), 1);
    assert_eq!(h.active(), Some(a));

    h.runtime.model.desktops.current = 0;
    let plan = h.click_task(a, 2);
    assert_eq!(plan.switch_desktop, None, "close must not switch first");
    assert!(plan.perform_action);
    assert!(h.sim.closed.contains(&a));
    assert_eq!(h.current_desktop(), 0);

    h.runtime.model.desktops.current = 0;
    let plan = h.click_task(a, 3);
    assert_eq!(plan.switch_desktop, None, "desktop actions must not switch");
    assert_eq!(h.desktop_of(a), 2);
}

#[test]
fn noncurrent_toggle_iconify_switch_only_activates() {
    let mut h = TaskHarness::new_desktops(2);
    h.set_taskbar_mode(TaskbarMode::MultiDesktop);
    h.config.mouse.left = MouseAction::ToggleIconify;
    let a = h.spawn_on("a", 1);
    h.activate(a);
    let plan = h.click_task(a, 1);
    assert_eq!(plan.switch_desktop, Some(1));
    assert!(plan.activate_only);
    assert!(!plan.perform_action);
    assert_eq!(h.window_state(a), TaskState::Active);
}

#[test]
fn scroll_buttons_map_to_configured_actions() {
    let mut config = Config::default_tint2();
    config.mouse.scroll_up = MouseAction::DesktopLeft;
    config.mouse.scroll_down = MouseAction::NextTask;
    config.mouse.tilt_left = MouseAction::Close;
    config.mouse.tilt_right = MouseAction::MaximizeRestore;
    assert_eq!(
        mouse_action_for_button(&config.mouse, 4),
        MouseAction::DesktopLeft
    );
    assert_eq!(
        mouse_action_for_button(&config.mouse, 5),
        MouseAction::NextTask
    );
    assert_eq!(
        mouse_action_for_button(&config.mouse, 6),
        MouseAction::Close,
        "tilt buttons use their configured values, not a fixed fallback"
    );
    assert_eq!(
        mouse_action_for_button(&config.mouse, 7),
        MouseAction::MaximizeRestore
    );
    assert_eq!(
        mouse_action_for_button(&config.mouse, 8),
        MouseAction::ToggleIconify,
        "unknown buttons keep C's initialised action"
    );
    assert!(handles_click(ClickKind::Task, 4, &config));
    assert!(handles_click(ClickKind::Task, 5, &config));
    for button in [0, 6, 7, 8, 9] {
        assert!(
            !handles_click(ClickKind::Task, button, &config),
            "C only handles task buttons 1..=5, got {button}"
        );
    }
    config.clock.lclick_command = Some("true".to_owned());
    assert!(!handles_click(ClickKind::Clock, 8, &config));
}

#[test]
fn drag_swaps_on_the_same_taskbar_and_resets_on_release() {
    let mut h = TaskHarness::new();
    let a = h.spawn("a");
    let b = h.spawn("b");
    let c = h.spawn("c");
    assert_eq!(h.taskbar_windows(0), vec![a, b, c]);

    let mut session = DragSession::default();
    assert!(session.begin(&h.runtime, a, 0, 0));
    let drag = session.task.expect("drag started");
    assert!(dnd::swap_same_taskbar(&mut h.runtime, &drag, c));
    assert_eq!(h.taskbar_windows(0), vec![c, b, a]);
    session.dragged = true;
    assert!(!dnd::swap_same_taskbar(&mut h.runtime, &drag, drag.window));
    session.reset();
    assert!(session.task.is_none());
    assert!(!session.dragged);
}

#[test]
fn drag_moves_between_desktops_and_requests_the_switch() {
    let mut h = TaskHarness::new_desktops(2);
    h.set_taskbar_mode(TaskbarMode::MultiDesktop);
    let a = h.spawn_on("a", 0);
    let b = h.spawn_on("b", 0);
    let c = h.spawn_on("c", 1);

    let drag = h.drag_from(a);
    assert!(dnd::move_to_taskbar(
        &mut h.runtime,
        &drag,
        dnd::TaskDropTarget {
            panel: 0,
            desktop: 1
        },
        true
    ));
    assert_eq!(h.desktop_of(a), 1);
    assert_eq!(h.taskbar_desktop_of(a), 1);
    assert_eq!(h.taskbar_windows(0), vec![b]);
    assert_eq!(h.taskbar_windows(1), vec![a, c]);

    let requests = dnd::drag_requests(true, 1);
    assert_eq!(requests.window_desktop, 1, "_NET_WM_DESKTOP target");
    assert_eq!(requests.switch_desktop, Some(1));
    let requests = dnd::drag_requests(false, 1);
    assert_eq!(requests.switch_desktop, None);
}

#[test]
fn cross_panel_drag_same_monitor_moves_and_stays_visible() {
    let mut h = TaskHarness::new_panels(1, vec![0, 0]);
    let a = h.spawn_on_panel("a", 0, 0);
    let other = h.spawn_on_panel("other", 0, 1);
    assert_eq!(h.taskbar_windows_on(0, 0), vec![a]);
    assert_eq!(h.taskbar_windows_on(1, 0), vec![other]);

    let drag = h.drag_from_on(a, 0, 0);
    assert!(dnd::move_to_taskbar(
        &mut h.runtime,
        &drag,
        dnd::TaskDropTarget {
            panel: 1,
            desktop: 0
        },
        false
    ));

    let task = h.runtime.model.get_task(a).expect("moved task");
    assert_eq!(task.monitor, 1, "taskbar panel index");
    assert_eq!(
        task.window_monitor, 0,
        "the actual window monitor is kept truthful"
    );
    assert_eq!(task.panel_override, Some(1));
    assert_eq!(task.taskbar_desktop, 0);
    assert_eq!(task.desktop, 0);
    assert_eq!(h.taskbar_windows_on(0, 0), Vec::<Window>::new());
    assert_eq!(h.taskbar_windows_on(1, 0), vec![other, a]);

    // ConfigureNotify on the unchanged monitor must not undo the panel
    // assignment or lie about window_monitor.
    let same_monitor_rect = Rect {
        x: 10,
        y: 10,
        width: 120,
        height: 100,
    };
    h.runtime.model.apply_window_geometry(a, same_monitor_rect);
    let task = h.runtime.model.get_task(a).expect("moved task");
    assert_eq!(task.monitor, 1, "override survives geometry refresh");
    assert_eq!(task.window_monitor, 0);
    assert_eq!(task.panel_override, Some(1));

    let (source_state, source_tree) = ui_state_for_panel(&h.runtime, 0);
    assert!(source_state.taskbars[0].tasks.is_empty());
    assert!(source_state.task_area_geometry(&source_tree).is_empty());

    let (target_state, target_tree) = ui_state_for_panel(&h.runtime, 1);
    assert_eq!(target_state.taskbars[0].tasks.len(), 2);
    let info = target_state
        .tasks
        .values()
        .find(|info| info.window == a)
        .expect("moved task in target UI state");
    assert_eq!(
        info.monitor, 0,
        "UI keeps the actual window monitor; target panel has the same one"
    );
    let geometry = target_state.task_area_geometry(&target_tree);
    let moved = geometry
        .iter()
        .find(|entry| entry.window == a)
        .expect("geometry for moved task");
    assert!(
        moved.visible,
        "matching monitor keeps the reparented task visible"
    );
    assert_eq!(moved.desktop, 0);

    // This is exactly the input `update_icon_geometry_absolute` publishes.
    let live: HashSet<u32> = [other, a].into_iter().collect();
    let properties = aggregate_task_geometry(geometry, [], &live, 0);
    assert!(
        properties
            .iter()
            .any(|entry| entry.window == a && entry.visible),
        "the visible instance's _NET_WM_ICON_GEOMETRY is published"
    );
}

#[test]
fn panel_override_clears_when_the_window_monitor_changes() {
    let mut h = TaskHarness::new_panels(1, vec![0, 1]);
    let a = h.spawn_on_panel("a", 0, 0);
    let drag = h.drag_from_on(a, 0, 0);
    assert!(dnd::move_to_taskbar(
        &mut h.runtime,
        &drag,
        dnd::TaskDropTarget {
            panel: 1,
            desktop: 0
        },
        false
    ));
    assert_eq!(h.runtime.model.get_task(a).unwrap().panel_override, Some(1));

    // A genuine monitor change ends the explicit panel assignment.
    let other_monitor_rect = Rect {
        x: 1400,
        y: 10,
        width: 120,
        height: 100,
    };
    h.runtime.model.apply_window_geometry(a, other_monitor_rect);
    let task = h.runtime.model.get_task(a).expect("moved task");
    assert_eq!(task.panel_override, None);
    assert_eq!(task.monitor, 1);
    assert_eq!(task.window_monitor, 1);
}

#[test]
fn sort_mode_drag_resorts_instead_of_swapping() {
    assert_eq!(
        dnd::same_taskbar_drag(TaskbarSort::NoSort),
        dnd::SameTaskbarDrag::Swap
    );
    for sort in [
        TaskbarSort::Title,
        TaskbarSort::Application,
        TaskbarSort::Center,
        TaskbarSort::Lru,
        TaskbarSort::Mrv,
    ] {
        assert_eq!(
            dnd::same_taskbar_drag(sort),
            dnd::SameTaskbarDrag::Sort,
            "{sort:?} must re-sort rather than swap"
        );
    }
}

#[test]
fn task_update_geometry_keeps_cross_panel_override() {
    let Some(x11) = test_x11() else {
        return;
    };
    let window = create_test_window(&x11);
    let mut h = TaskHarness::new_panels(1, vec![0, 0]);
    h.register_existing(window, "moved", 0, 0);
    let drag = h.drag_from_on(window, 0, 0);
    assert!(dnd::move_to_taskbar(
        &mut h.runtime,
        &drag,
        dnd::TaskDropTarget {
            panel: 1,
            desktop: 0
        },
        false
    ));
    assert!(h.runtime.model.task_update_geometry(&x11, window));
    let task = h.runtime.model.get_task(window).expect("moved task");
    assert_eq!(task.monitor, 1);
    assert_eq!(task.window_monitor, 0);
    assert_eq!(task.panel_override, Some(1));
    assert_eq!(h.taskbar_windows_on(1, 0), vec![window]);
    let _ = x11.conn.destroy_window(window);
    let _ = x11.flush();
}

#[test]
fn release_after_swap_suppresses_the_task_action() {
    let mut h = TaskHarness::new();
    let a = h.spawn("a");
    let b = h.spawn("b");
    h.activate(a);
    let mut session = DragSession::default();
    assert!(session.begin(&h.runtime, a, 0, 0));
    let drag = session.task.expect("drag task");
    assert!(dnd::swap_same_taskbar(&mut h.runtime, &drag, b));
    session.dragged = true;

    let plan = h.release_task(b, 1, session.dragged);
    assert!(!plan.perform_action);
    assert_eq!(plan.switch_desktop, None);
    assert_eq!(h.active(), Some(a), "release must not activate the target");
    assert_eq!(h.window_state(b), TaskState::Normal);
}

#[test]
fn press_release_without_motion_runs_the_task_action() {
    let mut h = TaskHarness::new();
    let a = h.spawn("a");
    let b = h.spawn("b");
    h.activate(a);
    assert_eq!(h.active(), Some(a));
    let plan = h.release_task(b, 1, false);
    assert!(plan.perform_action);
    assert_eq!(h.active(), Some(b), "a click without motion activates");
}

#[test]
fn hide_different_desktop_cross_drag_requests_a_desktop_switch() {
    let mut h = TaskHarness::new_desktops(2);
    h.set_taskbar_mode(TaskbarMode::MultiDesktop);
    let a = h.spawn_on("a", 0);
    let drag = h.drag_from(a);
    assert!(dnd::move_to_taskbar(
        &mut h.runtime,
        &drag,
        dnd::TaskDropTarget {
            panel: 0,
            desktop: 1
        },
        true
    ));
    let requests = dnd::drag_requests(true, 1);
    assert_eq!(requests.window_desktop, 1);
    assert_eq!(
        requests.switch_desktop,
        Some(1),
        "taskbar_hide_different_desktop switches after the drop"
    );
    assert_eq!(dnd::drag_requests(false, 1).switch_desktop, None);
}

#[test]
fn drag_cancel_resets_and_the_next_release_runs_the_action() {
    let mut h = TaskHarness::new();
    let a = h.spawn("a");
    let b = h.spawn("b");
    h.activate(a);
    let mut session = DragSession::default();
    assert!(session.begin(&h.runtime, b, 0, 0));
    session.reset(); // Leave/cancel: no drag is in progress.
    assert!(session.task.is_none());
    assert!(!session.dragged);
    let plan = h.release_task(b, 1, session.dragged);
    assert!(plan.perform_action);
    assert_eq!(h.active(), Some(b));
}

#[test]
fn urgent_show_requests_all_panels_deterministically() {
    let mut h = TaskHarness::new_panels(1, vec![0, 1]);
    let a = 0x2001;
    let b = 0x2002;
    h.register_existing(a, "a", 1, 0);
    h.register_existing(b, "b", 0, 0);
    assert!(h.runtime.add_urgent(a));
    assert!(h.runtime.add_urgent(b));
    assert_eq!(
        h.runtime.take_urgent_show(),
        vec![0, 1],
        "every panel is requested once, in deterministic order"
    );
    assert!(h.runtime.take_urgent_show().is_empty());
}

#[test]
fn reload_clears_pending_urgent_show_requests() {
    let Some(x11) = test_x11() else {
        return;
    };
    let mut h = TaskHarness::new();
    let window = h.spawn("urgent");
    assert!(h.runtime.add_urgent(window));
    let _ = h.runtime.reload(&x11);
    assert!(h.runtime.take_urgent_show().is_empty());
    assert_eq!(
        h.runtime.urgent_timeout_ms(std::time::Instant::now()),
        u16::MAX
    );
}

#[test]
fn urgent_blink_two_tasks_iconified_even_and_timer_stop() {
    let Some(x11) = test_x11() else {
        return;
    };
    let mut h = TaskHarness::new();
    let normal = create_test_window(&x11);
    let iconified = create_test_window(&x11);
    x11.set_property_u32(
        iconified,
        x11.atoms.net_wm_state,
        AtomEnum::ATOM.into(),
        &[x11.atoms.net_wm_state_hidden],
    )
    .expect("mark window iconified");
    h.register_existing(normal, "normal", 0, 0);
    h.register_existing(iconified, "iconified", 0, 0);
    assert!(h.runtime.add_urgent(normal));
    assert!(h.runtime.add_urgent(iconified));

    assert!(h.runtime.blink_urgent(&x11, 4));
    assert_eq!(h.window_state(normal), TaskState::Urgent);
    assert_eq!(h.window_state(iconified), TaskState::Urgent);

    assert!(h.runtime.blink_urgent(&x11, 4));
    assert_eq!(h.window_state(normal), TaskState::Normal);
    assert_eq!(
        h.window_state(iconified),
        TaskState::Iconified,
        "even tick restores the iconified state"
    );

    for _ in 0..3 {
        h.runtime.blink_urgent(&x11, 4);
    }
    assert_eq!(h.window_state(normal), TaskState::Urgent);
    assert_eq!(h.window_state(iconified), TaskState::Urgent);
    assert!(
        !h.runtime.blink_urgent(&x11, 4),
        "state changes stop after max_tick_urgent"
    );
    assert_eq!(
        h.window_state(iconified),
        TaskState::Urgent,
        "an odd final tick leaves the task urgent"
    );
    assert!(h.runtime.urgent_timeout_ms(std::time::Instant::now()) <= 1000);

    h.runtime.remove_urgent(normal);
    h.runtime.remove_urgent(iconified);
    assert_eq!(
        h.runtime.urgent_timeout_ms(std::time::Instant::now()),
        u16::MAX
    );
    assert!(!h.runtime.blink_due(std::time::Instant::now()));
    let _ = x11.conn.destroy_window(normal);
    let _ = x11.conn.destroy_window(iconified);
    let _ = x11.flush();
}

#[test]
fn urgent_add_normalizes_ticks_prepends_and_skips_active() {
    let mut h = TaskHarness::new();
    let a = h.spawn("a");
    let b = h.spawn("b");
    for task in &mut h.runtime.model.tasks {
        task.urgent_tick = 7;
    }
    assert!(h.runtime.add_urgent(a));
    assert_eq!(
        h.runtime.model.get_task(a).map(|task| task.urgent_tick),
        Some(0)
    );
    assert!(h.runtime.add_urgent(b));
    assert!(!h.runtime.add_urgent(b), "duplicates are ignored");
    assert_eq!(h.runtime.urgent_windows(), &[b, a], "C prepends");

    h.activate(a);
    assert!(!h.runtime.is_urgent(a), "activation cancels urgency");
    h.runtime.add_urgent(a);
    assert!(!h.runtime.is_urgent(a), "active windows are skipped");

    h.runtime.remove_urgent(b);
    assert!(h.runtime.urgent_windows().is_empty());
    let now = std::time::Instant::now();
    assert!(!h.runtime.blink_due(now));
    assert_eq!(h.runtime.urgent_timeout_ms(now), u16::MAX);
}

#[test]
fn urgent_blink_alternates_and_stops_after_max_tick() {
    assert_eq!(next_urgent_tick(0, 4, false), Some((1, TaskState::Urgent)));
    assert_eq!(next_urgent_tick(1, 4, false), Some((2, TaskState::Normal)));
    assert_eq!(
        next_urgent_tick(1, 4, true),
        Some((2, TaskState::Iconified))
    );
    assert_eq!(next_urgent_tick(4, 4, false), Some((5, TaskState::Urgent)));
    assert_eq!(
        next_urgent_tick(5, 4, false),
        None,
        "state changes stop after max_tick"
    );

    let now = std::time::Instant::now();
    let mut timer = UrgentTimer::new();
    timer.arm(now);
    assert_eq!(timer.timeout_ms(now), 10);
    timer.reschedule(now);
    assert_eq!(timer.timeout_ms(now), 1000);
}

#[test]
fn forwarded_click_uses_root_coordinates_without_focus() {
    let event = x11rb::protocol::xproto::ButtonPressEvent {
        response_type: x11rb::protocol::xproto::BUTTON_PRESS_EVENT,
        detail: 2,
        sequence: 0,
        time: 99,
        root: 0x77,
        event: 0x88,
        child: 0,
        root_x: 640,
        root_y: 20,
        event_x: 5,
        event_y: 6,
        state: x11rb::protocol::xproto::KeyButMask::default(),
        same_screen: true,
    };
    let forwarded = actions::forwarded_button_press(&event, 0x77);
    assert_eq!(forwarded.event, 0x77);
    assert_eq!((forwarded.event_x, forwarded.event_y), (640, 20));
    assert_eq!(forwarded.detail, 2);
    assert_eq!(forwarded.time, 99);

    let release = x11rb::protocol::xproto::ButtonReleaseEvent {
        response_type: x11rb::protocol::xproto::BUTTON_RELEASE_EVENT,
        detail: 3,
        sequence: 0,
        time: 100,
        root: 0x77,
        event: 0x88,
        child: 0,
        root_x: 700,
        root_y: 30,
        event_x: 7,
        event_y: 8,
        state: x11rb::protocol::xproto::KeyButMask::BUTTON2,
        same_screen: true,
    };
    let forwarded = actions::forwarded_button_release(&release, 0x77);
    assert_eq!(forwarded.event, 0x77);
    assert_eq!((forwarded.event_x, forwarded.event_y), (700, 30));
    assert_eq!(forwarded.detail, 3);
    assert_eq!(forwarded.time, 100);
}

#[test]
fn urgent_state_switches_background_and_font_indices() {
    let mut config = Config::default_tint2();
    config.finalize(1280, 800);
    config.backgrounds.push(tint2_config::Background::default());
    let urgent_background = config.backgrounds.len() - 1;
    let normal_background = config.task.background[TaskState::Normal as usize];
    let urgent_color = Color::rgb8(250, 20, 30);
    config.task.background[TaskState::Urgent as usize] = urgent_background;
    config.task.font_color[TaskState::Urgent as usize] = urgent_color;

    let monitor = Monitor::new(0, 0, 1280, 800, true);
    let placement = panel_placement(&config, &monitor, 0);
    let (mut tree, _panel, objects) = tint2_ui::assemble_panel_area(&config, &placement, 1);
    let pairs: Vec<_> = objects.taskbars.iter().map(|&area| (area, None)).collect();
    let mut state = new_taskbar_state(
        &config,
        true,
        1.0,
        monitor.width,
        monitor.height,
        placement.height,
        0,
        1,
        &pairs,
        &["1".to_owned()],
    );
    let mut spec = TaskSpec {
        window: 0x42,
        title: "urgent".to_owned(),
        application: "app".to_owned(),
        desktop: 0,
        monitor: 0,
        state: TaskState::Normal,
        urgent_tick: 0,
        rect: Rect::default(),
        last_activation: None,
        icon: None,
        icon_sizes: Vec::new(),
        mean_color: Color::TRANSPARENT,
    };
    state.sync_tasks(&mut tree, &config, &[vec![spec.clone()]]);
    state.update_visibility(&VisibilityCtx::test());
    state.apply_visibility(&mut tree);
    let area = *state.task_areas.values().next().expect("task area");
    assert_eq!(tree[area].background, normal_background);

    spec.state = TaskState::Urgent;
    state.sync_tasks(&mut tree, &config, &[vec![spec]]);
    state.update_visibility(&VisibilityCtx::test());
    state.apply_visibility(&mut tree);
    assert_eq!(
        tree[area].background, urgent_background,
        "set_task_state picks the urgent background"
    );

    let metrics = TextMetrics::new();
    state.refresh_views(&tree, &config, &metrics);
    let view = state.view_for_area(area).expect("task view");
    assert_eq!(view.font_color[TaskState::Urgent as usize], urgent_color);
    assert_eq!(view.state, TaskState::Urgent);
}
