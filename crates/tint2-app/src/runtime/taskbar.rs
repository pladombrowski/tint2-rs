//! Taskbar runtime glue: keeps the [`TaskModel`] synchronized with the X11
//! event stream, groups task instances per panel/taskbar, persists task order
//! across reloads and publishes `_NET_WM_ICON_GEOMETRY`.
//!
//! Task 24 deliberately does not create widget areas; Task 25 consumes
//! [`TaskbarRuntime::taskbar`] to build the taskbar layout. The runtime is
//! already usable on its own by the X11-gated tests and by `DEBUG_TASKS=1`.

use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

use tint2_config::TaskState;
use tint2_core::geometry::Rect;
use tint2_core::tint2_log;
use tint2_ui::TaskGeometry;
use tint2_x11::{
    Desktops, PanelPlacement, X11, X11Error, read_desktops, window_is_iconified, window_is_urgent,
};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, Window};

use crate::runtime::urgency::{UrgentTimer, next_urgent_tick};
use crate::task_model::{TaskId, TaskModel, window_hints_urgent};

/// What changed after one event, so the panel layer can resize/redraw only
/// when needed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskbarChange {
    /// The task set or taskbar/panel placement changed; task areas must be
    /// rebuilt or relaid out.
    pub list: bool,
    /// Title, icon, urgency/iconified state, current desktop, desktop-name
    /// metadata or cached window geometry changed; existing task areas can be
    /// redrawn or re-sorted in place.
    pub content: bool,
    /// The active task changed.
    pub active: bool,
    /// `_NET_WM_ICON_GEOMETRY` was written for at least one task.
    pub geometry: bool,
}

impl TaskbarChange {
    pub fn changed(self) -> bool {
        self.list || self.content || self.active || self.geometry
    }
}

/// One task model applied to `[panel][taskbar_desktop]` lists.
pub struct TaskbarRuntime {
    pub model: TaskModel,
    pub taskbars: Vec<Vec<Vec<TaskId>>>,
    /// Windows in C's `urgent_list`, with the newest entry first (C prepends).
    urgent: Vec<Window>,
    /// C `urgent_timer` (10 ms first delay, 1 s period).
    urgent_timer: UrgentTimer,
    /// Panels whose hidden autohide strips must be shown for newly urgent
    /// tasks. Sorted by panel index, so multiple additions are deterministic.
    urgent_show: BTreeSet<usize>,
    /// Last `_NET_WM_ICON_GEOMETRY` value written per window (`None` when the
    /// property was deleted), so unrelated applies do not re-issue requests.
    icon_geometry: HashMap<Window, Option<[u32; 4]>>,
    /// Sorted visible task windows per `[panel][taskbar_desktop]`, published by
    /// the widget layer after sorting. Next/prev follow this order so they
    /// match what the user sees; absent entries fall back to model order.
    visible_orders: Vec<Vec<Vec<Window>>>,
}

impl TaskbarRuntime {
    /// Wraps a model and computes the initial taskbar grouping.
    pub fn new(model: TaskModel) -> Self {
        let mut runtime = Self {
            model,
            taskbars: Vec::new(),
            urgent: Vec::new(),
            urgent_timer: UrgentTimer::new(),
            urgent_show: BTreeSet::new(),
            icon_geometry: HashMap::new(),
            visible_orders: Vec::new(),
        };
        runtime.regroup();
        runtime
    }

    /// Rebuilds `[panel][desktop]` task lists from the model's task order.
    pub fn regroup(&mut self) {
        let desktops = self.model.num_desktops();
        self.taskbars = vec![vec![Vec::new(); desktops]; self.model.num_panels()];
        for (id, task) in self.model.tasks.iter().enumerate() {
            if let Some(panel) = self.taskbars.get_mut(task.monitor)
                && let Some(taskbar) = panel.get_mut(task.taskbar_desktop)
            {
                taskbar.push(id);
            }
        }
    }

    /// Task ids on one panel taskbar, in current order.
    pub fn taskbar(&self, panel: usize, desktop: usize) -> &[TaskId] {
        self.taskbars
            .get(panel)
            .and_then(|taskbars| taskbars.get(desktop))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Publishes the widget layer's sorted visible task order per
    /// `[panel][desktop]`. The runtime uses it for `NextTask`/`PrevTask`.
    pub fn set_visible_orders(&mut self, orders: Vec<Vec<Vec<Window>>>) {
        self.visible_orders = orders;
    }

    fn cycle_order(
        order: &[Window],
        active: Option<Window>,
        clicked: Option<Window>,
        forward: bool,
    ) -> Option<Window> {
        if order.is_empty() {
            return None;
        }
        let start = active
            .filter(|win| order.contains(win))
            .or_else(|| clicked.filter(|win| order.contains(win)))?;
        let position = order.iter().position(|win| *win == start)?;
        let next = if forward {
            (position + 1) % order.len()
        } else {
            (position + order.len() - 1) % order.len()
        };
        order.get(next).copied()
    }

    /// C `find_active_task` + `next_task`/`prev_task`, following the sorted
    /// visible taskbar order published by the panels. If no widget order is
    /// available (or the starting task is not visible), falls back to the
    /// model taskbar order.
    pub fn neighbor_task(
        &self,
        panel: usize,
        desktop: usize,
        clicked: Option<Window>,
        forward: bool,
    ) -> Option<Window> {
        let model_order: Vec<Window> = self
            .taskbar(panel, desktop)
            .iter()
            .filter_map(|id| self.model.tasks.get(*id).map(|task| task.win))
            .collect();
        if model_order.is_empty() {
            return None;
        }
        let active = self.model.active_window();
        if let Some(visible) = self
            .visible_orders
            .get(panel)
            .and_then(|taskbars| taskbars.get(desktop))
        {
            let visible: Vec<Window> = visible
                .iter()
                .copied()
                .filter(|win| model_order.contains(win))
                .collect();
            if let Some(next) = Self::cycle_order(&visible, active, clicked, forward) {
                return Some(next);
            }
        }
        Self::cycle_order(&model_order, active, clicked, forward)
    }

    /// C `add_urgent`: ignore the active window, normalize to the first task
    /// instance, reset its blink tick, prepend to the urgent list and arm the
    /// 10 ms/1 s blink timer when this is the first urgent window.
    pub fn add_urgent(&mut self, win: Window) -> bool {
        if self.model.active_window() == Some(win) {
            return false;
        }
        let Some(first) = self
            .model
            .by_window
            .get(&win)
            .and_then(|ids| ids.first().copied())
        else {
            return false;
        };
        if let Some(task) = self.model.tasks.get_mut(first) {
            task.urgent_tick = 0;
        }
        if self.urgent.contains(&win) {
            return false;
        }
        self.urgent.insert(0, win);
        self.urgent_timer.arm(Instant::now());
        if let Some(panel) = self.model.get_task(win).map(|task| task.monitor) {
            self.urgent_show.insert(panel);
        }
        if std::env::var_os("DEBUG_ACTIONS").is_some() {
            tint2_log!("action urgent add window=0x{win:x} tick=0");
        }
        true
    }

    /// Removes one window from `urgent_list`, C `del_urgent`.
    pub fn remove_urgent(&mut self, win: Window) {
        if self.urgent.contains(&win) && std::env::var_os("DEBUG_ACTIONS").is_some() {
            tint2_log!("action urgent del window=0x{win:x}");
        }
        self.urgent.retain(|window| *window != win);
        if self.urgent.is_empty() {
            self.urgent_timer.stop();
        }
    }

    /// Drops windows that were removed or became active, C `del_urgent` from
    /// `remove_task` and `set_task_state(TASK_ACTIVE)`.
    pub fn prune_urgent(&mut self) {
        let before = self.urgent.clone();
        self.urgent.retain(|win| {
            self.model
                .by_window
                .get(win)
                .and_then(|ids| ids.first())
                .and_then(|id| self.model.tasks.get(*id))
                .is_some_and(|task| task.state != TaskState::Active)
        });
        if std::env::var_os("DEBUG_ACTIONS").is_some() {
            for win in before {
                if !self.urgent.contains(&win) {
                    tint2_log!("action urgent del window=0x{win:x}");
                }
            }
        }
        if self.urgent.is_empty() {
            self.urgent_timer.stop();
        }
    }

    /// Windows in the urgent list, newest first (C `urgent_list` order).
    pub fn urgent_windows(&self) -> &[Window] {
        &self.urgent
    }

    /// True when `win` is in the urgent list.
    pub fn is_urgent(&self, win: Window) -> bool {
        self.urgent.contains(&win)
    }

    /// Consumes the panels requested by newly added urgent tasks, ascending.
    pub fn take_urgent_show(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.urgent_show).into_iter().collect()
    }

    /// Re-evaluates urgency after a desktop move, C `remove_task`/`add_task`
    /// dropping and re-adding the window in `urgent_list`.
    fn recheck_urgent(&mut self, x11: &X11, win: Window) {
        self.remove_urgent(win);
        if window_is_urgent(x11, win) || window_hints_urgent(x11, win) {
            self.add_urgent(win);
        }
    }

    /// True when C `blink_urgent` should run now.
    pub fn blink_due(&self, now: Instant) -> bool {
        self.urgent_timer.is_due(now)
    }

    /// Milliseconds until the next blink, for the event-loop poll timeout.
    pub fn urgent_timeout_ms(&self, now: Instant) -> u16 {
        self.urgent_timer.timeout_ms(now)
    }

    /// C `blink_urgent`: advance every urgent task and apply the new state.
    /// Reschedules 1000 ms from now while the list is non-empty.
    pub fn blink_urgent(&mut self, x11: &X11, max_tick: i32) -> bool {
        if self.urgent.is_empty() {
            self.urgent_timer.stop();
            return false;
        }
        let mut changed = false;
        let windows = self.urgent.clone();
        for win in windows {
            let Some(ids) = self.model.by_window.get(&win).cloned() else {
                self.urgent.retain(|window| *window != win);
                continue;
            };
            let Some(first) = ids.first().copied() else {
                continue;
            };
            let Some(task) = self.model.tasks.get(first) else {
                continue;
            };
            let iconified = window_is_iconified(x11, win);
            let Some((tick, state)) = next_urgent_tick(task.urgent_tick, max_tick, iconified)
            else {
                continue;
            };
            if let Some(task) = self.model.tasks.get_mut(first) {
                task.urgent_tick = tick;
            }
            self.model.set_task_state(first, state);
            changed = true;
        }
        if self.urgent.is_empty() {
            self.urgent_timer.stop();
        } else {
            self.urgent_timer.reschedule(Instant::now());
        }
        changed
    }

    /// C `taskbar_refresh_tasklist`: reconcile with `_NET_CLIENT_LIST` and
    /// regroup the panel taskbars.
    pub fn refresh(&mut self, x11: &X11) -> TaskbarChange {
        let previous_active = self.model.active;
        let before = self.layout_signature();
        let known: std::collections::HashSet<Window> =
            self.model.by_window.keys().copied().collect();
        let changed = self.model.refresh(x11);
        self.regroup();
        // C `add_task` calls `add_urgent` for newly tracked urgent windows.
        let windows: Vec<Window> = self.model.by_window.keys().copied().collect();
        for win in windows {
            if !known.contains(&win)
                && (window_is_urgent(x11, win) || window_hints_urgent(x11, win))
            {
                self.add_urgent(win);
            }
        }
        self.prune_urgent();
        if debug_tasks_enabled() {
            dump_tasks(&self.model);
        }
        TaskbarChange {
            list: before != self.layout_signature(),
            content: changed,
            active: previous_active != self.model.active,
            geometry: false,
        }
    }

    /// Task button identity, taskbar and panel for change detection.
    fn layout_signature(&self) -> Vec<(Window, usize, usize)> {
        self.model
            .tasks
            .iter()
            .map(|task| (task.win, task.monitor, task.taskbar_desktop))
            .collect()
    }

    /// C cleanup/reload order: snapshot every taskbar, drop all tasks and add
    /// them back in the saved order. New windows keep their client-list order
    /// after the restored ones.
    pub fn reload(&mut self, x11: &X11) -> TaskbarChange {
        self.save_order();
        self.model.clear_tasks(x11);
        self.urgent.clear();
        self.urgent_timer.stop();
        self.urgent_show.clear();
        self.regroup();
        self.refresh(x11)
    }

    /// Stores the current per-taskbar order for the next refresh/reload.
    pub fn save_order(&mut self) {
        let desktops = self.model.num_desktops();
        let mut order = vec![Vec::new(); self.model.num_panels() * desktops];
        for (panel, taskbars) in self.taskbars.iter().enumerate() {
            for (desktop, taskbar) in taskbars.iter().enumerate() {
                let index = panel * desktops + desktop;
                let Some(saved) = order.get_mut(index) else {
                    continue;
                };
                for id in taskbar {
                    if let Some(task) = self.model.tasks.get(*id) {
                        saved.push(task.win);
                    }
                }
            }
        }
        self.model.restore_order(order);
    }

    /// Applies one X event. Returns which parts of the taskbar need work.
    pub fn handle_event(&mut self, x11: &X11, event: &Event) -> TaskbarChange {
        match event {
            Event::PropertyNotify(event) => {
                if event.window == x11.root {
                    self.handle_root_property(x11, event.atom)
                } else {
                    self.handle_window_property(x11, event.window, event.atom)
                }
            }
            Event::ConfigureNotify(event) if event.window != x11.root => {
                self.handle_configure(x11, event.window)
            }
            Event::DestroyNotify(event) => self.handle_destroy(x11, event.window),
            _ => TaskbarChange::default(),
        }
    }

    /// Root-window properties tint2 reacts to: client list, active window and
    /// the desktop/viewport group.
    pub fn handle_root_property(&mut self, x11: &X11, atom: Atom) -> TaskbarChange {
        if atom == x11.atoms.net_client_list {
            self.refresh(x11)
        } else if atom == x11.atoms.net_active_window {
            let changed = self.model.reset_active_task(x11);
            self.prune_urgent();
            TaskbarChange {
                content: changed,
                active: changed,
                ..TaskbarChange::default()
            }
        } else if atom == x11.atoms.net_number_of_desktops
            || atom == x11.atoms.net_current_desktop
            || atom == x11.atoms.net_desktop_names
            || atom == x11.atoms.net_desktop_geometry
            || atom == x11.atoms.net_desktop_viewport
            || atom == x11.atoms.net_workarea
        {
            let mut change = self.update_desktops(x11);
            // Workarea/geometry/viewport changes do not necessarily change the
            // desktop snapshot, but Task 25 re-applies taskbar placement and
            // icon geometry for them (panel relocation itself is Task 31).
            change.content = true;
            change
        } else {
            TaskbarChange::default()
        }
    }

    /// `ConfigureNotify` for a tracked window: refresh its rectangle, monitor
    /// and (in viewport mode) desktop, then regroup when the panel changes.
    pub fn handle_configure(&mut self, x11: &X11, win: Window) -> TaskbarChange {
        let before = self.layout_signature();
        let changed = self.model.task_update_geometry(x11, win);
        if changed {
            self.regroup();
        }
        TaskbarChange {
            list: before != self.layout_signature(),
            content: changed,
            ..TaskbarChange::default()
        }
    }

    /// `DestroyNotify` for a tracked window: drop every instance immediately
    /// instead of waiting for the next `_NET_CLIENT_LIST` refresh.
    pub fn handle_destroy(&mut self, x11: &X11, win: Window) -> TaskbarChange {
        let removed = self.model.remove_window(x11, win);
        if removed {
            self.regroup();
            self.remove_urgent(win);
        }
        TaskbarChange {
            list: removed,
            ..TaskbarChange::default()
        }
    }

    /// Window properties handled by C `main.c`: titles, `_NET_WM_STATE`,
    /// `WM_STATE`, `_NET_WM_ICON`, `_NET_WM_DESKTOP` and `WM_HINTS`.
    pub fn handle_window_property(&mut self, x11: &X11, win: Window, atom: Atom) -> TaskbarChange {
        if !self.model.by_window.contains_key(&win) {
            // C adds a viewable, non-skip window when _NET_WM_STATE arrives
            // after the client list (xfce4 minimized-to-tray case).
            if atom == x11.atoms.net_wm_state
                && window_is_viewable(x11, win)
                && !tint2_x11::window_is_skip_taskbar(x11, win)
            {
                let added = self.model.add_task(x11, win);
                if added {
                    self.regroup();
                    if window_is_urgent(x11, win) || window_hints_urgent(x11, win) {
                        self.add_urgent(win);
                    }
                }
                return TaskbarChange {
                    list: added,
                    ..TaskbarChange::default()
                };
            }
            return TaskbarChange::default();
        }

        if atom == x11.atoms.net_wm_visible_name
            || atom == x11.atoms.net_wm_name
            || atom == x11.atoms.wm_name
        {
            let changed = self.model.task_update_title(x11, win);
            return TaskbarChange {
                content: changed,
                ..TaskbarChange::default()
            };
        }
        if atom == x11.atoms.net_wm_state {
            if tint2_x11::window_is_skip_taskbar(x11, win) {
                let removed = self.model.remove_window(x11, win);
                if removed {
                    self.regroup();
                    self.remove_urgent(win);
                }
                return TaskbarChange {
                    list: removed,
                    ..TaskbarChange::default()
                };
            }
            if window_is_urgent(x11, win) {
                self.add_urgent(win);
            }
            let changed = self.model.task_update_state(x11, win);
            self.prune_urgent();
            return TaskbarChange {
                content: changed,
                ..TaskbarChange::default()
            };
        }
        if atom == x11.atoms.wm_state {
            let changed = self.model.task_update_wm_state(x11, win);
            self.prune_urgent();
            return TaskbarChange {
                content: changed,
                ..TaskbarChange::default()
            };
        }
        if atom == x11.atoms.net_wm_icon {
            let changed = self.model.task_update_icon(x11, win);
            return TaskbarChange {
                content: changed,
                ..TaskbarChange::default()
            };
        }
        if atom == x11.atoms.net_wm_desktop {
            let changed = self.model.task_update_desktop(x11, win);
            if changed {
                self.regroup();
                self.recheck_urgent(x11, win);
            }
            return TaskbarChange {
                list: changed,
                ..TaskbarChange::default()
            };
        }
        if atom == x11.atoms.wm_hints {
            if window_hints_urgent(x11, win) {
                self.add_urgent(win);
            }
            let icon_changed = self.model.task_update_icon(x11, win);
            let state_changed = self.model.task_update_state(x11, win);
            return TaskbarChange {
                content: icon_changed || state_changed,
                ..TaskbarChange::default()
            };
        }
        TaskbarChange::default()
    }

    /// C's desktop property group: a count change rebuilds the task list;
    /// otherwise viewport mode recomputes each window's desktop. Current
    /// desktop and name changes are reported as content changes for Task 25's
    /// visibility/taskbar-name update.
    fn update_desktops(&mut self, x11: &X11) -> TaskbarChange {
        let desktops = read_desktops(x11);
        self.apply_desktops(x11, desktops)
    }

    /// Applies a desktop snapshot. Exposed separately from
    /// [`Self::handle_root_property`] so the event loop can read the whole
    /// snapshot once and Task 25 tests can feed synthetic viewports.
    pub fn apply_desktops(&mut self, x11: &X11, desktops: Desktops) -> TaskbarChange {
        let previous_current = self.model.desktops.current;
        let previous_names = self.model.desktops.names.clone();
        let current_changed = desktops.current != previous_current;
        let names_changed = desktops.names != previous_names;
        let count_changed = desktops.count != self.model.desktops.count;
        if count_changed {
            // Save with the old count before replacing it.
            self.save_order();
            self.model.desktops = desktops;
            self.model.clear_tasks(x11);
            self.regroup();
            let mut change = self.refresh(x11);
            change.content |= current_changed || names_changed;
            return change;
        }
        let viewport_mode = desktops.viewports.is_some();
        self.model.desktops = desktops;

        let mut list_changed = false;
        if viewport_mode {
            let windows: Vec<Window> = self.model.by_window.keys().copied().collect();
            for win in windows {
                let Some(task) = self.model.get_task(win) else {
                    continue;
                };
                let desktop = tint2_x11::get_window_desktop(x11, win, &self.model.desktops);
                if desktop != task.desktop {
                    list_changed |= self.model.task_update_desktop(x11, win);
                    self.recheck_urgent(x11, win);
                }
            }
            if list_changed {
                self.regroup();
            }
        }
        TaskbarChange {
            list: list_changed,
            content: current_changed || names_changed,
            ..TaskbarChange::default()
        }
    }

    /// Publishes `_NET_WM_ICON_GEOMETRY` for the supplied task button areas.
    /// The returned change has `geometry` set when at least one property was
    /// written or deleted.
    pub fn update_icon_geometry(
        &mut self,
        x11: &X11,
        placement: &PanelPlacement,
        areas: &[TaskAreaGeometry],
    ) -> Result<TaskbarChange, X11Error> {
        self.update_icon_geometry_with(x11, areas, |area| icon_geometry_value(placement, area))
    }

    /// Same as [`Self::update_icon_geometry`] with root-absolute rectangles.
    pub fn update_icon_geometry_absolute(
        &mut self,
        x11: &X11,
        areas: &[TaskAreaGeometry],
    ) -> Result<TaskbarChange, X11Error> {
        self.update_icon_geometry_with(x11, areas, |area| {
            [
                area.x as u32,
                area.y as u32,
                area.width as u32,
                area.height as u32,
            ]
        })
    }

    fn update_icon_geometry_with(
        &mut self,
        x11: &X11,
        areas: &[TaskAreaGeometry],
        encode: impl Fn(&Rect) -> [u32; 4],
    ) -> Result<TaskbarChange, X11Error> {
        let mut touched = 0usize;
        for entry in areas {
            let desired = entry.visible.then(|| encode(&entry.area));
            if self.icon_geometry.get(&entry.window) == Some(&desired) {
                continue;
            }
            if !window_exists(x11, entry.window) {
                self.icon_geometry.remove(&entry.window);
                continue;
            }
            if let Some(value) = desired {
                x11.set_property_u32(
                    entry.window,
                    x11.atoms.net_wm_icon_geometry,
                    AtomEnum::CARDINAL.into(),
                    &value,
                )?;
            } else {
                x11.delete_property(entry.window, x11.atoms.net_wm_icon_geometry)?;
            }
            self.icon_geometry.insert(entry.window, desired);
            touched += 1;
        }
        Ok(TaskbarChange {
            geometry: touched > 0,
            ..TaskbarChange::default()
        })
    }

    /// `DEBUG_TASKS=1` dump, called after a refresh or at startup.
    pub fn debug_dump(&self) {
        dump_tasks(&self.model);
    }
}

/// Aggregates task geometry from every panel and removes duplicate windows.
///
/// One entry per window survives: a visible instance wins over a hidden one,
/// and among equally visible instances the current desktop's sticky instance
/// wins. Removal entries are appended only when no live entry exists for the
/// window, and always after all writes.
pub fn aggregate_task_geometry(
    entries: impl IntoIterator<Item = TaskGeometry>,
    removed: impl IntoIterator<Item = u32>,
    live_windows: &std::collections::HashSet<u32>,
    current_desktop: usize,
) -> Vec<TaskAreaGeometry> {
    let mut chosen: HashMap<Window, TaskGeometry> = HashMap::new();
    for entry in entries {
        match chosen.get(&entry.window) {
            None => {
                chosen.insert(entry.window, entry);
            }
            Some(current) => {
                let better_visible = entry.visible && !current.visible;
                let current_desktop_tie = entry.visible == current.visible
                    && entry.desktop == current_desktop
                    && current.desktop != current_desktop;
                if better_visible || current_desktop_tie {
                    chosen.insert(entry.window, entry);
                }
            }
        }
    }

    let mut writes = Vec::with_capacity(chosen.len());
    let mut deletes = Vec::new();
    for entry in chosen.values() {
        let area = TaskAreaGeometry {
            window: entry.window,
            area: entry.area,
            visible: entry.visible,
        };
        if entry.visible {
            writes.push(area);
        } else {
            deletes.push(area);
        }
    }
    let mut removed: Vec<u32> = removed.into_iter().collect();
    removed.sort_unstable();
    removed.dedup();
    for window in removed {
        if !chosen.contains_key(&window) && !live_windows.contains(&window) {
            deletes.push(TaskAreaGeometry {
                window,
                area: Rect::default(),
                visible: false,
            });
        }
    }
    writes.sort_by_key(|entry| entry.window);
    deletes.sort_by_key(|entry| entry.window);
    writes.extend(deletes);
    writes
}

/// One task button area used for `_NET_WM_ICON_GEOMETRY`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskAreaGeometry {
    pub window: Window,
    /// Area position relative to the panel window (C `Area::posx/posy`).
    pub area: Rect,
    /// C `Area::on_screen`: hidden tasks delete the property.
    pub visible: bool,
}

/// C `on_change_task`: absolute area rectangle, or delete when hidden.
pub fn icon_geometry_value(placement: &PanelPlacement, area: &Rect) -> [u32; 4] {
    [
        placement.x.wrapping_add(area.x) as u32,
        placement.y.wrapping_add(area.y) as u32,
        area.width as u32,
        area.height as u32,
    ]
}

/// Sets `_NET_WM_ICON_GEOMETRY` (`CARDINAL/32`) for visible tasks and deletes
/// it for hidden ones. Returns the number of properties touched.
pub fn update_task_icon_geometry(
    x11: &X11,
    placement: &PanelPlacement,
    areas: &[TaskAreaGeometry],
) -> Result<usize, X11Error> {
    let mut touched = 0usize;
    for entry in areas {
        if !window_exists(x11, entry.window) {
            continue;
        }
        if entry.visible {
            let value = icon_geometry_value(placement, &entry.area);
            x11.set_property_u32(
                entry.window,
                x11.atoms.net_wm_icon_geometry,
                AtomEnum::CARDINAL.into(),
                &value,
            )?;
        } else {
            x11.delete_property(entry.window, x11.atoms.net_wm_icon_geometry)?;
        }
        touched += 1;
    }
    Ok(touched)
}

fn window_exists(x11: &X11, win: Window) -> bool {
    x11.conn
        .get_window_attributes(win)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .is_some()
}

/// True when `DEBUG_TASKS` is set.
pub fn debug_tasks_enabled() -> bool {
    std::env::var_os("DEBUG_TASKS").is_some()
}

/// `DEBUG_TASKS=1` task dump. Columns are tab-separated:
/// window, title, application, desktop, panel index, state, taskbar desktop,
/// cached window x/y/w/h and `_NET_WM_ICON` sizes.
pub fn dump_tasks(model: &TaskModel) {
    if !debug_tasks_enabled() {
        return;
    }
    for task in &model.tasks {
        let sizes: Vec<String> = task
            .icon_sizes
            .iter()
            .map(|(width, height)| format!("{width}x{height}"))
            .collect();
        tint2_log!(
            "task\t0x{:x}\t{}\t{}\t{}\t{}\t{:?}\t{}\t{}\t{}\t{}\t{}\t{}",
            task.win,
            sanitize_field(&task.title),
            sanitize_field(&task.application),
            task.desktop,
            task.monitor,
            task.state,
            task.taskbar_desktop,
            task.cached_rect.x,
            task.cached_rect.y,
            task.cached_rect.width,
            task.cached_rect.height,
            sizes.join(","),
        );
    }
}

fn sanitize_field(value: &str) -> String {
    value.replace(['\t', '\n', '\r'], " ")
}

fn window_is_viewable(x11: &X11, win: Window) -> bool {
    use x11rb::protocol::xproto::MapState;
    x11.conn
        .get_window_attributes(win)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn geometry(window: u32, x: i32, visible: bool, desktop: usize) -> TaskGeometry {
        TaskGeometry {
            window,
            area: Rect {
                x,
                y: 1,
                width: 10,
                height: 20,
            },
            visible,
            desktop,
        }
    }

    #[test]
    fn aggregate_prefers_visible_and_current_desktop_instances() {
        let live = HashSet::new();
        let areas = aggregate_task_geometry(
            [
                geometry(1, 10, false, 0),
                geometry(1, 20, true, 1),
                geometry(2, 30, true, 0),
                geometry(2, 40, true, 1),
            ],
            [],
            &live,
            1,
        );
        assert_eq!(areas.len(), 2);
        assert_eq!(areas[0].window, 1);
        assert_eq!(areas[0].area.x, 20);
        assert!(areas[0].visible);
        assert_eq!(areas[1].window, 2);
        assert_eq!(areas[1].area.x, 40);
    }

    #[test]
    fn aggregate_removals_never_override_live_or_duplicate_deletes() {
        let live = HashSet::new();
        let areas = aggregate_task_geometry([geometry(7, 50, true, 0)], [7, 9, 9], &live, 0);
        assert_eq!(areas.len(), 2);
        assert_eq!(areas[0].window, 7);
        assert!(areas[0].visible);
        assert_eq!(areas[1].window, 9);
        assert!(!areas[1].visible);

        // A live instance hidden on a non-current taskbar still suppresses the
        // removal delete for the same window.
        let live: HashSet<u32> = [7, 9].into_iter().collect();
        let areas = aggregate_task_geometry([], [7, 9], &live, 0);
        assert!(areas.is_empty());
    }
}
