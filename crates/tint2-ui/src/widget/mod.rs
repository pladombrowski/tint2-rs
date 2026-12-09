//! Widget-specific resize/hit-test dispatch.
//!
//! Layout only knows [`crate::kind::AreaKind`]; the actual behavior lives in
//! one module per widget. Kinds whose task has not landed yet are no-ops and
//! log once, so enabling them early cannot panic.

mod battery;
mod button;
mod clock;
mod default_icon;
mod execp;
mod freespace;
mod launcher;
mod panel;
mod separator;
mod systray;
pub(crate) mod task;
pub(crate) mod taskbar;
pub(crate) mod taskbarname;
mod tooltip;

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use crate::area::{AreaId, AreaTree};
use crate::kind::AreaKind;
use crate::layout::{LayoutCtx, ResizeOutcome};

/// Dispatches a resize to the widget implementation for `id`.
///
/// Unhandled kinds are no-ops so enabling a widget before its task lands
/// cannot panic.
pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    let kind = tree[id].kind;
    match kind {
        AreaKind::Panel => panel::resize(tree, id, ctx),
        AreaKind::Button { .. } => button::resize(tree, id, ctx),
        AreaKind::Separator { .. } => separator::resize(tree, id, ctx),
        AreaKind::Freespace => freespace::resize(tree, id, ctx),
        AreaKind::Battery => battery::resize(tree, id, ctx),
        AreaKind::Clock => clock::resize(tree, id, ctx),
        AreaKind::Execp { .. } => execp::resize(tree, id, ctx),
        AreaKind::Launcher => launcher::resize(tree, id, ctx),
        AreaKind::LauncherIcon { .. } => launcher::resize_icon(tree, id, ctx),
        AreaKind::Taskbar { .. } => taskbar::resize(tree, id, ctx),
        AreaKind::TaskbarName { .. } => taskbarname::resize(tree, id, ctx),
        AreaKind::Task { .. } => task::resize(tree, id, ctx),
        AreaKind::Systray => systray::resize(tree, id, ctx),
        _ => {
            log_once(kind.name(), "resize");
            ResizeOutcome::Unhandled
        }
    }
}

/// The battery widget state shared with the panel runtime.
pub use battery::{BatteryView, BatteryWidget};
/// Widget layout data computed from the final area geometry.
pub use button::ButtonLayout;
/// Draws a button's text and icon; used by the panel renderer.
pub(crate) use button::draw as draw_button;
/// Draws one RGBA icon at area-local coordinates; shared by widgets.
pub(crate) use button::draw_icon;
/// Fractional-position variant used by the tooltip.
pub(crate) use button::draw_icon_at;
/// Computes the icon/text rectangles from the final button geometry.
pub(crate) use button::generate_layout as button_layout;
/// Computes the cross-axis icon size for a configured button.
pub(crate) use button::icon_size;
/// The clock widget state shared with the panel runtime.
pub use clock::ClockWidget;
/// Draws an executor's icon and text; used by the panel renderer.
pub(crate) use execp::draw as draw_execp;
/// The executor widget state shared with the panel runtime.
pub use execp::{ExecpLayout, ExecpView, ExecpWidget};
/// Launcher grid state, icon data and geometry shared with the panel runtime.
pub use launcher::{
    LauncherGeometry, LauncherIcon, LauncherSpec, LauncherWidget, icon_at as launcher_icon_at,
};
/// Draws a separator; used by the panel renderer.
pub(crate) use separator::draw as draw_separator;
/// The separator's main-axis length inside its area.
pub(crate) use separator::length as separator_length;
/// Tray geometry and icon placement shared with the panel runtime.
pub use systray::{SystrayGeometry, SystrayIconGeometry, SystrayWidget};
/// Taskbar grouping/visibility/sort state shared with the panel runtime.
pub use taskbar::TaskbarState;
/// Tooltip geometry, measurement and the override-redirect window.
pub use tooltip::{
    TooltipGeometry, TooltipMetrics, TooltipStyle, TooltipWindow,
    WINDOW_NAME as TOOLTIP_WINDOW_NAME, tooltip_clamp, tooltip_geometry, tooltip_position,
};

/// Returns the widget's preferred main-axis size, when it has one.
///
/// This is the same value the widget's resize placeholder uses, keeping
/// [`super::layout::compute_desired_size`] and the post-relayout size in sync.
pub(crate) fn desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> Option<i32> {
    let area = &tree[id];
    match area.kind {
        AreaKind::Panel => None,
        AreaKind::Button { .. } => Some(button::desired_size(tree, id, ctx)),
        AreaKind::Separator { .. } => Some(separator::desired_size(tree, id, ctx)),
        AreaKind::Freespace => Some(freespace::desired_size(tree, id, ctx)),
        AreaKind::Battery => Some(battery::desired_size(tree, id, ctx)),
        AreaKind::Clock => Some(clock::desired_size(tree, id, ctx)),
        AreaKind::Execp { .. } => Some(execp::desired_size(tree, id, ctx)),
        AreaKind::Launcher => Some(launcher::desired_size(tree, id, ctx)),
        AreaKind::LauncherIcon { .. } => Some(tree[id].width),
        AreaKind::Taskbar { .. } => Some(taskbar::TaskbarState::desired_size(tree, id, ctx)),
        AreaKind::TaskbarName { .. } => Some(taskbarname::desired_size(tree, id, ctx)),
        AreaKind::Task { .. } => Some(task::desired_size(tree, id, ctx)),
        AreaKind::Systray => Some(systray::desired_size(tree, id, ctx)),
        kind => {
            log_once(kind.name(), "desired size");
            None
        }
    }
}

/// Lets a widget override the default child layout for `id`.
pub(crate) fn on_change_layout(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) {
    match tree[id].kind {
        AreaKind::Launcher | AreaKind::LauncherIcon { .. } => {
            launcher::on_change_layout(tree, id, ctx);
        }
        AreaKind::Systray => systray::on_change_layout(tree, id, ctx),
        _ => {}
    }
}

/// Returns a widget-provided hit test, when the widget implements one.
///
/// `full_width` tells the widget whether C's `full_width_area_is_under_mouse`
/// variant is in effect.
pub(crate) fn is_under_mouse(
    tree: &AreaTree,
    id: AreaId,
    x: i32,
    y: i32,
    ctx: &LayoutCtx<'_>,
    full_width: bool,
) -> Option<bool> {
    match tree[id].kind {
        AreaKind::Battery => battery::is_under_mouse(tree, id, x, y, ctx, full_width),
        // C installs `full_width_area_is_under_mouse` on tasks, taskbar names
        // and the taskbar: only the panel main axis matters, so a point in the
        // panel cross padding still reaches the button/taskbar.
        AreaKind::Task { .. } | AreaKind::Taskbar { .. } | AreaKind::TaskbarName { .. } => {
            let area = &tree[id];
            if !area.on_screen {
                return Some(false);
            }
            Some(if ctx.horizontal {
                x >= area.x && x <= area.x + area.width
            } else {
                y >= area.y && y <= area.y + area.height
            })
        }
        _ => None,
    }
}

/// Task 11 fallback for a fixed area without widget measurement data: apply
/// [`crate::area::Area::desired`] on the main axis.
pub(crate) fn resize_to_desired(
    tree: &mut AreaTree,
    id: AreaId,
    ctx: &LayoutCtx<'_>,
) -> ResizeOutcome {
    let area = &mut tree[id];
    if area.size_mode != crate::area::SizeMode::Fixed {
        return ResizeOutcome::Unchanged;
    }
    let current = if ctx.horizontal {
        area.width
    } else {
        area.height
    };
    if current == area.desired {
        return ResizeOutcome::Unchanged;
    }
    if ctx.horizontal {
        area.width = area.desired;
    } else {
        area.height = area.desired;
    }
    ResizeOutcome::Changed
}

/// Logs once per widget kind and operation that has no implementation yet.
fn log_once(kind: &'static str, operation: &'static str) {
    static LOGGED: OnceLock<Mutex<HashSet<(&'static str, &'static str)>>> = OnceLock::new();
    let logged = LOGGED.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut logged) = logged.lock() else {
        return;
    };
    if logged.insert((kind, operation)) {
        tint2_core::tint2_log!("debug: {kind} {operation} is not implemented yet");
    }
}
