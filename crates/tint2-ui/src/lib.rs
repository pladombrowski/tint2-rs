//! X11-free area tree and layout engine ported from tint2's `util/area.c`,
//! plus the per-panel runtime and static object rendering.
//!
//! Areas form a tree stored in an arena ([`area::AreaTree`]): integer ids name
//! nodes, so there are no reference cycles or `Rc<RefCell<..>>` locks. Layout
//! itself lives in [`layout`] and knows nothing about X11; border widths come
//! from the configured [`tint2_config::Background`] values carried by
//! [`layout::LayoutCtx`].
//!
//! [`panel`] assembles one panel from `panel_items` and owns its X11 window;
//! [`render`] paints the area tree into the panel pixmap.

pub mod area;
mod icon_blit;
pub mod kind;
pub mod layout;
pub mod panel;
pub mod render;
mod widget;

pub use layout::WidgetCtx;
pub use panel::{
    PanelError, PanelObjects, PanelRuntime, assemble_panel_area, layout_panel,
    layout_panel_with_launcher, layout_panel_with_systray, layout_panel_with_taskbars,
    panel_placement, panel_position, panel_scale, shrink_placement,
};
pub use widget::ButtonLayout;
pub use widget::ClockWidget;
pub use widget::task::TaskView;
pub use widget::taskbar::{
    DistributeSizes, TaskGeometry, TaskId, TaskInfo, TaskSpec, TaskbarData, TaskbarState,
    VisibilityCtx, compare_tasks, distribute_sizes, new_state as new_taskbar_state,
    panel_task_icon_size, sort_all, sort_all as sort_taskbars, sort_taskbar, sort_taskbar_for_win,
    taskbar_needs_sort, update_visibility, update_window_rect,
};
pub use widget::{BatteryView, BatteryWidget};
pub use widget::{ExecpLayout, ExecpView, ExecpWidget};
pub use widget::{LauncherGeometry, LauncherIcon, LauncherSpec, LauncherWidget, launcher_icon_at};
pub use widget::{SystrayGeometry, SystrayIconGeometry, SystrayWidget};
pub use widget::{
    TOOLTIP_WINDOW_NAME, TooltipGeometry, TooltipMetrics, TooltipStyle, TooltipWindow,
    tooltip_clamp, tooltip_geometry, tooltip_position,
};
