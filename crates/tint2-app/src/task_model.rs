//! EWMH task tracking and the per-window task model, ported from
//! `tint2/src/taskbar/task.c`, `taskbar.c::taskbar_refresh_tasklist`,
//! `util/window.c` and `main.c`'s task property handling.
//!
//! The model owns one shared description per tracked window and one `Task`
//! instance per desktop taskbar that shows it. Sticky (`ALL_DESKTOPS`) windows
//! therefore have several instances that share the same window, title, icon
//! and state but carry a distinct `taskbar_desktop`.
//!
//! [`TaskModel::refresh`] reconciles the model with `_NET_CLIENT_LIST`. Task
//! ids are indices into [`TaskModel::tasks`] and are only valid until the next
//! mutation: removal compacts the vector and rebuilds [`TaskModel::by_window`],
//! matching the plan's `TaskId(usize)` model without tombstones.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

pub use tint2_config::TaskState;
use tint2_core::color::Color;
use tint2_core::geometry::Rect;
use tint2_core::log::DEBUG_ICONS;
use tint2_core::tint2_log;
use tint2_render::{IconImage, MAX_ICON_PIXELS, MAX_ICON_SIDE};
pub use tint2_x11::ALL_DESKTOPS;
use tint2_x11::{
    Desktops, Monitor, X11, best_icon, get_active_window, get_window_application,
    get_window_coordinates, get_window_desktop, get_window_icons, get_window_title,
    monitor_for_rect, window_is_hidden, window_is_iconified, window_is_urgent,
};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, ImageFormat, ImageOrder,
    Window,
};

/// Compact index into [`TaskModel::tasks`].
///
/// Ids are valid until the next model mutation. Removing a window compacts
/// `tasks` and rebuilds [`TaskModel::by_window`] (and [`TaskModel::active`]),
/// so callers must re-resolve ids after a refresh/removal rather than storing
/// them across events. Task 25 rebuilds widget areas from the model after such
/// changes.
pub type TaskId = usize;

/// Task 30's thumbnail surface; the task model only needs to carry it.
pub type Thumbnail = IconImage;

/// One task button instance: normally one per window, several for a sticky
/// window (one on each desktop taskbar).
#[derive(Clone, Debug)]
pub struct Task {
    pub win: Window,
    pub title: String,
    /// `WM_CLASS` `res_class`, or `"Untitled"` when it is missing.
    pub application: String,
    /// `_NET_WM_DESKTOP`; [`ALL_DESKTOPS`] is preserved for sticky windows.
    pub desktop: u32,
    /// Taskbar instance index (0..desktop_count), even when `desktop` is
    /// [`ALL_DESKTOPS`].
    pub taskbar_desktop: usize,
    /// Panel index this window belongs to (C `Task::area.panel`).
    pub monitor: usize,
    /// Absolute window monitor (C `get_window_monitor(task->win)`). Taskbar
    /// visibility compares this with the panel's absolute monitor, not the
    /// panel index.
    pub window_monitor: usize,
    /// Explicit panel assignment from a cross-panel drag. While set, geometry
    /// updates keep the task on this panel and only a real change of the
    /// window's monitor (or removing/re-adding the task) clears it. C moves
    /// the taskbar area, not the window, so `window_monitor` stays truthful.
    pub panel_override: Option<usize>,
    pub state: TaskState,
    pub urgent_tick: i32,
    /// Last time this window became active. `None` until the first activation,
    /// matching C's zero-initialized `last_activation_time`; LRU/MRU sorting
    /// treats all never-activated tasks as equal.
    pub last_activation: Option<Instant>,
    /// The selected `_NET_WM_ICON` record or the `WM_HINTS` fallback, at its
    /// native size; the widget layer scales it. Sticky instances share the
    /// same allocation.
    pub icon: Option<Arc<IconImage>>,
    /// Every `_NET_WM_ICON` size in property order, for the icon picker.
    pub icon_sizes: Vec<(u32, u32)>,
    /// Mean color of the selected icon, or transparent when there is none.
    pub mean_color: Color,
    /// Cached window geometry for the center/MRU sort modes.
    pub cached_rect: Rect,
    pub thumbnail: Option<Thumbnail>,
}

/// The shared task list plus the saved order of each taskbar.
///
/// `order` is indexed by `panel * num_desktops + taskbar_desktop`, matching C
/// `taskbar_task_orderings`. It is a saved snapshot used once after a reload;
/// ordinary refreshes keep the current instance order and append new windows.
pub struct TaskModel {
    pub tasks: Vec<Task>,
    pub by_window: HashMap<Window, Vec<TaskId>>,
    pub order: Vec<Vec<Window>>,
    pub active: Option<TaskId>,
    pub desktops: Desktops,
    pub monitors: Vec<Monitor>,
    /// Absolute monitor index used by each panel, in panel order.
    pub panel_monitors: Vec<usize>,
    /// tint2's own panel windows, excluded from the task list.
    pub panel_windows: Vec<Window>,
    /// Fallback task icon size used to pick a `_NET_WM_ICON` record.
    pub icon_size: i32,
    /// Per-panel real `g_task.icon_size1`, used before the fallback so
    /// `best_icon` selects the record C renders.
    pub panel_icon_sizes: Vec<i32>,
    /// Read `_NET_WM_ICON`/`WM_HINTS` only when a task icon or content tint is
    /// configured.
    pub load_icons: bool,
    order_pending: bool,
}

impl TaskModel {
    /// Creates an empty model. `panel_monitors` may be empty for a headless
    /// test; a single panel on monitor 0 is used then.
    pub fn new(
        desktops: Desktops,
        monitors: Vec<Monitor>,
        panel_monitors: Vec<usize>,
        panel_windows: Vec<Window>,
        icon_size: i32,
    ) -> Self {
        let panel_monitors = if panel_monitors.is_empty() {
            vec![0]
        } else {
            panel_monitors
        };
        let order_len = panel_monitors.len().max(1) * desktops.count.max(1);
        Self {
            tasks: Vec::new(),
            by_window: HashMap::new(),
            order: vec![Vec::new(); order_len],
            active: None,
            desktops,
            monitors,
            panel_monitors,
            panel_windows,
            icon_size,
            panel_icon_sizes: Vec::new(),
            load_icons: true,
            order_pending: false,
        }
    }

    /// Installs per-panel real task icon sizes (C `g_task.icon_size1`).
    pub fn set_panel_icon_sizes(&mut self, sizes: Vec<i32>) {
        self.panel_icon_sizes = sizes;
    }

    /// Enables or disables icon property reads for task buttons.
    pub fn set_load_icons(&mut self, load: bool) {
        self.load_icons = load;
    }

    fn icon_size_for_panel(&self, panel: usize) -> i32 {
        self.panel_icon_sizes
            .get(panel)
            .copied()
            .unwrap_or(self.icon_size)
    }

    /// Number of distinct tracked windows (sticky instances counted once).
    pub fn task_count(&self) -> usize {
        self.by_window.len()
    }

    /// Number of task instances, including sticky duplicates.
    pub fn instance_count(&self) -> usize {
        self.tasks.len()
    }

    pub fn num_desktops(&self) -> usize {
        self.desktops.count.max(1)
    }

    pub fn num_panels(&self) -> usize {
        self.panel_monitors.len().max(1)
    }

    /// Absolute monitor used by panel `panel`, falling back to the panel index.
    pub fn absolute_monitor(&self, panel: usize) -> usize {
        self.panel_monitors.get(panel).copied().unwrap_or(panel)
    }

    /// C `get_task`: the first instance of `win`.
    pub fn get_task(&self, win: Window) -> Option<&Task> {
        self.by_window
            .get(&win)
            .and_then(|ids| ids.first())
            .and_then(|id| self.tasks.get(*id))
    }

    /// Plan-compatible name for [`Self::get_task`].
    pub fn get_window_task(&self, win: Window) -> Option<&Task> {
        self.get_task(win)
    }

    /// The first instance whose title is `title`, ignoring later duplicates.
    pub fn task_by_title(&self, title: &str) -> Option<&Task> {
        self.tasks.iter().find(|task| task.title == title)
    }

    /// Every sticky/normal instance with `title`.
    pub fn tasks_by_title(&self, title: &str) -> Vec<&Task> {
        self.tasks
            .iter()
            .filter(|task| task.title == title)
            .collect()
    }

    /// All instances of one window, in taskbar order.
    pub fn tasks_for_window(&self, win: Window) -> Vec<&Task> {
        self.by_window
            .get(&win)
            .map(|ids| ids.iter().filter_map(|id| self.tasks.get(*id)).collect())
            .unwrap_or_default()
    }

    /// Instance ids on one panel taskbar, in current task order.
    pub fn tasks_for_desktop(&self, panel: usize, desktop: usize) -> Vec<TaskId> {
        self.tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| task.monitor == panel && task.taskbar_desktop == desktop)
            .map(|(id, _)| id)
            .collect()
    }

    /// The panel index a window belongs to. C only consults the monitor when
    /// there is more than one panel, and falls back to panel 0 when the
    /// window's monitor has no configured panel.
    pub fn panel_for_rect(&self, rect: &Rect) -> usize {
        assign_panel_monitor(rect, &self.monitors, &self.panel_monitors)
    }
}

/// Pure `get_window_monitor` + panel mapping used by [`TaskModel::panel_for_rect`].
pub fn assign_panel_monitor(rect: &Rect, monitors: &[Monitor], panel_monitors: &[usize]) -> usize {
    if panel_monitors.len() <= 1 {
        return 0;
    }
    let absolute = monitor_for_rect(rect, monitors);
    panel_monitors
        .iter()
        .position(|monitor| *monitor == absolute)
        .unwrap_or(0)
}

impl TaskModel {
    /// C `taskbar_refresh_tasklist` + `reset_active_task`: remove windows that
    /// left `_NET_CLIENT_LIST`, add new ones in list/saved order and resolve
    /// the active window.
    ///
    /// An absent or unreadable `_NET_CLIENT_LIST` is not treated as an empty
    /// list: the existing tasks are preserved. Only a present empty property
    /// clears the model. Geometry and iconified/urgency state are refreshed by
    /// their own events (`ConfigureNotify`, `_NET_WM_STATE`, `WM_STATE`), not
    /// on every client-list refresh.
    pub fn refresh(&mut self, x11: &X11) -> bool {
        let client_list = match x11.get_property_u32_optional(
            x11.root,
            x11.atoms.net_client_list,
            AtomEnum::WINDOW.into(),
        ) {
            Ok(Some(windows)) => windows,
            Ok(None) => return false,
            Err(error) => {
                tint2_log!("task list: cannot read _NET_CLIENT_LIST: {error}");
                return false;
            }
        };

        let present: HashSet<Window> = client_list.iter().copied().collect();
        let stale: Vec<Window> = self
            .by_window
            .keys()
            .copied()
            .filter(|win| !present.contains(win) || !window_still_exists(x11, *win))
            .collect();
        let mut changed = false;
        for win in stale {
            changed |= self.remove_stale_window(x11, win);
        }

        let mut ordered = client_list;
        if self.order_pending {
            sort_windows_by_saved_order(&mut ordered, &self.order);
            self.order_pending = false;
        }
        for win in ordered {
            if !self.by_window.contains_key(&win) && self.add_task(x11, win) {
                changed = true;
            }
        }

        changed |= self.reset_active_task(x11);
        changed
    }

    /// Adds one window unless a filter rejects it or it is already tracked.
    ///
    /// C `add_task`: `window_is_hidden` filters skip-taskbar, DOCK/DESKTOP/
    /// TOOLBAR/MENU/SPLASH types, tint2's panels and transient children whose
    /// ancestor already has a task.
    pub fn add_task(&mut self, x11: &X11, win: Window) -> bool {
        if win == 0 || self.by_window.contains_key(&win) || !window_still_exists(x11, win) {
            return false;
        }

        if window_is_hidden(x11, win, &self.panel_windows, |window| {
            self.by_window.contains_key(&window)
        }) {
            return false;
        }

        // Provider properties may change as soon as the window manager maps
        // the client. Select property/structure events and flush *before*
        // reading desktop/title/class/icon/state so an early change is either
        // in the initial read or queued as an event on this same connection.
        subscribe_to_window(x11, win);
        let _ = x11.flush();

        let desktop = get_window_desktop(x11, win, &self.desktops);
        let rect = get_window_coordinates(x11, win).unwrap_or_default();
        let monitor = self.panel_for_rect(&rect);
        let window_monitor = monitor_for_rect(&rect, &self.monitors);
        let title = get_window_title(x11, win).unwrap_or_else(|| "Untitled".to_string());
        let application = get_window_application(x11, win);
        let (icon, icon_sizes, mean_color) =
            self.read_icon(x11, win, self.icon_size_for_panel(monitor));
        let state = self.state_for_window(x11, win, false);

        let taskbar_desktops: Vec<usize> = if desktop == ALL_DESKTOPS {
            (0..self.num_desktops()).collect()
        } else {
            vec![(desktop as usize).min(self.num_desktops().saturating_sub(1))]
        };
        for taskbar_desktop in taskbar_desktops {
            self.tasks.push(Task {
                win,
                title: title.clone(),
                application: application.clone(),
                desktop,
                taskbar_desktop,
                monitor,
                window_monitor,
                panel_override: None,
                state,
                urgent_tick: 0,
                last_activation: None,
                icon: icon.clone(),
                icon_sizes: icon_sizes.clone(),
                mean_color,
                cached_rect: rect,
                thumbnail: None,
            });
        }
        self.rebuild_ids();
        true
    }

    /// Removes one instance's whole window (C `remove_task` removes all
    /// instances) but keeps the live property subscription: a state change
    /// such as clearing skip-taskbar can re-add the window.
    pub fn remove_task(&mut self, x11: &X11, id: TaskId) -> bool {
        let Some(win) = self.tasks.get(id).map(|task| task.win) else {
            return false;
        };
        self.remove_window(x11, win)
    }

    /// Removes every instance of `win` but keeps `PropertyChange` selected
    /// while the window is still in `_NET_CLIENT_LIST`.
    ///
    /// This is the path used when a tracked window becomes skip-taskbar (or a
    /// desktop update moves it): clearing the state/property later must be
    /// able to re-add it without waiting for another client-list change.
    pub fn remove_window(&mut self, x11: &X11, win: Window) -> bool {
        if !self.by_window.contains_key(&win) {
            return false;
        }
        self.remove_window_inner(x11, win, false);
        true
    }

    /// Removes a window that left `_NET_CLIENT_LIST`; it is truly untracked,
    /// so its event selection is dropped when the window still exists.
    fn remove_stale_window(&mut self, x11: &X11, win: Window) -> bool {
        if !self.by_window.contains_key(&win) {
            return false;
        }
        self.remove_window_inner(x11, win, true);
        true
    }

    fn remove_window_inner(&mut self, x11: &X11, win: Window, unsubscribe: bool) {
        let active_win = self.active_window();
        self.by_window.remove(&win);
        self.tasks.retain(|task| task.win != win);
        if unsubscribe && window_still_exists(x11, win) {
            unsubscribe_from_window(x11, win);
        }
        self.rebuild_ids();
        if active_win == Some(win) {
            self.active = None;
        } else {
            self.reindex_active(active_win);
        }
    }

    /// Drops every task. Desktop-count changes rebuild the list immediately,
    /// so subscriptions stay selected until the windows are re-added or the
    /// client list/state events say otherwise.
    pub fn clear_tasks(&mut self, x11: &X11) {
        let windows: Vec<Window> = self.by_window.keys().copied().collect();
        for win in windows {
            self.remove_window_inner(x11, win, false);
        }
        self.tasks.clear();
        self.by_window.clear();
        self.active = None;
    }

    /// Updates `_NET_WM_VISIBLE_NAME`/`_NET_WM_NAME`/`WM_NAME` for every
    /// instance of `win`. Returns false when the title did not change.
    pub fn task_update_title(&mut self, x11: &X11, win: Window) -> bool {
        let Some(ids) = self.by_window.get(&win).cloned() else {
            return false;
        };
        let title = get_window_title(x11, win).unwrap_or_else(|| "Untitled".to_string());
        if ids
            .first()
            .and_then(|id| self.tasks.get(*id))
            .is_some_and(|task| task.title == title)
        {
            return false;
        }
        for id in ids {
            if let Some(task) = self.tasks.get_mut(id) {
                task.title = title.clone();
            }
        }
        true
    }

    /// Re-reads `_NET_WM_ICON` and the `WM_HINTS` icon for every instance of
    /// `win`. Returns false when the selected image and size list are unchanged.
    pub fn task_update_icon(&mut self, x11: &X11, win: Window) -> bool {
        let Some(ids) = self.by_window.get(&win).cloned() else {
            return false;
        };
        let panel = ids
            .first()
            .and_then(|id| self.tasks.get(*id))
            .map_or(0, |task| task.monitor);
        if DEBUG_ICONS.load(Ordering::Relaxed) {
            tint2_log!("Loading task icon for 0x{win:x}");
        }
        let (icon, icon_sizes, mean_color) =
            self.read_icon(x11, win, self.icon_size_for_panel(panel));
        if DEBUG_ICONS.load(Ordering::Relaxed) {
            match &icon {
                Some(icon) => tint2_log!(
                    "Found task icon for 0x{win:x}: {}x{}",
                    icon.width,
                    icon.height
                ),
                None => tint2_log!("Task icon for 0x{win:x} not found"),
            }
        }
        if ids
            .first()
            .and_then(|id| self.tasks.get(*id))
            .is_some_and(|task| {
                let same_icon = match (&task.icon, &icon) {
                    (Some(old), Some(new)) => Arc::ptr_eq(old, new),
                    (None, None) => true,
                    _ => false,
                };
                same_icon && task.icon_sizes == icon_sizes
            })
        {
            return false;
        }
        for id in ids {
            if let Some(task) = self.tasks.get_mut(id) {
                task.icon = icon.clone();
                task.icon_sizes = icon_sizes.clone();
                task.mean_color = mean_color;
            }
        }
        true
    }

    /// C `task_update_desktop`: remove and re-add the window so the number of
    /// taskbar instances follows its new `_NET_WM_DESKTOP`.
    pub fn task_update_desktop(&mut self, x11: &X11, win: Window) -> bool {
        let Some(task) = self.get_task(win) else {
            return false;
        };
        let desktop = get_window_desktop(x11, win, &self.desktops);
        if task.desktop == desktop {
            return false;
        }
        let was_active = self.active_window() == Some(win);
        self.remove_window_inner(x11, win, false);
        let _ = self.add_task(x11, win);
        if was_active {
            self.reset_active_task(x11);
        }
        true
    }

    /// C `set_task_state`: update every instance of the task's window.
    pub fn set_task_state(&mut self, id: TaskId, state: TaskState) {
        let Some(win) = self.tasks.get(id).map(|task| task.win) else {
            return;
        };
        let Some(ids) = self.by_window.get(&win).cloned() else {
            return;
        };
        if state == TaskState::Active {
            self.activate_task_ids(&ids, false);
            return;
        }
        for id in ids {
            if let Some(task) = self.tasks.get_mut(id) {
                task.state = state;
            }
        }
    }

    /// First task instance for `win` on one panel taskbar.
    pub fn task_instance(
        &self,
        win: Window,
        panel: usize,
        taskbar_desktop: usize,
    ) -> Option<TaskId> {
        self.by_window.get(&win).and_then(|ids| {
            ids.iter().copied().find(|id| {
                self.tasks.get(*id).is_some_and(|task| {
                    task.monitor == panel && task.taskbar_desktop == taskbar_desktop
                })
            })
        })
    }

    /// C drag-and-drop same-taskbar swap: exchange two task instances' places
    /// in the paint order. The active pointer follows its window.
    pub fn swap_task_instances(&mut self, left: TaskId, right: TaskId) -> bool {
        if left == right || left >= self.tasks.len() || right >= self.tasks.len() {
            return false;
        }
        let active_win = self.active_window();
        self.tasks.swap(left, right);
        self.rebuild_ids();
        self.reindex_active(active_win);
        true
    }

    /// C drag-and-drop cross-taskbar move: put instance `id` on
    /// `target_panel` / `target_taskbar_desktop` before task index `index`
    /// (0 = first task, past the end = append).
    ///
    /// A cross-panel move records `panel_override`; it never rewrites
    /// `window_monitor`, because C reparents the taskbar area without moving
    /// the window. The caller sends `_NET_WM_DESKTOP`; this only moves the
    /// shared model so the taskbar can redraw before the WM acknowledges it.
    pub fn move_task_instance(
        &mut self,
        id: TaskId,
        target_panel: usize,
        target_taskbar_desktop: usize,
        index: usize,
    ) -> bool {
        let Some(mut task) = self.tasks.get(id).cloned() else {
            return false;
        };
        if task.desktop == ALL_DESKTOPS {
            return false;
        }
        let active_win = self.active_window();
        self.tasks.remove(id);
        if task.monitor != target_panel {
            task.panel_override = Some(target_panel);
        }
        task.desktop = target_taskbar_desktop as u32;
        task.taskbar_desktop = target_taskbar_desktop;
        task.monitor = target_panel;
        let insert = self
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| {
                task.monitor == target_panel && task.taskbar_desktop == target_taskbar_desktop
            })
            .nth(index)
            .map(|(position, _)| position)
            .unwrap_or(self.tasks.len());
        self.tasks.insert(insert, task);
        self.rebuild_ids();
        self.reindex_active(active_win);
        true
    }
    /// Marks every instance Active. `force_timestamp` is used when the task is
    /// logically active but its previous state/timestamp is invalid (for
    /// example after a WM_STATE iconified notification).
    fn activate_task_ids(&mut self, ids: &[TaskId], force_timestamp: bool) {
        let now = Instant::now();
        for id in ids {
            if let Some(task) = self.tasks.get_mut(*id) {
                if force_timestamp || task.state != TaskState::Active {
                    task.last_activation = Some(now);
                }
                task.state = TaskState::Active;
            }
        }
    }

    fn has_valid_activation(&self, id: TaskId) -> bool {
        self.tasks
            .get(id)
            .is_some_and(|task| task.state == TaskState::Active && task.last_activation.is_some())
    }

    /// C `reset_active_task`: restore the old active task to its window state,
    /// then resolve `_NET_ACTIVE_WINDOW` (walking transient ancestors when the
    /// active window itself has no task) and mark it active.
    pub fn reset_active_task(&mut self, x11: &X11) -> bool {
        let previous_active = self.active;

        let mut active_win = get_active_window(x11);
        let mut visited = HashSet::new();
        while let Some(win) = active_win {
            if self.by_window.contains_key(&win) {
                break;
            }
            if !visited.insert(win) {
                active_win = None;
                break;
            }
            active_win = transient_parent(x11, win);
        }
        let new_active = active_win
            .and_then(|win| self.by_window.get(&win))
            .and_then(|ids| ids.first().copied());

        if let Some(first) = new_active {
            if previous_active == Some(first) && self.has_valid_activation(first) {
                // Already in the target state; do not churn last_activation or
                // schedule a redraw on every client-list refresh.
                return false;
            }
            if let Some(old) = previous_active.filter(|old| *old != first)
                && let Some(win) = self.tasks.get(old).map(|task| task.win)
            {
                let state = self.state_for_window(x11, win, false);
                self.set_task_state(old, state);
            }
            let ids = active_win
                .and_then(|win| self.by_window.get(&win).cloned())
                .unwrap_or_default();
            // Re-apply Active even when the active pointer is unchanged but a
            // WM_STATE notification downgraded the task to Iconified.
            self.activate_task_ids(&ids, true);
            self.active = Some(first);
            return true;
        }

        if let Some(old) = previous_active
            && let Some(win) = self.tasks.get(old).map(|task| task.win)
        {
            let state = self.state_for_window(x11, win, false);
            self.set_task_state(old, state);
            self.active = None;
            return true;
        }
        false
    }

    /// Plan-compatible short name for [`Self::reset_active_task`].
    pub fn reset_active(&mut self, x11: &X11) -> bool {
        self.reset_active_task(x11)
    }

    /// Re-reads urgency/iconified state for one window, preserving Active.
    /// Used for `_NET_WM_STATE` and `WM_HINTS` notifications, where C does not
    /// downgrade a focused window.
    pub fn task_update_state(&mut self, x11: &X11, win: Window) -> bool {
        let Some(ids) = self.by_window.get(&win).cloned() else {
            return false;
        };
        let active = self.active_window() == Some(win);
        let state = self.state_for_window(x11, win, active);
        self.set_window_state_ids(&ids, state)
    }

    /// C `WM_STATE` handler: an iconified window becomes `TaskState::Iconified`
    /// even when it is the active window; otherwise the active flag wins and
    /// the activation timestamp is refreshed through the same helper as
    /// `reset_active_task`.
    pub fn task_update_wm_state(&mut self, x11: &X11, win: Window) -> bool {
        let Some(ids) = self.by_window.get(&win).cloned() else {
            return false;
        };
        if window_is_iconified(x11, win) {
            return self.set_window_state_ids(&ids, TaskState::Iconified);
        }
        if self.active_window() == Some(win) {
            let first = ids[0];
            if self.has_valid_activation(first) {
                return false;
            }
            self.activate_task_ids(&ids, true);
            return true;
        }
        self.set_window_state_ids(&ids, TaskState::Normal)
    }

    fn set_window_state_ids(&mut self, ids: &[TaskId], state: TaskState) -> bool {
        if ids
            .first()
            .and_then(|id| self.tasks.get(*id))
            .is_some_and(|task| task.state == state)
        {
            return false;
        }
        for id in ids {
            if let Some(task) = self.tasks.get_mut(*id) {
                task.state = state;
            }
        }
        true
    }

    pub fn active_window(&self) -> Option<Window> {
        self.active
            .and_then(|id| self.tasks.get(id))
            .map(|task| task.win)
    }

    fn state_for_window(&self, x11: &X11, win: Window, active: bool) -> TaskState {
        if active {
            TaskState::Active
        } else if window_is_urgent(x11, win) || window_hints_urgent(x11, win) {
            TaskState::Urgent
        } else if window_is_iconified(x11, win) {
            TaskState::Iconified
        } else {
            TaskState::Normal
        }
    }

    /// Applies a fresh window rectangle to every instance of `win`.
    ///
    /// A cross-panel drag's `panel_override` keeps the taskbar on the drop
    /// target across ConfigureNotify events while the window's real monitor is
    /// unchanged. A genuine monitor change clears the override and resumes
    /// normal monitor-based panel assignment. Activation never clears it;
    /// removal/re-add (desktop or client-list changes) starts without it.
    pub fn apply_window_geometry(&mut self, win: Window, rect: Rect) -> bool {
        let Some(ids) = self.by_window.get(&win).cloned() else {
            return false;
        };
        let default_panel = self.panel_for_rect(&rect);
        let window_monitor = monitor_for_rect(&rect, &self.monitors);
        let previous_monitor = ids
            .first()
            .and_then(|id| self.tasks.get(*id))
            .map(|task| task.window_monitor);
        let monitor_changed = previous_monitor.is_some_and(|monitor| monitor != window_monitor);
        let override_panel = if monitor_changed {
            None
        } else {
            ids.iter()
                .find_map(|id| self.tasks.get(*id).and_then(|task| task.panel_override))
        };
        let panel = override_panel.unwrap_or(default_panel);
        let mut changed = false;
        for id in ids {
            if let Some(task) = self.tasks.get_mut(id) {
                if monitor_changed {
                    task.panel_override = None;
                }
                if task.cached_rect != rect {
                    task.cached_rect = rect;
                    changed = true;
                }
                if task.monitor != panel {
                    task.monitor = panel;
                    changed = true;
                }
                if task.window_monitor != window_monitor {
                    task.window_monitor = window_monitor;
                    changed = true;
                }
            }
        }
        changed
    }

    /// Re-reads the window rectangle and panel assignment after
    /// `ConfigureNotify`, and recomputes the viewport desktop when needed.
    /// Returns true when geometry, monitor or desktop placement changed.
    pub fn task_update_geometry(&mut self, x11: &X11, win: Window) -> bool {
        let Some(rect) = get_window_coordinates(x11, win) else {
            return false;
        };
        let mut changed = self.apply_window_geometry(win, rect);
        if self.desktops.viewports.is_some() {
            let desktop = get_window_desktop(x11, win, &self.desktops);
            if self
                .get_task(win)
                .is_some_and(|task| task.desktop != desktop)
            {
                changed |= self.task_update_desktop(x11, win);
            }
        }
        changed
    }

    /// Replaces the saved per-taskbar order and lets the next refresh apply it
    /// once. Ordinary refreshes keep the current order and append new windows.
    pub fn restore_order(&mut self, order: Vec<Vec<Window>>) {
        self.order = order;
        self.order_pending = true;
    }

    fn read_icon(
        &self,
        x11: &X11,
        win: Window,
        icon_size: i32,
    ) -> (Option<Arc<IconImage>>, Vec<(u32, u32)>, Color) {
        if !self.load_icons {
            return (None, Vec::new(), Color::default());
        }
        let records = get_window_icons(x11, win);
        let mut sizes: Vec<(u32, u32)> = records
            .iter()
            .map(|record| (record.width, record.height))
            .collect();
        let requested = u32::try_from(icon_size.max(0)).unwrap_or(u32::MAX);
        if let Some(record) = best_icon(&records, requested)
            && let Some(image) = IconImage::from_argb(&record.pixels, record.width, record.height)
        {
            let mean_color = image.mean_color();
            return (Some(Arc::new(image)), sizes, mean_color);
        }

        if let Some(image) = read_wm_hints_icon(x11, win) {
            sizes = vec![(
                u32::try_from(image.width).unwrap_or(0),
                u32::try_from(image.height).unwrap_or(0),
            )];
            let mean_color = image.mean_color();
            return (Some(Arc::new(image)), sizes, mean_color);
        }
        (None, sizes, Color::default())
    }

    fn rebuild_ids(&mut self) {
        self.by_window.clear();
        for (id, task) in self.tasks.iter().enumerate() {
            self.by_window.entry(task.win).or_default().push(id);
        }
    }

    fn reindex_active(&mut self, active_win: Option<Window>) {
        self.active = active_win.and_then(|win| {
            self.by_window
                .get(&win)
                .and_then(|ids| ids.first().copied())
        });
    }
}

fn sort_windows_by_saved_order(windows: &mut [Window], order: &[Vec<Window>]) {
    let original: HashMap<Window, usize> = windows
        .iter()
        .enumerate()
        .map(|(index, win)| (*win, index))
        .collect();
    windows.sort_by(|left, right| {
        for taskbar_order in order {
            let left_pos = taskbar_order.iter().position(|win| win == left);
            let right_pos = taskbar_order.iter().position(|win| win == right);
            if let (Some(left_pos), Some(right_pos)) = (left_pos, right_pos) {
                if left_pos != right_pos {
                    return left_pos.cmp(&right_pos);
                }
                break;
            }
        }
        // C compare_windows falls back to the original list indices.
        original
            .get(left)
            .unwrap_or(&0)
            .cmp(original.get(right).unwrap_or(&0))
    });
}

fn subscribe_to_window(x11: &X11, win: Window) {
    let mask = EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY;
    if let Err(error) = x11
        .conn
        .change_window_attributes(win, &ChangeWindowAttributesAux::new().event_mask(mask))
    {
        tint2_log!("task list: cannot select events on 0x{win:x}: {error}");
    }
}

fn unsubscribe_from_window(x11: &X11, win: Window) {
    let _ = x11.conn.change_window_attributes(
        win,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
    );
}

fn window_still_exists(x11: &X11, win: Window) -> bool {
    x11.conn
        .get_window_attributes(win)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .is_some()
}

/// `XGetTransientForHint`: exactly one `WINDOW` value.
fn transient_parent(x11: &X11, win: Window) -> Option<Window> {
    if win == 0 {
        return None;
    }
    x11.get_property_u32(win, x11.atoms.wm_transient_for, AtomEnum::WINDOW.into())
        .ok()
        .and_then(|values| match values.as_slice() {
            [parent] if *parent != 0 => Some(*parent),
            _ => None,
        })
}

/// `XWMHints.flags & XUrgencyHint`, C's other urgency source.
pub fn window_hints_urgent(x11: &X11, win: Window) -> bool {
    x11.get_property_u32(win, x11.atoms.wm_hints, AtomEnum::NONE.into())
        .ok()
        .and_then(|values| values.first().copied())
        .is_some_and(|flags| flags & (1 << 8) != 0)
}

#[derive(Clone, Copy)]
struct PixmapFormat {
    bits_per_pixel: u8,
    scanline_pad: u8,
}

fn pixmap_format(x11: &X11, depth: u8) -> Option<PixmapFormat> {
    x11.conn
        .setup()
        .pixmap_formats
        .iter()
        .find(|format| format.depth == depth)
        .map(|format| PixmapFormat {
            bits_per_pixel: format.bits_per_pixel,
            scanline_pad: format.scanline_pad,
        })
}

/// Reads `WM_HINTS.icon_pixmap` and converts it to RGBA8.
///
/// Only the common cases tint2 meets are decoded: 1-bit bitmaps and
/// TrueColor 24/32-bit pixmaps whose depth matches the root visual. When
/// `IconMaskHint` is present the 1-bit `icon_mask` is applied as alpha, like
/// C `imlib_create_image_from_drawable(icon_mask, ...)`. Anything else is
/// ignored and the task falls back to the built-in default icon.
fn read_wm_hints_icon(x11: &X11, win: Window) -> Option<IconImage> {
    let hints = x11
        .get_property_u32(win, x11.atoms.wm_hints, AtomEnum::NONE.into())
        .ok()?;
    if hints.len() < 9 || hints[0] & (1 << 2) == 0 || hints[3] == 0 {
        return None;
    }
    let pixmap = hints[3];
    let geometry = x11.conn.get_geometry(pixmap).ok()?.reply().ok()?;
    let width = u32::from(geometry.width);
    let height = u32::from(geometry.height);
    if width == 0 || height == 0 {
        return None;
    }
    // WM_HINTS comes from an untrusted client; bound the pixmap before the
    // server streams its pixels back.
    if width > MAX_ICON_SIDE as u32
        || height > MAX_ICON_SIDE as u32
        || u64::from(width) * u64::from(height) > MAX_ICON_PIXELS
    {
        return None;
    }
    let image = x11
        .conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            pixmap,
            0,
            0,
            geometry.width,
            geometry.height,
            !0,
        )
        .ok()?
        .reply()
        .ok()?;
    let format = pixmap_format(x11, geometry.depth)?;
    let bytes_per_line = scanline_bytes(width, format)?;
    if image.data.len() < bytes_per_line.checked_mul(height as usize)? {
        return None;
    }
    let mut decoded = if geometry.depth == 1 {
        decode_bitmap(&image.data, width, height, bytes_per_line)?
    } else {
        if geometry.depth != x11.default_visual.depth || x11.default_visual.class != 4 {
            return None;
        }
        decode_truecolor(
            &image.data,
            width,
            height,
            bytes_per_line,
            format.bits_per_pixel,
            x11.conn.setup().image_byte_order,
            (
                x11.default_visual.red_mask,
                x11.default_visual.green_mask,
                x11.default_visual.blue_mask,
            ),
        )?
    };
    if hints[0] & (1 << 5) != 0 && hints[7] != 0 {
        apply_icon_mask(x11, hints[7], &mut decoded);
    }
    Some(decoded)
}

/// Applies a 1-bit `WM_HINTS.icon_mask` as alpha.
fn apply_icon_mask(x11: &X11, mask: u32, image: &mut IconImage) {
    let Some(mask_image) = read_mask_bitmap(x11, mask, image.width, image.height) else {
        return;
    };
    for (pixel, mask_alpha) in image.pixels.chunks_exact_mut(4).zip(
        mask_image
            .pixels
            .chunks_exact(4)
            .map(|mask_pixel| mask_pixel[3]),
    ) {
        let alpha = (u32::from(pixel[3]) * u32::from(mask_alpha) + 127) / 255;
        pixel[3] = alpha as u8;
    }
}

fn read_mask_bitmap(x11: &X11, mask: u32, width: i32, height: i32) -> Option<IconImage> {
    let geometry = x11.conn.get_geometry(mask).ok()?.reply().ok()?;
    let mask_width = u32::from(geometry.width);
    let mask_height = u32::from(geometry.height);
    if geometry.depth != 1
        || mask_width != u32::try_from(width).ok()?
        || mask_height != u32::try_from(height).ok()?
    {
        return None;
    }
    let format = pixmap_format(x11, 1)?;
    let stride = scanline_bytes(mask_width, format)?;
    let data = x11
        .conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            mask,
            0,
            0,
            geometry.width,
            geometry.height,
            !0,
        )
        .ok()?
        .reply()
        .ok()?
        .data;
    if data.len() < stride.checked_mul(mask_height as usize)? {
        return None;
    }
    decode_bitmap(&data, mask_width, mask_height, stride)
}

fn scanline_bytes(width: u32, format: PixmapFormat) -> Option<usize> {
    let bits = u64::from(width) * u64::from(format.bits_per_pixel);
    let pad = u64::from(format.scanline_pad.max(1));
    let padded = bits.checked_add(pad - 1)? / pad * pad;
    usize::try_from(padded / 8).ok()
}

fn decode_bitmap(data: &[u8], width: u32, height: u32, stride: usize) -> Option<IconImage> {
    let mut pixels = Vec::with_capacity(
        (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?,
    );
    for y in 0..height as usize {
        let row = data.get(y.checked_mul(stride)?..)?;
        for x in 0..width as usize {
            let byte = *row.get(x / 8)?;
            // X GetImage ZPixmap depth-1 rows are leftmost-pixel-in-LSB.
            let set = byte >> (x % 8) & 1 != 0;
            pixels.extend_from_slice(&[255, 255, 255, if set { 255 } else { 0 }]);
        }
    }
    Some(IconImage {
        width: i32::try_from(width).ok()?,
        height: i32::try_from(height).ok()?,
        pixels,
    })
}

fn decode_truecolor(
    data: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    bits_per_pixel: u8,
    byte_order: ImageOrder,
    masks: (u32, u32, u32),
) -> Option<IconImage> {
    let bytes_per_pixel = usize::from(bits_per_pixel / 8);
    if bytes_per_pixel < 3 {
        return None;
    }
    let mut pixels = Vec::with_capacity(
        (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?,
    );
    for y in 0..height as usize {
        let row = data.get(y.checked_mul(stride)?..)?;
        for x in 0..width as usize {
            let start = x.checked_mul(bytes_per_pixel)?;
            let pixel_bytes = row.get(start..start + bytes_per_pixel)?;
            let value = if byte_order == ImageOrder::LSB_FIRST {
                match bytes_per_pixel {
                    3 => {
                        u32::from(pixel_bytes[0])
                            | (u32::from(pixel_bytes[1]) << 8)
                            | (u32::from(pixel_bytes[2]) << 16)
                    }
                    _ => u32::from_le_bytes([
                        pixel_bytes[0],
                        pixel_bytes[1],
                        pixel_bytes[2],
                        pixel_bytes[3],
                    ]),
                }
            } else {
                match bytes_per_pixel {
                    3 => {
                        (u32::from(pixel_bytes[0]) << 16)
                            | (u32::from(pixel_bytes[1]) << 8)
                            | u32::from(pixel_bytes[2])
                    }
                    _ => u32::from_be_bytes([
                        pixel_bytes[0],
                        pixel_bytes[1],
                        pixel_bytes[2],
                        pixel_bytes[3],
                    ]),
                }
            };
            pixels.extend_from_slice(&[
                channel(value, masks.0),
                channel(value, masks.1),
                channel(value, masks.2),
                255,
            ]);
        }
    }
    Some(IconImage {
        width: i32::try_from(width).ok()?,
        height: i32::try_from(height).ok()?,
        pixels,
    })
}

fn channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = mask.count_ones();
    let raw = (value & mask) >> shift;
    if bits >= 8 {
        (raw >> (bits - 8)) as u8
    } else {
        ((raw * 255) / ((1 << bits) - 1)) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_rows_put_the_leftmost_pixel_in_the_lsb() {
        // One 8x8 bitmap: only (0,0) is set, so byte 0 is 0b0000_0001.
        // Four bytes per padded row, eight rows.
        let mut data = [0u8; 32];
        data[0] = 0b0000_0001;
        let image = decode_bitmap(&data, 8, 8, 4).expect("8x8 bitmap");
        assert_eq!((image.width, image.height), (8, 8));
        assert_eq!(image.pixel(0, 0).3, 255, "leftmost pixel must be opaque");
        assert_eq!(image.pixel(7, 0).3, 0, "rightmost pixel must be clear");
        // The second row is empty; the asymmetric first row proves LSB order.
        assert_eq!(image.pixel(0, 1).3, 0);
    }

    #[test]
    fn panel_icon_sizes_override_the_model_fallback() {
        let desktops = Desktops {
            count: 1,
            current: 0,
            names: vec!["1".to_owned()],
            viewports: None,
        };
        let mut model = TaskModel::new(desktops, Vec::new(), vec![0, 1], Vec::new(), 42);
        assert_eq!(model.icon_size_for_panel(0), 42);
        model.set_panel_icon_sizes(vec![32, 48]);
        assert_eq!(model.icon_size_for_panel(0), 32);
        assert_eq!(model.icon_size_for_panel(1), 48);
        assert_eq!(model.icon_size_for_panel(2), 42);
        model.set_load_icons(false);
        assert!(!model.load_icons);
    }
}
