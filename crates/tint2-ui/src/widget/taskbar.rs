//! Taskbar state, visibility, sizing and sorting, ported from
//! `tint2/src/taskbar/taskbar.c`, `taskbarname.c` and the taskbar branches of
//! `panel.c`.
//!
//! The area tree stores geometry only; this module owns the per-desktop
//! taskbars, the task instances shown on them and the metadata sorting and
//! visibility need. Task 24's app model produces [`TaskSpec`] snapshots;
//! [`TaskbarState::sync_tasks`] turns them into stable [`TaskId`]s and task
//! areas so a model index change cannot alias a removed area.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use tint2_config::{
    Alignment as ConfigAlignment, Color, Config, MouseState, TaskState, TaskbarMode, TaskbarSort,
};
use tint2_core::geometry::Rect;
use tint2_core::strnatcmp::strnatcasecmp;
use tint2_render::{FontSpec, IconImage, TextMetrics};

use crate::area::{Alignment, AreaId, AreaTree, SizeMode};
use crate::kind::AreaKind;
use crate::layout::BorderWidths;

/// Stable widget-layer task id.
///
/// Unlike the app model's index-based id, this id is allocated once per
/// `(window, taskbar desktop)` instance and survives model regrouping, so a
/// task area can be reused when only the task list order changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskId(pub usize);

/// Metadata copied from the app task model for one task instance.
#[derive(Clone, Debug)]
pub struct TaskInfo {
    pub window: u32,
    pub title: String,
    pub application: String,
    /// `_NET_WM_DESKTOP`; sticky windows keep the app model's
    /// [`tint2_x11::ALL_DESKTOPS`] sentinel.
    pub desktop: u32,
    /// Absolute window monitor (C `get_window_monitor(task->win)`), which is
    /// what `taskbar_hide_different_monitor` compares with the panel monitor.
    pub monitor: usize,
    pub state: TaskState,
    /// C `Task::urgent_tick`; reset by `add_urgent` and advanced by the blink
    /// timer.
    pub urgent_tick: i32,
    pub rect: Rect,
    pub last_activation: Option<Instant>,
    /// Selected `_NET_WM_ICON`/`WM_HINTS` image at its native size, shared by
    /// the window's task instances.
    pub icon: Option<Arc<IconImage>>,
    /// Every `_NET_WM_ICON` size in property order (diagnostics/layout data).
    pub icon_sizes: Vec<(u32, u32)>,
    /// Mean color of the selected icon, computed once by the model.
    pub mean_color: Color,
}

impl PartialEq for TaskInfo {
    fn eq(&self, other: &Self) -> bool {
        self.window == other.window
            && self.title == other.title
            && self.application == other.application
            && self.desktop == other.desktop
            && self.monitor == other.monitor
            && self.state == other.state
            && self.urgent_tick == other.urgent_tick
            && self.rect == other.rect
            && self.last_activation == other.last_activation
            && match (&self.icon, &other.icon) {
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                (None, None) => true,
                _ => false,
            }
            && self.icon_sizes == other.icon_sizes
            && self.mean_color == other.mean_color
    }
}

impl Default for TaskInfo {
    fn default() -> Self {
        Self {
            window: 0,
            title: String::new(),
            application: String::new(),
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
}

/// One desktop taskbar and its state.
#[derive(Clone, Debug)]
pub struct TaskbarData {
    /// Container area, a direct child of the panel.
    pub area: AreaId,
    /// Fixed name area, the first child when `taskbar_name=1`.
    pub name_area: Option<AreaId>,
    pub desktop: usize,
    /// Task instances on this taskbar, in paint/sort order (name excluded).
    pub tasks: Vec<TaskId>,
    /// C `Taskbar::text_width`, set by `resize` for task rendering.
    pub text_width: i32,
    /// Background index for TASKBAR_NORMAL / TASKBAR_ACTIVE.
    pub background: [usize; 2],
    /// Background index for the name area in both states.
    pub name_background: [usize; 2],
    /// C `Area::on_screen` for the taskbar.
    pub on_screen: bool,
}

/// A task snapshot produced by the app model for one taskbar.
#[derive(Clone, Debug)]
pub struct TaskSpec {
    pub window: u32,
    pub title: String,
    pub application: String,
    pub desktop: u32,
    pub monitor: usize,
    pub state: TaskState,
    pub urgent_tick: i32,
    pub rect: Rect,
    pub last_activation: Option<Instant>,
    pub icon: Option<Arc<IconImage>>,
    pub icon_sizes: Vec<(u32, u32)>,
    pub mean_color: Color,
}

impl TaskSpec {
    fn into_info(self) -> TaskInfo {
        TaskInfo {
            window: self.window,
            title: self.title,
            application: self.application,
            desktop: self.desktop,
            monitor: self.monitor,
            state: self.state,
            urgent_tick: self.urgent_tick,
            rect: self.rect,
            last_activation: self.last_activation,
            icon: self.icon,
            icon_sizes: self.icon_sizes,
            mean_color: self.mean_color,
        }
    }
}

/// All taskbars of one panel.
#[derive(Clone, Debug)]
pub struct TaskbarState {
    pub taskbars: Vec<TaskbarData>,
    pub tasks: HashMap<TaskId, TaskInfo>,
    /// C `Area::on_screen` per task instance.
    pub visible: HashMap<TaskId, bool>,
    /// Task instance to its area, when the panel has one.
    pub task_areas: HashMap<TaskId, AreaId>,
    /// Windows removed since the last panel apply; their
    /// `_NET_WM_ICON_GEOMETRY` property must be deleted. The list accumulates
    /// across syncs and is cleared by `PanelRuntime::apply_taskbars`.
    pub removed_windows: Vec<u32>,
    pub mode: TaskbarMode,
    pub distribute_size: bool,
    pub sort: TaskbarSort,
    pub alignment: Alignment,
    pub scale: f64,
    pub horizontal: bool,
    pub current_desktop: usize,
    pub num_panels: usize,
    /// C `g_task.maximum_width` / `maximum_height` after the panel-level
    /// fallbacks.
    pub task_max_width: i32,
    pub task_max_height: i32,
    /// Desktop label per taskbar, index aligned with [`Self::taskbars`].
    pub name_texts: Vec<String>,
    /// Bold default or `taskbar_name_font`.
    pub name_font: tint2_render::FontSpec,
    /// Taskbar task padding, mirrored from the configured area so the pure
    /// sizing helpers do not need a tree.
    pub task_padding_xlr: i32,
    pub task_padding_y: i32,
    pub task_padding_x: i32,
    /// `task_text` / `task_icon` / `task_centered`.
    pub task_has_text: bool,
    pub task_has_icon: bool,
    pub task_centered: bool,
    /// `panel_config.mouse_effects` for task hover/pressed variants.
    pub mouse_effects: bool,
    /// C `g_task.icon_size1` / `text_posx` / `text_height`, computed once from
    /// the task template like `init_taskbar_panel`.
    pub task_icon_size: i32,
    /// C `g_task.text_posx` kept as `double` for text width arithmetic; the
    /// drawn x is its truncated `task_text_x`.
    pub task_text_posx: f64,
    pub task_text_x: i32,
    /// C `g_task.area.height`: the template area height used by
    /// `text_height` and the centered text y (taskbar cross size horizontally,
    /// task main-axis maximum vertically).
    pub task_text_area_height: i32,
    pub task_text_height: i32,
    /// C `g_task.background[state]` for task areas.
    pub task_background: [usize; TaskState::COUNT],
    /// Per-area rendering data, refreshed after every relayout.
    pub views: HashMap<AreaId, super::task::TaskView>,
    /// C logs the oversized task background radius warning once per panel.
    pub radius_warning_logged: bool,
    /// C g_task background border widths (normal state), used for text width.
    pub task_border_left: i32,
    pub task_border_right: i32,
    pub task_border_top: i32,
    pub task_border_bottom: i32,
    /// C `g_taskbar.background[TASKBAR_NORMAL]` border widths; task cross
    /// sizing always uses the normal taskbar background, never the active one.
    pub taskbar_border_left: i32,
    pub taskbar_border_right: i32,
    pub taskbar_border_top: i32,
    pub taskbar_border_bottom: i32,
    /// C task template cross-axis origin/size: the panel's *scaled* padding
    /// and borders, not the taskbar's unscaled final `initialize_positions`
    /// geometry.
    pub task_template_cross_offset: i32,
    pub task_template_cross_size: i32,
    /// `(window, taskbar desktop)` -> stable id.
    key_to_id: HashMap<(u32, usize), TaskId>,
    next_task_id: usize,
}

/// One live task-area geometry entry, with the taskbar desktop needed for the
/// global sticky preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskGeometry {
    pub window: u32,
    pub area: Rect,
    pub visible: bool,
    pub desktop: usize,
}

/// Visibility inputs, mirroring the taskbar globals C reads.
#[derive(Clone, Copy, Debug)]
pub struct VisibilityCtx {
    pub hide_if_empty: bool,
    pub hide_different_desktop: bool,
    pub always_show_sticky: bool,
    pub hide_inactive: bool,
    pub hide_different_monitor: bool,
    /// Absolute monitor of the panel (C `Panel::monitor`).
    pub panel_monitor: usize,
}

impl VisibilityCtx {
    /// Defaults used by the taskbar layout tests.
    ///
    /// `TaskbarState::current_desktop` and `TaskbarState::mode` are the single
    /// authority for those two values; the context only carries the toggle
    /// flags and the panel's absolute monitor.
    pub fn test() -> Self {
        Self {
            hide_if_empty: false,
            hide_different_desktop: false,
            always_show_sticky: false,
            hide_inactive: false,
            hide_different_monitor: false,
            panel_monitor: 0,
        }
    }
}

/// Per-task width result of [`distribute_sizes`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DistributeSizes {
    /// One base entry per task, in taskbar order. C adds slack to the taskbar
    /// container, not to individual task widths.
    pub widths: Vec<i32>,
    /// One final main-axis size per visible taskbar.
    pub taskbar_widths: Vec<i32>,
    /// Final alignment per visible taskbar; the center rule changes the first
    /// and last taskbar to Right/Left (Center when they are the same one).
    pub alignments: Vec<Alignment>,
    /// Space left after the task share, before alignment assignment.
    pub slack: i32,
}

/// C `panel.c::resize_panel` distribute-size arithmetic.
///
/// `taskbar_fixed` is the non-task part of each taskbar (padding, name,
/// spacing) and is subtracted from the available space; `total_size` is the
/// sum of the visible taskbar widths before distribution. `padding` is an
/// extra panel-level reserve. `max_task_size <= 0` means uncapped.
///
/// The returned task widths never include slack. `RIGHT` adds the whole slack
/// to the first visible taskbar container; `CENTER` adds the same `slack / 2`
/// to the first and last containers (an odd pixel stays unused), and a single
/// container receives both halves. `LEFT` leaves the slack unused.
pub fn distribute_sizes(
    taskbar_fixed: &[i32],
    task_counts: &[i32],
    total_size: i32,
    padding: i32,
    max_task_size: i32,
    alignment: Alignment,
) -> DistributeSizes {
    let mut remaining = total_size - padding;
    for fixed in taskbar_fixed {
        remaining -= fixed;
    }
    let count: i32 = task_counts.iter().copied().sum();
    let mut result = DistributeSizes {
        widths: Vec::new(),
        taskbar_widths: taskbar_fixed.to_vec(),
        alignments: vec![alignment; taskbar_fixed.len()],
        slack: 0,
    };
    if taskbar_fixed.is_empty() {
        return result;
    }
    if count <= 0 {
        // C expands the first visible taskbar by all remaining space.
        result.slack = remaining;
        result.taskbar_widths[0] += remaining;
        return result;
    }

    let mut task_size = remaining / count;
    // C only caps for taskbar alignment != LEFT.
    if alignment != Alignment::Left && max_task_size > 0 && task_size > max_task_size {
        task_size = max_task_size;
    }
    let slack = remaining - task_size * count;
    result.slack = slack;

    for (index, &tasks) in task_counts.iter().enumerate() {
        let tasks = tasks.max(0);
        result
            .widths
            .extend(std::iter::repeat_n(task_size, tasks as usize));
        if let Some(width) = result.taskbar_widths.get_mut(index) {
            *width += task_size * tasks;
        }
    }

    let last = taskbar_fixed.len() - 1;
    match alignment {
        Alignment::Left => {}
        Alignment::Right => {
            result.taskbar_widths[0] += slack;
        }
        Alignment::Center => {
            let half = slack / 2;
            result.taskbar_widths[0] += half;
            result.taskbar_widths[last] += half;
            if last == 0 {
                result.alignments[0] = Alignment::Center;
            } else {
                result.alignments[0] = Alignment::Right;
                result.alignments[last] = Alignment::Left;
            }
        }
    }
    result
}

/// Marks an area and every ancestor (taskbar, panel root) for relayout.
///
/// C marks `panel->area.resize_needed` whenever a task/taskbar visibility or
/// list change affects the distribute-size pass.
fn mark_relayout(tree: &mut AreaTree, area: AreaId) {
    let mut current = Some(area);
    while let Some(id) = current {
        let Some(area) = tree.get_mut(id) else {
            break;
        };
        area.resize_needed = true;
        area.redraw_needed = true;
        current = area.parent;
    }
}

/// Maps the config task alignment onto the layout engine's alignment.
pub fn map_alignment(alignment: ConfigAlignment) -> Alignment {
    match alignment {
        ConfigAlignment::Left => Alignment::Left,
        ConfigAlignment::Center => Alignment::Center,
        ConfigAlignment::Right => Alignment::Right,
    }
}

/// C `init_taskbar_panel`'s maximum task width/height after the monitor
/// fallbacks.
fn task_max_sizes(
    cfg: &Config,
    horizontal: bool,
    monitor_width: i32,
    monitor_height: i32,
) -> (i32, i32) {
    let maximum_width = if horizontal {
        if cfg.task.maximum_width > 0 {
            cfg.task.maximum_width
        } else {
            monitor_width
        }
    } else {
        monitor_width
    };
    let maximum_height = if horizontal {
        monitor_height
    } else if cfg.task.maximum_height > 0 {
        cfg.task.maximum_height
    } else {
        monitor_height
    };
    (maximum_width, maximum_height)
}

/// C `init_taskbar_panel`'s task template cross offset/size.
///
/// Both subtractions use the whole expression in `f64` and truncate once when
/// C assigns the `int` area geometry.
fn task_template_geometry(
    cfg: &Config,
    horizontal: bool,
    scale: f64,
    panel_cross_size: i32,
) -> (i32, i32) {
    let taskbar_background = cfg
        .backgrounds
        .get(cfg.taskbar.background[TaskState::Normal as usize])
        .map(BorderWidths::from_background)
        .unwrap_or_default();
    let panel_background = cfg
        .backgrounds
        .get(cfg.panel.background)
        .map(BorderWidths::from_background)
        .unwrap_or_default();
    let (panel_cross_borders, taskbar_cross_borders, panel_cross_padding) = if horizontal {
        (
            panel_background.top_bottom(),
            taskbar_background.top_bottom(),
            cfg.panel.padding_y,
        )
    } else {
        (
            panel_background.left_right(),
            taskbar_background.left_right(),
            cfg.panel.padding_y,
        )
    };
    let taskbar_cross = (f64::from(panel_cross_size)
        - f64::from(panel_cross_borders)
        - 2.0 * f64::from(panel_cross_padding) * scale) as i32;
    let taskbar_cross_padding = cfg.taskbar.padding_y;
    let cross_size = (f64::from(taskbar_cross)
        - f64::from(taskbar_cross_borders)
        - 2.0 * f64::from(taskbar_cross_padding) * scale) as i32;
    let cross_offset = (if horizontal {
        panel_background.top
    } else {
        panel_background.left
    }) + (f64::from(panel_cross_padding) * scale) as i32
        + (if horizontal {
            taskbar_background.top
        } else {
            taskbar_background.left
        })
        + (f64::from(taskbar_cross_padding) * scale) as i32;
    (cross_offset, cross_size)
}

/// C `init_taskbar_panel`'s real `g_task.icon_size1` for one panel.
///
/// The app uses this before reading `_NET_WM_ICON` so `best_icon` picks the
/// record C would render, including the vertical template-height truncation.
pub fn panel_task_icon_size(
    cfg: &Config,
    horizontal: bool,
    scale: f64,
    monitor_width: i32,
    monitor_height: i32,
    panel_cross_size: i32,
) -> i32 {
    let (maximum_width, maximum_height) =
        task_max_sizes(cfg, horizontal, monitor_width, monitor_height);
    let (_, template_cross) = task_template_geometry(cfg, horizontal, scale, panel_cross_size);
    let task_background = cfg
        .backgrounds
        .get(cfg.task.background[TaskState::Normal as usize])
        .map(BorderWidths::from_background)
        .unwrap_or_default();
    super::task::icon_size_from_parts(
        cfg.task.icon,
        maximum_width,
        maximum_height,
        scale,
        if horizontal {
            maximum_width
        } else {
            template_cross
        },
        if horizontal {
            template_cross
        } else {
            (f64::from(maximum_height) * scale) as i32
        },
        cfg.task.padding_y,
        task_background.left_right(),
        task_background.top_bottom(),
    )
}

/// Builds the taskbar state for one panel.
///
/// `areas` is index aligned with the desktop number and contains the taskbar
/// container plus its optional fixed name area.
#[allow(clippy::too_many_arguments)]
pub fn new_state(
    cfg: &Config,
    horizontal: bool,
    scale: f64,
    monitor_width: i32,
    monitor_height: i32,
    panel_cross_size: i32,
    current_desktop: usize,
    num_panels: usize,
    areas: &[(AreaId, Option<AreaId>)],
    names: &[String],
) -> TaskbarState {
    // C `init_taskbar_panel`.
    let (task_max_width, task_max_height) =
        task_max_sizes(cfg, horizontal, monitor_width, monitor_height);
    let task_background = cfg
        .backgrounds
        .get(cfg.task.background[TaskState::Normal as usize])
        .map(BorderWidths::from_background)
        .unwrap_or_default();
    let taskbar_background = cfg
        .backgrounds
        .get(cfg.taskbar.background[TaskState::Normal as usize])
        .map(BorderWidths::from_background)
        .unwrap_or_default();
    // C `init_taskbar_panel` builds the task template from the panel size and
    // *scaled* panel padding; the later unscaled `initialize_positions` pass
    // changes only the taskbar container, not the task template.
    let (task_template_cross_offset, task_template_cross_size) =
        task_template_geometry(cfg, horizontal, scale, panel_cross_size);
    let name_font = FontSpec::parse(
        cfg.taskbar
            .name
            .font
            .as_deref()
            .unwrap_or(&tint2_config::defaults::default_font_bold()),
    );
    let taskbars = areas
        .iter()
        .enumerate()
        .map(|(desktop, &(area, name_area))| TaskbarData {
            area,
            name_area,
            desktop,
            tasks: Vec::new(),
            text_width: 0,
            background: cfg.taskbar.background,
            name_background: cfg.taskbar.background_name,
            on_screen: false,
        })
        .collect();
    let mut state = TaskbarState {
        taskbars,
        tasks: HashMap::new(),
        visible: HashMap::new(),
        task_areas: HashMap::new(),
        removed_windows: Vec::new(),
        mode: cfg.taskbar.mode,
        distribute_size: cfg.taskbar.distribute_size,
        sort: cfg.taskbar.sort,
        alignment: map_alignment(cfg.taskbar.alignment),
        scale,
        horizontal,
        current_desktop,
        num_panels: num_panels.max(1),
        task_max_width,
        task_max_height,
        name_texts: names.to_vec(),
        name_font,
        task_padding_xlr: cfg.task.padding_xlr,
        task_padding_y: cfg.task.padding_y,
        task_padding_x: cfg.task.padding_x,
        task_has_text: cfg.task.text,
        task_has_icon: cfg.task.icon,
        task_centered: cfg.task.centered,
        mouse_effects: cfg.panel.mouse_effects,
        task_icon_size: 0,
        task_text_posx: 0.0,
        task_text_x: 0,
        task_text_area_height: 0,
        task_text_height: 0,
        task_background: cfg.task.background,
        views: HashMap::new(),
        radius_warning_logged: false,
        task_border_left: task_background.left,
        task_border_right: task_background.right,
        task_border_top: task_background.top,
        task_border_bottom: task_background.bottom,
        taskbar_border_left: taskbar_background.left,
        taskbar_border_right: taskbar_background.right,
        taskbar_border_top: taskbar_background.top,
        taskbar_border_bottom: taskbar_background.bottom,
        task_template_cross_offset,
        task_template_cross_size,
        key_to_id: HashMap::new(),
        next_task_id: 0,
    };
    state.task_icon_size = super::task::icon_size(&state);
    state.task_text_posx = super::task::text_posx(&state);
    state.task_text_x = state.task_text_posx as i32;
    state.task_text_area_height = if horizontal {
        state.task_template_cross_size
    } else {
        (f64::from(state.task_max_height) * state.scale) as i32
    };
    state.task_text_height = super::task::text_height(&state, state.task_text_area_height);
    state
}

impl TaskbarState {
    /// C `left_right_border_width` for the normal task background.
    pub fn task_border_left_right(&self) -> i32 {
        self.task_border_left + self.task_border_right
    }

    /// C `top_bottom_border_width` for the normal task background.
    pub fn task_border_top_bottom(&self) -> i32 {
        self.task_border_top + self.task_border_bottom
    }

    /// Minimal state used by the taskbar layout tests. Areas are placeholders;
    /// the visibility and sorting APIs only read `taskbars`, `tasks` and the
    /// scalar fields.
    pub fn test_with_desktops(desktops: usize, mode: TaskbarMode, current: usize) -> Self {
        let taskbars = (0..desktops)
            .map(|desktop| TaskbarData {
                area: 0,
                name_area: None,
                desktop,
                tasks: Vec::new(),
                text_width: 0,
                background: [0, 0],
                name_background: [0, 0],
                on_screen: false,
            })
            .collect();
        Self {
            taskbars,
            tasks: HashMap::new(),
            visible: HashMap::new(),
            task_areas: HashMap::new(),
            removed_windows: Vec::new(),
            mode,
            distribute_size: false,
            sort: TaskbarSort::NoSort,
            alignment: Alignment::Left,
            scale: 1.0,
            horizontal: true,
            current_desktop: current,
            num_panels: 1,
            task_max_width: 0,
            task_max_height: 0,
            name_texts: (0..desktops).map(|index| (index + 1).to_string()).collect(),
            name_font: FontSpec::parse(&tint2_config::defaults::default_font_bold()),
            task_padding_xlr: 0,
            task_padding_y: 0,
            task_padding_x: 0,
            task_has_text: true,
            task_has_icon: false,
            task_centered: false,
            mouse_effects: false,
            task_icon_size: 0,
            task_text_posx: 0.0,
            task_text_x: 0,
            task_text_area_height: 0,
            task_text_height: 0,
            task_background: [0; TaskState::COUNT],
            views: HashMap::new(),
            radius_warning_logged: false,
            task_border_left: 0,
            task_border_right: 0,
            task_border_top: 0,
            task_border_bottom: 0,
            taskbar_border_left: 0,
            taskbar_border_right: 0,
            taskbar_border_top: 0,
            taskbar_border_bottom: 0,
            task_template_cross_offset: 0,
            task_template_cross_size: 0,
            key_to_id: HashMap::new(),
            next_task_id: 0,
        }
    }

    /// Adds one test task instance to `desktop` and returns its id.
    pub fn add_test_task(&mut self, desktop: usize, info: TaskInfo) -> TaskId {
        let id = TaskId(self.next_task_id);
        self.next_task_id += 1;
        self.tasks.insert(id, info);
        if let Some(taskbar) = self.taskbars.get_mut(desktop) {
            taskbar.tasks.push(id);
        }
        id
    }

    /// Re-aligns the taskbar list with the panel's areas after
    /// `_NET_NUMBER_OF_DESKTOPS` changes. Surviving taskbars keep their task
    /// ids and areas; tasks on removed desktops are tombstoned.
    pub fn set_taskbar_areas(
        &mut self,
        cfg: &Config,
        pairs: &[(AreaId, Option<AreaId>)],
        tree: &mut AreaTree,
    ) -> bool {
        let mut changed = false;
        if pairs.len() > self.taskbars.len() {
            let old_len = self.taskbars.len();
            for (desktop, &(area, name_area)) in pairs.iter().enumerate().skip(old_len) {
                self.taskbars.push(TaskbarData {
                    area,
                    name_area,
                    desktop,
                    tasks: Vec::new(),
                    text_width: 0,
                    background: cfg.taskbar.background,
                    name_background: cfg.taskbar.background_name,
                    on_screen: false,
                });
                self.name_texts.push((desktop + 1).to_string());
                changed = true;
            }
        } else if pairs.len() < self.taskbars.len() {
            for taskbar in self.taskbars.drain(pairs.len()..) {
                let taskbar_area = taskbar.area;
                for id in taskbar.tasks {
                    if let Some(area) = self.task_areas.remove(&id)
                        && let Some(area) = tree.get_mut(area)
                    {
                        area.on_screen = false;
                    }
                    if let Some(info) = self.tasks.remove(&id) {
                        self.removed_windows.push(info.window);
                    }
                    self.visible.remove(&id);
                }
                mark_relayout(tree, taskbar_area);
            }
            self.name_texts.truncate(pairs.len());
            self.key_to_id
                .retain(|(_, desktop), _| *desktop < pairs.len());
            self.current_desktop = self.current_desktop.min(pairs.len().saturating_sub(1));
            changed = true;
        }
        for (desktop, &(area, name)) in pairs.iter().enumerate() {
            if let Some(taskbar) = self.taskbars.get_mut(desktop)
                && (taskbar.area != area || taskbar.name_area != name)
            {
                taskbar.area = area;
                taskbar.name_area = name;
                changed = true;
            }
        }
        changed
    }

    /// Updates the desktop labels, C `update_desktop_names`.
    pub fn set_names(&mut self, names: &[String]) -> bool {
        let mut changed = false;
        for index in 0..self.taskbars.len() {
            let name = names
                .get(index)
                .cloned()
                .unwrap_or_else(|| (index + 1).to_string());
            if self.name_texts.get(index) != Some(&name) {
                if let Some(slot) = self.name_texts.get_mut(index) {
                    *slot = name;
                } else {
                    self.name_texts.push(name);
                }
                changed = true;
            }
        }
        if self.name_texts.len() > self.taskbars.len() {
            self.name_texts.truncate(self.taskbars.len());
            changed = true;
        }
        changed
    }

    /// Synchronizes task instances and creates/updates/tombstones areas.
    ///
    /// `specs[desktop]` is the authoritative taskbar order (the app model's
    /// task order). Stable ids keep each instance's area alive while its
    /// window and desktop survive, so a reorder only rewrites the child list.
    pub fn sync_tasks(
        &mut self,
        tree: &mut AreaTree,
        cfg: &Config,
        specs: &[Vec<TaskSpec>],
    ) -> bool {
        let mut changed = false;
        let mut seen_keys: HashMap<(u32, usize), TaskId> = HashMap::new();

        for desktop in 0..self.taskbars.len() {
            let empty = Vec::new();
            let desktop_specs = specs.get(desktop).unwrap_or(&empty);
            let mut new_ids = Vec::with_capacity(desktop_specs.len());
            for spec in desktop_specs {
                let key = (spec.window, desktop);
                let id = if let Some(&id) = self.key_to_id.get(&key) {
                    id
                } else {
                    let id = TaskId(self.next_task_id);
                    self.next_task_id += 1;
                    self.key_to_id.insert(key, id);
                    changed = true;
                    id
                };
                seen_keys.insert(key, id);
                let info = spec.clone().into_info();
                if self.tasks.get(&id) != Some(&info) {
                    changed = true;
                }
                self.tasks.insert(id, info);
                new_ids.push(id);
            }

            let taskbar_area = self.taskbars[desktop].area;
            let old = self.taskbars[desktop].tasks.clone();
            let new_set: HashSet<TaskId> = new_ids.iter().copied().collect();
            // The app model owns the task order (C's area children). Following
            // `specs` here lets drag-and-drop and refreshes reorder surviving
            // tasks without changing their stable ids.
            let order = new_ids;

            let mut list_changed = false;
            // Remove deleted instances before creating replacements so their
            // tombstoned areas are available for bounded reuse.
            for id in old.iter().filter(|id| !new_set.contains(id)) {
                if let Some(info) = self.tasks.get(id) {
                    self.removed_windows.push(info.window);
                }
                if let Some(area) = self.task_areas.get(id).copied()
                    && let Some(area) = tree.get_mut(area)
                {
                    area.on_screen = false;
                    area.resize_needed = true;
                    area.redraw_needed = true;
                }
                self.tasks.remove(id);
                self.visible.remove(id);
                self.task_areas.remove(id);
                changed = true;
                list_changed = true;
            }

            let mut used_areas: HashSet<AreaId> = self.task_areas.values().copied().collect();
            for id in &order {
                if self.task_areas.contains_key(id) || tree.get(taskbar_area).is_none() {
                    continue;
                }
                let info = &self.tasks[id];
                let reusable = tree[taskbar_area].children.iter().copied().find(|&child| {
                    matches!(tree[child].kind, AreaKind::Task { .. })
                        && !used_areas.contains(&child)
                });
                let area_id = if let Some(area_id) = reusable {
                    if let Some(area) = tree.get_mut(area_id) {
                        super::task::reset_area(
                            area,
                            cfg,
                            desktop,
                            info.window,
                            &info.title,
                            self.scale,
                            self.horizontal,
                            self.task_template_cross_offset,
                            self.task_template_cross_size,
                        );
                    }
                    area_id
                } else {
                    let area = super::task::create_area(
                        cfg,
                        desktop,
                        info.window,
                        &info.title,
                        self.scale,
                        self.horizontal,
                        self.task_template_cross_offset,
                        self.task_template_cross_size,
                    );
                    tree.add_child(taskbar_area, area)
                };
                used_areas.insert(area_id);
                self.task_areas.insert(*id, area_id);
                changed = true;
                list_changed = true;
            }
            if old.len() != order.len() || old.iter().zip(&order).any(|(a, b)| a != b) {
                changed = true;
                list_changed = true;
            }
            if list_changed {
                mark_relayout(tree, taskbar_area);
            }
            self.taskbars[desktop].tasks = order;
        }

        self.key_to_id.retain(|key, _| seen_keys.contains_key(key));
        changed
    }

    /// C `update_taskbar_visibility` + per-task visibility from
    /// `set_task_state`. Returns true when a taskbar or task visibility
    /// changed.
    pub fn update_visibility(&mut self, ctx: &VisibilityCtx) -> bool {
        let mut changed = false;
        let mut next_visible = HashMap::with_capacity(self.tasks.len());
        for taskbar in &self.taskbars {
            for id in &taskbar.tasks {
                let info = self.tasks.get(id);
                let mut hide = false;
                if let Some(info) = info {
                    if info.desktop == tint2_x11::ALL_DESKTOPS
                        && self.current_desktop != taskbar.desktop
                    {
                        hide = !ctx.always_show_sticky;
                    }
                    if ctx.hide_inactive && info.state != TaskState::Active {
                        hide = true;
                    }
                    if info.monitor != ctx.panel_monitor
                        && (ctx.hide_different_monitor || self.num_panels > 1)
                    {
                        hide = true;
                    }
                }
                // C hides the whole taskbar for another desktop only through
                // the taskbar visibility rules; normal tasks never live on a
                // foreign taskbar. Sticky tasks are handled above.
                if ctx.hide_different_desktop && taskbar.desktop != self.current_desktop {
                    hide = true;
                }
                let visible = !hide;
                if self.visible.get(id) != Some(&visible) {
                    changed = true;
                }
                next_visible.insert(*id, visible);
            }
        }
        if self.visible != next_visible {
            changed = true;
        }
        self.visible = next_visible;

        for taskbar in &mut self.taskbars {
            let on_screen = if taskbar.desktop == self.current_desktop {
                true
            } else if self.mode == TaskbarMode::MultiDesktop {
                if ctx.hide_if_empty {
                    taskbar
                        .tasks
                        .iter()
                        .any(|id| self.visible.get(id).copied().unwrap_or(true))
                } else {
                    true
                }
            } else {
                false
            };
            if taskbar.on_screen != on_screen {
                taskbar.on_screen = on_screen;
                changed = true;
            }
        }
        changed
    }

    /// Copies the computed visibility and backgrounds into the area tree.
    ///
    /// Hidden tasks are tombstones: their areas stay allocated but are
    /// skipped by layout, so stale [`AreaId`]s never alias a reused slot.
    pub fn apply_visibility(&mut self, tree: &mut AreaTree) -> bool {
        let mut changed = false;
        let mut relayout = Vec::new();
        for taskbar in &self.taskbars {
            let Some(taskbar_area) = tree.get_mut(taskbar.area) else {
                continue;
            };
            let active = taskbar.desktop == self.current_desktop;
            let background = taskbar.background[usize::from(active)];
            let mut taskbar_changed = false;
            if taskbar_area.on_screen != taskbar.on_screen {
                taskbar_area.on_screen = taskbar.on_screen;
                taskbar_changed = true;
            }
            if taskbar_area.background != background {
                taskbar_area.background = background;
                taskbar_changed = true;
            }
            if taskbar_changed {
                taskbar_area.resize_needed = true;
                taskbar_area.redraw_needed = true;
                relayout.push(taskbar.area);
                changed = true;
            }
            if let Some(name_area) = taskbar.name_area
                && let Some(name) = tree.get_mut(name_area)
            {
                let name_background = taskbar.name_background[usize::from(active)];
                let mut name_changed = false;
                if name.on_screen != taskbar.on_screen {
                    name.on_screen = taskbar.on_screen;
                    name.resize_needed = true;
                    name_changed = true;
                }
                if name.background != name_background {
                    name.background = name_background;
                    name_changed = true;
                }
                if name_changed {
                    name.redraw_needed = true;
                    changed = true;
                }
            }
            for id in &taskbar.tasks {
                let Some(area_id) = self.task_areas.get(id).copied() else {
                    continue;
                };
                let visible = self.visible.get(id).copied().unwrap_or(true);
                let state = self.tasks.get(id).map_or(0, |info| info.state as usize);
                let background = self.task_background.get(state).copied().unwrap_or(0);
                if let Some(area) = tree.get_mut(area_id) {
                    let mut task_changed = false;
                    if area.on_screen != visible {
                        area.on_screen = visible;
                        area.resize_needed = true;
                        task_changed = true;
                        relayout.push(taskbar.area);
                    }
                    if area.background != background {
                        area.background = background;
                        task_changed = true;
                    }
                    if task_changed {
                        area.redraw_needed = true;
                        changed = true;
                    }
                }
            }
        }
        for area in relayout {
            mark_relayout(tree, area);
        }
        changed
    }

    /// True when `taskbar` has at least one visible non-name task.
    pub fn taskbar_is_empty(&self, taskbar: &TaskbarData) -> bool {
        !taskbar
            .tasks
            .iter()
            .any(|id| self.visible.get(id).copied().unwrap_or(true))
    }

    /// Windows of one taskbar in sorted paint order, skipping the name label
    /// and hidden instances.
    pub fn visible_window_order(&self, taskbar: &TaskbarData) -> Vec<u32> {
        taskbar
            .tasks
            .iter()
            .filter(|id| self.visible.get(*id).copied().unwrap_or(true))
            .filter_map(|id| self.tasks.get(id).map(|info| info.window))
            .collect()
    }

    /// Visible window order for every taskbar, indexed by desktop.
    pub fn visible_taskbar_orders(&self) -> Vec<Vec<u32>> {
        self.taskbars
            .iter()
            .map(|taskbar| self.visible_window_order(taskbar))
            .collect()
    }

    /// Rewrites each taskbar's child list to name first, then the sorted task
    /// order. Tombstoned hidden areas stay at the end.
    pub fn apply_order(&self, tree: &mut AreaTree) -> bool {
        let mut changed = false;
        for taskbar in &self.taskbars {
            let Some(area) = tree.get(taskbar.area) else {
                continue;
            };
            let old = area.children.clone();
            let mut children = Vec::with_capacity(old.len());
            let mut seen = HashSet::with_capacity(old.len());
            if let Some(name) = taskbar.name_area {
                children.push(name);
                seen.insert(name);
            }
            for id in &taskbar.tasks {
                if let Some(&area) = self.task_areas.get(id)
                    && seen.insert(area)
                {
                    children.push(area);
                }
            }
            for &child in &old {
                if seen.insert(child) {
                    children.push(child);
                }
            }
            if children != old
                && let Some(area) = tree.get_mut(taskbar.area)
            {
                area.children = children;
                area.resize_needed = true;
                area.redraw_needed = true;
                changed = true;
            }
        }
        if changed {
            for taskbar in &self.taskbars {
                mark_relayout(tree, taskbar.area);
            }
        }
        changed
    }
}

/// Free-function form of [`TaskbarState::update_visibility`], matching the
/// Task 25 plan's `update_visibility(&mut state, &ctx)` API.
pub fn update_visibility(state: &mut TaskbarState, ctx: &VisibilityCtx) -> bool {
    state.update_visibility(ctx)
}

/// C `contained_within`: `a`'s rectangle contains `b`'s.
fn contained_within(a: &Rect, b: &Rect) -> bool {
    a.x <= b.x && a.y <= b.y && a.x + a.width >= b.x + b.width && a.y + a.height >= b.y + b.height
}

/// C `compare_tasks` for one panel's state.
///
/// The taskbar name is not part of [`TaskbarData::tasks`]; it is structurally
/// first in the area child list, so it can never be moved by the sort.
pub fn compare_tasks(state: &TaskbarState, a: TaskId, b: TaskId) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    if a == b {
        return Ordering::Equal;
    }
    let info_a = state.tasks.get(&a);
    let info_b = state.tasks.get(&b);
    match state.sort {
        TaskbarSort::NoSort => Ordering::Equal,
        TaskbarSort::Center => {
            let (Some(info_a), Some(info_b)) = (info_a, info_b) else {
                return Ordering::Equal;
            };
            let ra = info_a.rect;
            let rb = info_b.rect;
            if ra == rb {
                return Ordering::Equal;
            }
            if contained_within(&ra, &rb) {
                return Ordering::Less;
            }
            if contained_within(&rb, &ra) {
                return Ordering::Greater;
            }
            let ax = ra.x + ra.width / 2;
            let bx = rb.x + rb.width / 2;
            let ay = ra.y + ra.height / 2;
            let by = rb.y + rb.height / 2;
            if state.horizontal {
                if ax != bx {
                    return ax.cmp(&bx);
                }
                ay.cmp(&by)
            } else {
                if ay != by {
                    return ay.cmp(&by);
                }
                ax.cmp(&bx)
            }
        }
        TaskbarSort::Title => {
            let title_a = info_a.map(|info| info.title.as_str()).unwrap_or("");
            let title_b = info_b.map(|info| info.title.as_str()).unwrap_or("");
            strnatcasecmp(title_a, title_b)
        }
        TaskbarSort::Application => {
            let app_a = info_a.map(|info| info.application.as_str()).unwrap_or("");
            let app_b = info_b.map(|info| info.application.as_str()).unwrap_or("");
            strnatcasecmp(app_a, app_b)
        }
        TaskbarSort::Lru => {
            let time_a = info_a.and_then(|info| info.last_activation);
            let time_b = info_b.and_then(|info| info.last_activation);
            time_a.cmp(&time_b)
        }
        TaskbarSort::Mrv => {
            let time_a = info_a.and_then(|info| info.last_activation);
            let time_b = info_b.and_then(|info| info.last_activation);
            time_b.cmp(&time_a)
        }
    }
}

/// C `taskbar_needs_sort`: true when an adjacent pair is out of order.
pub fn taskbar_needs_sort(state: &TaskbarState, taskbar: &TaskbarData) -> bool {
    if state.sort == TaskbarSort::NoSort {
        return false;
    }
    taskbar
        .tasks
        .windows(2)
        .any(|pair| compare_tasks(state, pair[0], pair[1]).is_gt())
}

/// C `sort_tasks` for one taskbar. Returns true when the order changed.
pub fn sort_taskbar(state: &mut TaskbarState, index: usize) -> bool {
    let Some(taskbar) = state.taskbars.get(index) else {
        return false;
    };
    if !taskbar_needs_sort(state, taskbar) {
        return false;
    }
    let mut tasks = taskbar.tasks.clone();
    tasks.sort_by(|a, b| compare_tasks(state, *a, *b));
    let changed = tasks != state.taskbars[index].tasks;
    state.taskbars[index].tasks = tasks;
    changed
}

/// Sorts every taskbar, returning true when any order changed.
pub fn sort_all(state: &mut TaskbarState) -> bool {
    let mut changed = false;
    for index in 0..state.taskbars.len() {
        changed |= sort_taskbar(state, index);
    }
    changed
}

/// Caches `rect` for every instance of `window` (C `sort_taskbar_for_win`
/// refreshes the shared coordinates first).
pub fn update_window_rect(state: &mut TaskbarState, window: u32, rect: Rect) -> bool {
    let mut changed = false;
    for info in state.tasks.values_mut() {
        if info.window == window && info.rect != rect {
            info.rect = rect;
            changed = true;
        }
    }
    changed
}

/// C `sort_taskbar_for_win`: refresh the cached geometry of every instance of
/// the window from the X server result and sort each taskbar showing it.
///
/// The UI layer cannot query X, so the freshly read rectangle is an explicit
/// argument; the app supplies `get_window_coordinates`/the model's cached
/// rectangle after `ConfigureNotify`.
pub fn sort_taskbar_for_win(state: &mut TaskbarState, window: u32, rect: Rect) -> bool {
    if state.sort == TaskbarSort::NoSort {
        return false;
    }
    update_window_rect(state, window, rect);
    let mut changed = false;
    for index in 0..state.taskbars.len() {
        if state.taskbars[index].tasks.iter().any(|id| {
            state
                .tasks
                .get(id)
                .is_some_and(|info| info.window == window)
        }) {
            changed |= sort_taskbar(state, index);
        }
    }
    changed
}

/// C `resize_taskbar`: distribute the taskbar main size among visible tasks.
pub(crate) fn resize(
    tree: &mut AreaTree,
    id: AreaId,
    ctx: &crate::layout::LayoutCtx<'_>,
) -> crate::layout::ResizeOutcome {
    use crate::layout::{ResizeOutcome, relayout_with_constraint_ctx};
    let Some(state) = ctx.taskbars else {
        return ResizeOutcome::Unhandled;
    };
    if !matches!(tree[id].kind, AreaKind::Taskbar { .. }) {
        return ResizeOutcome::Unhandled;
    }
    let maximum = if ctx.horizontal {
        state.task_max_width
    } else {
        (f64::from(state.task_max_height) * state.scale) as i32
    };

    let old_sizes: Vec<(AreaId, i32)> = tree
        .children(id)
        .filter(|&child| tree[child].size_mode == SizeMode::Dynamic)
        .map(|child| {
            let size = if ctx.horizontal {
                tree[child].width
            } else {
                tree[child].height
            };
            (child, size)
        })
        .collect();
    relayout_with_constraint_ctx(tree, id, maximum, ctx);
    let mut changed = false;
    for (child, old) in old_sizes {
        let new = if ctx.horizontal {
            tree[child].width
        } else {
            tree[child].height
        };
        if new != old {
            changed = true;
        }
    }

    if changed {
        ResizeOutcome::Changed
    } else {
        ResizeOutcome::Unchanged
    }
}

impl TaskbarState {
    /// Recomputes `Taskbar::text_width` after the final layout.
    pub fn refresh_text_widths(&mut self, tree: &AreaTree) {
        for taskbar in &mut self.taskbars {
            let Some(area) = tree.get(taskbar.area) else {
                continue;
            };
            let skip_name = area
                .children
                .first()
                .is_some_and(|&child| matches!(tree[child].kind, AreaKind::TaskbarName { .. }));
            let first = area
                .children
                .iter()
                .copied()
                .skip(usize::from(skip_name))
                .find(|&child| tree[child].on_screen);
            // C `resize_taskbar` subtracts the task's `text_posx`, which
            // already includes the icon width/spacing when icons are enabled,
            // and then `paddingxlr * scale` a second time.
            let text_pos = self.task_text_posx;
            // C starts the horizontal fallback at `g_task.maximum_width` and
            // replaces it only when a visible task exists, then subtracts the
            // text offset, right border and scaled padding in one `f64`
            // expression assigned to `int`.
            taskbar.text_width = if self.horizontal {
                let base = first.map_or(self.task_max_width, |child| tree[child].width);
                (f64::from(base)
                    - text_pos
                    - f64::from(self.task_border_right)
                    - f64::from(self.task_padding_xlr) * self.scale) as i32
            } else {
                // C evaluates the whole expression in double and truncates
                // once when assigning `text_width`.
                let text_width = f64::from(area.width)
                    - 2.0 * f64::from(area.padding_y) * self.scale
                    - text_pos
                    - f64::from(self.task_border_right)
                    - f64::from(self.task_padding_xlr) * self.scale;
                text_width as i32
            };
        }
    }

    /// Rebuilds every task view's measured text box and cached icon variants.
    ///
    /// Called by `PanelRuntime::relayout` after the final
    /// layout and [`Self::refresh_text_widths`]. Old views are reused so the
    /// mouse state survives metadata refreshes.
    pub fn refresh_views(&mut self, tree: &AreaTree, cfg: &Config, metrics: &TextMetrics) {
        if !self.radius_warning_logged {
            let limit = self.task_text_area_height / 2;
            if TaskState::ALL.iter().any(|state| {
                cfg.backgrounds
                    .get(cfg.task.background[*state as usize])
                    .is_some_and(|background| background.radius > limit)
            }) {
                tint2_core::tint2_log!(
                    "task background_id has a too large rounded value. Please fix your tint2rc"
                );
                self.radius_warning_logged = true;
            }
        }
        let mut old = std::mem::take(&mut self.views);
        let mut views = HashMap::with_capacity(old.len());
        // Hidden taskbars and tombstones cannot be hovered or drawn; their
        // views are rebuilt when they become visible again.
        for taskbar in &self.taskbars {
            if !taskbar.on_screen {
                continue;
            }
            let text_limit = taskbar.text_width;
            for id in &taskbar.tasks {
                let (Some(info), Some(&area_id)) = (self.tasks.get(id), self.task_areas.get(id))
                else {
                    continue;
                };
                let Some(area) = tree.get(area_id) else {
                    continue;
                };
                if !area.on_screen {
                    continue;
                }
                let mut view = old.remove(&area_id).unwrap_or_default();
                view.update(cfg, self, info, area, text_limit, metrics);
                views.insert(area_id, view);
            }
        }
        self.views = views;
    }

    /// Rendering view for one task area.
    pub fn view_for_area(&self, area: AreaId) -> Option<&super::task::TaskView> {
        self.views.get(&area)
    }

    /// Applies C `mouse_over(area, pressed)` to the task under the pointer.
    ///
    /// Only the target takes `Over` (`pressed = false`) or `Down`
    /// (`pressed = true`); every other task returns to `Normal`. When
    /// `mouse_effects` is off the state stays `Normal`, matching the effect
    /// flags C installs on task areas.
    pub fn set_task_mouse(&mut self, target: Option<AreaId>, pressed: bool) -> bool {
        let mut changed = false;
        for (area, view) in &mut self.views {
            let next = if Some(*area) == target {
                if !self.mouse_effects {
                    MouseState::Normal
                } else if pressed {
                    MouseState::Down
                } else {
                    MouseState::Over
                }
            } else {
                MouseState::Normal
            };
            if view.mouse_state != next {
                view.mouse_state = next;
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn desired_size(
        tree: &AreaTree,
        id: AreaId,
        ctx: &crate::layout::LayoutCtx<'_>,
    ) -> i32 {
        use crate::layout::container_compute_desired_size;
        let Some(state) = ctx.taskbars else {
            return tree[id].desired;
        };
        if state.mode == TaskbarMode::MultiDesktop && !state.distribute_size {
            let mut result = 0;
            for taskbar in &state.taskbars {
                if tree.get(taskbar.area).is_some() {
                    result = result.max(container_compute_desired_size(tree, taskbar.area, ctx));
                }
            }
            result
        } else {
            container_compute_desired_size(tree, id, ctx)
        }
    }

    /// C `resize_panel`'s taskbar propagation/distribute branch.
    ///
    /// Called after the panel constraint pass assigned every visible taskbar
    /// its share. Returns true when a taskbar main size changed and therefore
    /// needs its own resize pass.
    pub(crate) fn distribute_panel_size(
        &self,
        tree: &mut AreaTree,
        ctx: &crate::layout::LayoutCtx<'_>,
    ) -> bool {
        if self.mode != TaskbarMode::MultiDesktop {
            // C propagates the current taskbar size to the hidden ones.
            let Some(current) = self.taskbars.get(self.current_desktop) else {
                return false;
            };
            let Some(current_area) = tree.get(current.area) else {
                return false;
            };
            let size = if ctx.horizontal {
                current_area.width
            } else {
                current_area.height
            };
            let mut changed = false;
            for taskbar in &self.taskbars {
                let Some(area) = tree.get_mut(taskbar.area) else {
                    continue;
                };
                let old = if ctx.horizontal {
                    area.width
                } else {
                    area.height
                };
                if old == size {
                    continue;
                }
                if ctx.horizontal {
                    area.width = size;
                } else {
                    area.height = size;
                }
                area.resize_needed = true;
                changed = true;
            }
            return changed;
        }
        if !self.distribute_size {
            return false;
        }

        let visible: Vec<usize> = self
            .taskbars
            .iter()
            .enumerate()
            .filter(|(_, taskbar)| taskbar.on_screen && tree.get(taskbar.area).is_some())
            .map(|(index, _)| index)
            .collect();
        if visible.is_empty() {
            return false;
        }

        let scale = self.scale;
        let old_sizes: Vec<i32> = visible
            .iter()
            .map(|&index| {
                let area = &tree[self.taskbars[index].area];
                if ctx.horizontal {
                    area.width
                } else {
                    area.height
                }
            })
            .collect();
        let total: i32 = old_sizes.iter().sum();

        let mut fixed = Vec::with_capacity(visible.len());
        let mut task_counts = Vec::with_capacity(visible.len());
        for &index in &visible {
            let taskbar = &self.taskbars[index];
            let area = &tree[taskbar.area];
            // C computes `2 * paddingxlr * scale` and truncates once.
            let mut reserve = (2.0 * f64::from(area.padding_xlr) * scale) as i32;
            // C uses `paddingx` for horizontal and `paddingy` for vertical
            // spacing between visible taskbar children.
            let spacing = if ctx.horizontal {
                (f64::from(area.padding_x) * scale) as i32
            } else {
                (f64::from(area.padding_y) * scale) as i32
            };
            let mut first_child = true;
            let mut tasks = 0;
            for &child in &area.children {
                if !tree[child].on_screen {
                    continue;
                }
                if matches!(tree[child].kind, AreaKind::TaskbarName { .. }) {
                    reserve += if ctx.horizontal {
                        tree[child].width
                    } else {
                        tree[child].height
                    };
                } else {
                    if !first_child {
                        reserve += spacing;
                    }
                    tasks += 1;
                }
                first_child = false;
            }
            fixed.push(reserve);
            task_counts.push(tasks);
        }

        // One C-faithful implementation shared with the unit-tested helper.
        let maximum = if ctx.horizontal {
            self.task_max_width
        } else {
            self.task_max_height
        };
        let sizes = distribute_sizes(&fixed, &task_counts, total, 0, maximum, self.alignment);
        for (position, &index) in visible.iter().enumerate() {
            let area = &mut tree[self.taskbars[index].area];
            if ctx.horizontal {
                area.width = sizes.taskbar_widths[position];
            } else {
                area.height = sizes.taskbar_widths[position];
            }
            area.alignment = sizes.alignments[position];
        }

        let mut changed = false;
        for (&index, &old) in visible.iter().zip(&old_sizes) {
            let area = &mut tree[self.taskbars[index].area];
            let new = if ctx.horizontal {
                area.width
            } else {
                area.height
            };
            if new != old {
                area.resize_needed = true;
                changed = true;
            }
        }
        changed
    }

    /// Every tracked window, including instances on hidden taskbars.
    ///
    /// The application uses this to keep removal deletes from overriding a
    /// live instance that is merely hidden.
    pub fn live_windows(&self) -> HashSet<u32> {
        let mut result = HashSet::new();
        for taskbar in &self.taskbars {
            for id in &taskbar.tasks {
                if let Some(info) = self.tasks.get(id) {
                    result.insert(info.window);
                }
            }
        }
        result
    }

    /// Geometry of every task area for `_NET_WM_ICON_GEOMETRY`.
    ///
    /// Only tasks on a visible taskbar are emitted: C lays out visible
    /// taskbars only, so hidden desktops never publish an initial geometry.
    /// A task hidden by the task-level filters is emitted with `visible=false`
    /// so its stale property is deleted. Removed windows are emitted only when
    /// the same window has no live entry, so a delete can never override the
    /// geometry written for another (sticky) instance.
    pub fn task_area_geometry(&self, tree: &AreaTree) -> Vec<TaskGeometry> {
        let mut result = Vec::with_capacity(self.tasks.len() + self.removed_windows.len());
        let mut live_windows = HashSet::new();
        for taskbar in &self.taskbars {
            if !taskbar.on_screen {
                continue;
            }
            for id in &taskbar.tasks {
                let Some(info) = self.tasks.get(id) else {
                    continue;
                };
                let Some(&area_id) = self.task_areas.get(id) else {
                    continue;
                };
                let Some(area) = tree.get(area_id) else {
                    continue;
                };
                live_windows.insert(info.window);
                result.push(TaskGeometry {
                    window: info.window,
                    area: Rect {
                        x: area.x,
                        y: area.y,
                        width: area.width,
                        height: area.height,
                    },
                    visible: area.on_screen,
                    desktop: taskbar.desktop,
                });
            }
        }
        for &window in &self.removed_windows {
            if !live_windows.contains(&window) {
                result.push(TaskGeometry {
                    window,
                    area: Rect::default(),
                    visible: false,
                    desktop: usize::MAX,
                });
            }
        }
        result
    }
}
