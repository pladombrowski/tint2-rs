//! Task drag-and-drop state, ported from the task branches of
//! `tint2/src/mouse_actions.c::handle_mouse_move_event` and its
//! `task_drag`/`task_dragged` globals.
//!
//! C stores the dragged task pointer in the global `task_drag`, swaps the
//! area child order on the same taskbar or moves the task to another desktop
//! taskbar. The Rust model keeps the shared task order in
//! `TaskModel::tasks`; these helpers mutate it and regroup the runtime
//! taskbars. The application sends `_NET_WM_DESKTOP` and switches desktops.
//! `tint2/src/drag_and_drop.c` handles external Xdnd targets, not task drags.

use tint2_config::TaskbarSort;
use tint2_x11::ALL_DESKTOPS;
use x11rb::protocol::xproto::Window;

use super::taskbar::TaskbarRuntime;

/// C same-taskbar drag branch: a sorted taskbar is re-sorted, while `none`
/// swaps the dragged and hovered children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameTaskbarDrag {
    Sort,
    Swap,
}

pub fn same_taskbar_drag(sort: TaskbarSort) -> SameTaskbarDrag {
    if sort == TaskbarSort::NoSort {
        SameTaskbarDrag::Swap
    } else {
        SameTaskbarDrag::Sort
    }
}

/// One dragged task, captured at button press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskDrag {
    pub window: Window,
    pub panel: usize,
    pub desktop: usize,
}

/// App-side drag session: the task under the pressed button and whether a
/// movement already changed the taskbar order (C `task_dragged`).
#[derive(Clone, Copy, Debug, Default)]
pub struct DragSession {
    pub task: Option<TaskDrag>,
    pub dragged: bool,
    /// The drag was rejected or left the valid target; the release must not
    /// run the normal click action.
    pub cancelled: bool,
}

impl DragSession {
    /// C `task_drag = click_task(...)` at button press. Any previous drag is
    /// discarded, including its `task_dragged` flag.
    ///
    /// `panel`/`taskbar_desktop` identify the exact clicked instance, which
    /// matters for sticky windows with one task per desktop.
    pub fn begin(
        &mut self,
        runtime: &TaskbarRuntime,
        window: Window,
        panel: usize,
        taskbar_desktop: usize,
    ) -> bool {
        self.dragged = false;
        self.cancelled = false;
        let Some(task) = runtime.model.get_task(window) else {
            self.task = None;
            return false;
        };
        let instance = runtime
            .model
            .task_instance(window, panel, taskbar_desktop)
            .and_then(|id| runtime.model.tasks.get(id))
            .unwrap_or(task);
        self.task = Some(TaskDrag {
            window,
            panel: instance.monitor,
            desktop: instance.taskbar_desktop,
        });
        true
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// C same-taskbar branch with `taskbar_sort_order == none`: swap the dragged
/// and hovered task in the paint order. Returns whether anything changed.
pub fn swap_same_taskbar(
    runtime: &mut TaskbarRuntime,
    drag: &TaskDrag,
    target_window: Window,
) -> bool {
    if target_window == drag.window {
        return false;
    }
    let Some(source) = runtime
        .model
        .task_instance(drag.window, drag.panel, drag.desktop)
    else {
        return false;
    };
    let Some(target) = runtime
        .model
        .task_instance(target_window, drag.panel, drag.desktop)
    else {
        return false;
    };
    if !runtime.model.swap_task_instances(source, target) {
        return false;
    }
    runtime.regroup();
    true
}

/// Requests the application sends after a cross-taskbar drop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragRequests {
    /// `_NET_WM_DESKTOP` value for the dragged window.
    pub window_desktop: u32,
    /// Current desktop switch requested by `taskbar_hide_different_desktop`.
    pub switch_desktop: Option<usize>,
}

/// One target taskbar: panel index plus desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskDropTarget {
    pub panel: usize,
    pub desktop: usize,
}

/// C cross-taskbar drop tail: always move the window to the target desktop and
/// optionally switch the current desktop.
pub fn drag_requests(hide_different_desktop: bool, target_desktop: usize) -> DragRequests {
    DragRequests {
        window_desktop: target_desktop as u32,
        switch_desktop: hide_different_desktop.then_some(target_desktop),
    }
}

/// C different-taskbar branch, extended to cross-panel drops: remove the
/// dragged task from its taskbar and insert it on the target panel/desktop at
/// the first task slot (when the target taskbar is to the right/below) or at
/// the end.
///
/// Sticky tasks never move. Same panel+desktop is a no-op. The application
/// must reject cross-panel targets whose absolute monitor differs from the
/// dragged window's real monitor; the monitor visibility filter would hide
/// that assignment. Returns whether the model changed.
pub fn move_to_taskbar(
    runtime: &mut TaskbarRuntime,
    drag: &TaskDrag,
    target: TaskDropTarget,
    insert_front: bool,
) -> bool {
    if target.panel >= runtime.model.num_panels()
        || target.desktop >= runtime.model.num_desktops()
        || (target.panel == drag.panel && target.desktop == drag.desktop)
    {
        return false;
    }
    let Some(source) = runtime
        .model
        .task_instance(drag.window, drag.panel, drag.desktop)
    else {
        return false;
    };
    if runtime
        .model
        .tasks
        .get(source)
        .is_some_and(|task| task.desktop == ALL_DESKTOPS)
    {
        return false;
    }
    let index = if insert_front {
        0
    } else {
        runtime.taskbar(target.panel, target.desktop).len()
    };
    if !runtime
        .model
        .move_task_instance(source, target.panel, target.desktop, index)
    {
        return false;
    }
    runtime.regroup();
    true
}
