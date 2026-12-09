//! Layout passes ported from tint2 `util/area.c`.
//!
//! The C engine reads two globals: `panel_horizontal` and each area's
//! `Background`. [`LayoutCtx`] replaces both, so the layout is pure data and
//! testable without X11. Layout order is preserved exactly:
//! `initialize_positions` fills the cross axis, `relayout_fixed` resizes
//! children bottom-up, then `relayout_dynamic` resizes top-down and places
//! visible children by alignment.
//!
//! The layout engine intentionally lives in one file for Task 11: the passes
//! share [`LayoutCtx`] and staying close to `area.c` keeps the port auditable.
//! If widget measurement in Task 15 makes this file substantially larger, hit
//! testing is the natural piece to move to a dedicated `hit.rs`; it depends on
//! the passes only through [`LayoutCtx`].

use tint2_config::{Background, BorderSides, ButtonConfig, SeparatorConfig};
use tint2_core::geometry::border_width;
use tint2_core::tint2_log;
use tint2_render::TextMetrics;

use crate::area::{Alignment, Area, AreaId, AreaTree, SizeMode};
use crate::kind::AreaKind;
use crate::widget;
use crate::widget::taskbar::TaskbarState;
use crate::widget::{BatteryWidget, ClockWidget, ExecpWidget, LauncherWidget, SystrayWidget};

/// Configured border widths of one area, split per side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BorderWidths {
    pub left: i32,
    pub right: i32,
    pub top: i32,
    pub bottom: i32,
}

impl BorderWidths {
    /// Mirrors C `left_right_border_width`.
    pub const fn left_right(self) -> i32 {
        self.left + self.right
    }

    /// Mirrors C `top_bottom_border_width`.
    pub const fn top_bottom(self) -> i32 {
        self.top + self.bottom
    }

    /// Applies C `bg_border_width` side by side.
    pub fn from_background(bg: &Background) -> Self {
        let width = bg.border_width;
        BorderWidths {
            left: border_width(bg.border_mask, width, BorderSides::LEFT),
            right: border_width(bg.border_mask, width, BorderSides::RIGHT),
            top: border_width(bg.border_mask, width, BorderSides::TOP),
            bottom: border_width(bg.border_mask, width, BorderSides::BOTTOM),
        }
    }
}

/// Result of dispatching an area resize to its widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeOutcome {
    /// The widget has no resize implementation for this kind (yet).
    Unhandled,
    /// The widget handled the resize without changing the main-axis size.
    Unchanged,
    /// The widget handled the resize and changed the main-axis size.
    Changed,
}

/// Extra data widget measurement needs, mirroring C's panel globals.
///
/// `panel_width`/`panel_height` are the panel root area size (C
/// `panel->area.width/height`), which button text measurement uses instead of
/// the child area size. `metrics` owns the reusable Pango context; passing it
/// through the layout context keeps [`LayoutCtx`] copyable and the layout
/// passes X11-free.
#[derive(Clone, Copy)]
pub struct WidgetCtx<'a> {
    pub scale: f64,
    pub panel_width: i32,
    pub panel_height: i32,
    pub panel_shrink: bool,
    pub buttons: &'a [ButtonConfig],
    pub separators: &'a [SeparatorConfig],
    pub metrics: &'a TextMetrics,
}

/// Everything the layout passes need that C keeps in globals.
///
/// `horizontal` is C's `panel_horizontal`. `backgrounds` is indexed by
/// [`Area::background`]; an empty slice means "no configured backgrounds" and
/// therefore zero borders, which keeps unit tests X11-free. `widgets` is
/// absent in the geometry-only tests and present in the panel runtime.
#[derive(Clone, Copy)]
pub struct LayoutCtx<'a> {
    pub horizontal: bool,
    pub backgrounds: &'a [Background],
    pub widgets: Option<&'a WidgetCtx<'a>>,
    /// Clock state for the panel's single clock area, when configured.
    ///
    /// Kept out of [`WidgetCtx`] so geometry-only tests keep constructing that
    /// struct without clock data; constructors below default it to `None`.
    pub clock: Option<&'a ClockWidget>,
    /// Per-panel executor frontends, matched to `AreaKind::Execp { index }` by
    /// their area id.
    pub execps: &'a [ExecpWidget],
    /// The panel's battery widget, when a `B` area exists.
    pub battery: Option<&'a BatteryWidget>,
    /// The panel's launcher widget, when an `L` area exists.
    pub launcher: Option<&'a LauncherWidget>,
    /// Taskbar grouping/visibility/sort state, when the panel has a `T` area.
    pub taskbars: Option<&'a TaskbarState>,
    /// Systray layout state, when the panel has an `S` area.
    pub systray: Option<&'a SystrayWidget>,
    /// Unscaled `panel_padding` vertical value.
    ///
    /// C's systray cross-axis start uses the panel padding scaled by the panel
    /// scale, while the layout engine puts the unscaled value into `area.y`/
    /// `area.x`. The systray widget adds the difference back.
    pub panel_padding_y: i32,
}

impl<'a> LayoutCtx<'a> {
    /// Context with no configured backgrounds (all border widths are zero).
    pub const fn new(horizontal: bool) -> Self {
        LayoutCtx {
            horizontal,
            backgrounds: &[],
            widgets: None,
            clock: None,
            execps: &[],
            battery: None,
            launcher: None,
            taskbars: None,
            systray: None,
            panel_padding_y: 0,
        }
    }

    /// Context using the parsed background list for border widths.
    pub const fn with_backgrounds(horizontal: bool, backgrounds: &'a [Background]) -> Self {
        LayoutCtx {
            horizontal,
            backgrounds,
            widgets: None,
            clock: None,
            execps: &[],
            battery: None,
            launcher: None,
            taskbars: None,
            systray: None,
            panel_padding_y: 0,
        }
    }

    /// Context with configured backgrounds and widget measurement data.
    pub const fn with_widgets(
        horizontal: bool,
        backgrounds: &'a [Background],
        widgets: &'a WidgetCtx<'a>,
    ) -> Self {
        LayoutCtx {
            horizontal,
            backgrounds,
            widgets: Some(widgets),
            clock: None,
            execps: &[],
            battery: None,
            launcher: None,
            taskbars: None,
            systray: None,
            panel_padding_y: 0,
        }
    }

    /// Adds the panel clock state used by the clock widget dispatcher.
    pub const fn with_clock(mut self, clock: Option<&'a ClockWidget>) -> Self {
        self.clock = clock;
        self
    }

    /// Adds the panel executor frontends used by the execp dispatcher.
    pub const fn with_execps(mut self, execps: &'a [ExecpWidget]) -> Self {
        self.execps = execps;
        self
    }

    /// Adds the panel battery widget used by the battery dispatcher.
    pub const fn with_battery(mut self, battery: Option<&'a BatteryWidget>) -> Self {
        self.battery = battery;
        self
    }

    /// Adds the panel launcher widget used by the launcher dispatcher.
    pub const fn with_launcher(mut self, launcher: Option<&'a LauncherWidget>) -> Self {
        self.launcher = launcher;
        self
    }

    /// Adds the panel taskbar state used by taskbar/task dispatchers.
    pub const fn with_taskbars(mut self, taskbars: Option<&'a TaskbarState>) -> Self {
        self.taskbars = taskbars;
        self
    }

    /// Adds the panel systray layout state used by the systray dispatcher.
    pub const fn with_systray(mut self, systray: Option<&'a SystrayWidget>) -> Self {
        self.systray = systray;
        self
    }

    /// Adds the unscaled panel cross padding used by the systray start.
    pub const fn with_panel_padding_y(mut self, panel_padding_y: i32) -> Self {
        self.panel_padding_y = panel_padding_y;
        self
    }

    /// Border widths of `area`, looked up by its background index.
    pub fn border_widths(&self, area: &Area) -> BorderWidths {
        self.backgrounds
            .get(area.background)
            .map_or(BorderWidths::default(), BorderWidths::from_background)
    }

    /// Dispatches to the widget resize callback for `id`.
    ///
    /// [`ResizeOutcome::Unhandled`] means the kind has no implementation yet;
    /// layout may then fall back to [`Area::desired`].
    pub fn resize_widget(&self, tree: &mut AreaTree, id: AreaId) -> ResizeOutcome {
        widget::resize(tree, id, self)
    }

    /// Dispatches the widget's custom layout override, when enabled.
    pub fn notify_change_layout(&self, tree: &mut AreaTree, id: AreaId) {
        if tree[id].on_change_layout {
            widget::on_change_layout(tree, id, self);
        }
    }
}

/// Fills cross-axis geometry for the whole subtree, starting at `offset`.
///
/// Called once before the first relayout so children already have a full
/// cross-axis extent when their main-axis size is computed.
pub fn initialize_positions(tree: &mut AreaTree, root: AreaId, horizontal: bool) {
    let ctx = LayoutCtx::new(horizontal);
    initialize_positions_with_ctx(tree, root, &ctx);
}

/// [`initialize_positions`] with explicit border widths.
pub fn initialize_positions_with_ctx(tree: &mut AreaTree, root: AreaId, ctx: &LayoutCtx<'_>) {
    initialize_positions_at(tree, root, 0, ctx);
}

fn initialize_positions_at(tree: &mut AreaTree, id: AreaId, offset: i32, ctx: &LayoutCtx<'_>) {
    let borders = ctx.border_widths(&tree[id]);
    let padding_y = tree[id].padding_y;
    let count = tree[id].children.len();
    for index in 0..count {
        let child = tree[id].children[index];
        // C calls `initialize_positions` only once, before task instances are
        // added by `add_task`; task cross geometry therefore keeps the scaled
        // values from `init_taskbar_panel`/`resize_task` instead of being
        // overwritten with unscaled padding on every relayout.
        if matches!(tree[child].kind, AreaKind::Task { .. }) {
            continue;
        }
        if ctx.horizontal {
            let old_y = tree[child].y;
            let old_height = tree[child].height;
            tree[child].y = offset + borders.top + padding_y;
            tree[child].height = tree[id].height - 2 * padding_y - borders.top_bottom();
            // C notifies the override before recursing. Compare after the
            // callback so geometry it changes is compared against the old box.
            ctx.notify_change_layout(tree, child);
            if tree[child].y != old_y || tree[child].height != old_height {
                tree[child].redraw_needed = true;
                // Task 15 widget measurements depend on the cross size, so a
                // fixed child must rerun its resize. C's dynamic pass already
                // handles dynamic children.
                if tree[child].size_mode == SizeMode::Fixed {
                    tree[child].resize_needed = true;
                }
            }
            let child_offset = tree[child].y;
            initialize_positions_at(tree, child, child_offset, ctx);
        } else {
            // C uses `paddingy` on the cross axis in both orientations.
            let old_x = tree[child].x;
            let old_width = tree[child].width;
            tree[child].x = offset + borders.left + padding_y;
            tree[child].width = tree[id].width - 2 * padding_y - borders.left_right();
            // C notifies the override before recursing. Compare after the
            // callback so geometry it changes is compared against the old box.
            ctx.notify_change_layout(tree, child);
            if tree[child].x != old_x || tree[child].width != old_width {
                tree[child].redraw_needed = true;
                // Task 15 widget measurements depend on the cross size, so a
                // fixed child must rerun its resize. C's dynamic pass already
                // handles dynamic children.
                if tree[child].size_mode == SizeMode::Fixed {
                    tree[child].resize_needed = true;
                }
            }
            let child_offset = tree[child].x;
            initialize_positions_at(tree, child, child_offset, ctx);
        }
    }
}

/// Resizes fixed areas bottom-up before the dynamic pass.
pub fn relayout_fixed(tree: &mut AreaTree, id: AreaId, ctx: &mut LayoutCtx<'_>) {
    if !tree[id].on_screen {
        return;
    }

    // Children are resized before the parent.
    let count = tree[id].children.len();
    for index in 0..count {
        let child = tree[id].children[index];
        relayout_fixed(tree, child, ctx);
    }

    tree[id].changed = false;
    if tree[id].resize_needed && tree[id].size_mode == SizeMode::Fixed {
        tree[id].resize_needed = false;
        let changed = match ctx.resize_widget(tree, id) {
            ResizeOutcome::Changed => true,
            ResizeOutcome::Unchanged => false,
            // C relies on the widget resize callback. Until every widget lands,
            // an unhandled fixed area takes its `desired` size.
            ResizeOutcome::Unhandled => apply_desired_main_size(tree, id, ctx.horizontal),
        };
        if changed {
            if let Some(parent) = tree[id].parent {
                tree[parent].resize_needed = true;
            }
            tree[id].changed = true;
        }
    }
}

fn apply_desired_main_size(tree: &mut AreaTree, id: AreaId, horizontal: bool) -> bool {
    let desired = tree[id].desired;
    let current = if horizontal {
        tree[id].width
    } else {
        tree[id].height
    };
    if current == desired {
        return false;
    }
    if horizontal {
        tree[id].width = desired;
    } else {
        tree[id].height = desired;
    }
    true
}

/// Resizes dynamic areas top-down and places their visible children.
pub fn relayout_dynamic(tree: &mut AreaTree, id: AreaId, level: usize, ctx: &mut LayoutCtx<'_>) {
    if !tree[id].on_screen {
        return;
    }

    // The area is resized before its children.
    if tree[id].resize_needed && tree[id].size_mode == SizeMode::Dynamic {
        tree[id].resize_needed = false;
        if ctx.resize_widget(tree, id) == ResizeOutcome::Changed {
            tree[id].changed = true;
        }
        // A resized container propagates the need to its dynamic children.
        let count = tree[id].children.len();
        for index in 0..count {
            let child = tree[id].children[index];
            if tree[child].size_mode == SizeMode::Dynamic && !tree[child].children.is_empty() {
                tree[child].resize_needed = true;
            }
        }
    }

    let count = tree[id].children.len();
    if count > 0 {
        match tree[id].alignment {
            Alignment::Left => place_left(tree, id, count, level, ctx),
            Alignment::Right => place_right(tree, id, count, level, ctx),
            Alignment::Center => place_center(tree, id, count, level, ctx),
        }
    }

    if tree[id].changed {
        tree[id].redraw_needed = true;
        ctx.notify_change_layout(tree, id);
    }
}

fn place_left(
    tree: &mut AreaTree,
    id: AreaId,
    count: usize,
    level: usize,
    ctx: &mut LayoutCtx<'_>,
) {
    let borders = ctx.border_widths(&tree[id]);
    let mut pos = if ctx.horizontal {
        tree[id].x + borders.left
    } else {
        tree[id].y + borders.top
    } + tree[id].padding_xlr;

    for index in 0..count {
        let child = tree[id].children[index];
        if !tree[child].on_screen {
            continue;
        }
        if ctx.horizontal {
            if pos != tree[child].x {
                tree[child].x = pos;
                tree[child].changed = true;
            }
        } else if pos != tree[child].y {
            tree[child].y = pos;
            tree[child].changed = true;
        }

        relayout_dynamic(tree, child, level + 1, ctx);

        let child_size = if ctx.horizontal {
            tree[child].width
        } else {
            tree[child].height
        };
        pos += child_size + tree[id].padding_x;
    }
}

fn place_right(
    tree: &mut AreaTree,
    id: AreaId,
    count: usize,
    level: usize,
    ctx: &mut LayoutCtx<'_>,
) {
    let borders = ctx.border_widths(&tree[id]);
    let mut pos = if ctx.horizontal {
        tree[id].x + tree[id].width - borders.right
    } else {
        tree[id].y + tree[id].height - borders.bottom
    } - tree[id].padding_xlr;

    for index in (0..count).rev() {
        let child = tree[id].children[index];
        if !tree[child].on_screen {
            continue;
        }

        pos -= if ctx.horizontal {
            tree[child].width
        } else {
            tree[child].height
        };

        if ctx.horizontal {
            if pos != tree[child].x {
                tree[child].x = pos;
                tree[child].changed = true;
            }
        } else if pos != tree[child].y {
            tree[child].y = pos;
            tree[child].changed = true;
        }

        relayout_dynamic(tree, child, level + 1, ctx);
        pos -= tree[id].padding_x;
    }
}

fn place_center(
    tree: &mut AreaTree,
    id: AreaId,
    count: usize,
    level: usize,
    ctx: &mut LayoutCtx<'_>,
) {
    let padding_x = tree[id].padding_x;
    let mut children_size = 0;

    // C compares the list node with `a->children`, not with the first visible
    // child: an off-screen first node does not suppress the spacing of the
    // second (first visible) node.
    for index in 0..count {
        let child = tree[id].children[index];
        if !tree[child].on_screen {
            continue;
        }
        children_size += if ctx.horizontal {
            tree[child].width
        } else {
            tree[child].height
        };
        if index != 0 {
            children_size += padding_x;
        }
    }

    let borders = ctx.border_widths(&tree[id]);
    let mut pos = if ctx.horizontal {
        tree[id].x + borders.left
    } else {
        tree[id].y + borders.top
    } + tree[id].padding_xlr;
    pos += ((if ctx.horizontal {
        tree[id].width
    } else {
        tree[id].height
    }) - children_size)
        / 2;

    for index in 0..count {
        let child = tree[id].children[index];
        if !tree[child].on_screen {
            continue;
        }
        if ctx.horizontal {
            if pos != tree[child].x {
                tree[child].x = pos;
                tree[child].changed = true;
            }
        } else if pos != tree[child].y {
            tree[child].y = pos;
            tree[child].changed = true;
        }

        relayout_dynamic(tree, child, level + 1, ctx);

        let child_size = if ctx.horizontal {
            tree[child].width
        } else {
            tree[child].height
        };
        pos += child_size + padding_x;
    }
}

/// Preferred main-axis size of an area, mirroring C `compute_desired_size`.
pub fn compute_desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    if !tree[id].on_screen {
        return 0;
    }
    if let Some(size) = widget::desired_size(tree, id, ctx) {
        return size;
    }
    if tree[id].size_mode == SizeMode::Fixed {
        // Unhandled fixed widgets always use `desired`, even when it is zero,
        // matching the relayout_fixed fallback. C warns and then falls back to
        // the container size; this port deliberately returns 0 instead so the
        // desired size stays consistent with the laid-out main-axis size.
        if tree[id].desired == 0 {
            tint2_log!(
                "Area {} has no desired size; using 0 (layout-consistent)",
                tree[id].name
            );
        }
        return tree[id].desired;
    }
    container_compute_desired_size(tree, id, ctx)
}

/// Sum of visible children's desired sizes plus padding, borders and spacing.
pub fn container_compute_desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    if !tree[id].on_screen {
        return 0;
    }
    let borders = ctx.border_widths(&tree[id]);
    // C uses `paddingxlr` even for vertical panels; `paddingy` is cross-axis.
    let mut result = 2 * tree[id].padding_xlr
        + if ctx.horizontal {
            borders.left_right()
        } else {
            borders.top_bottom()
        };
    let mut children_count = 0;
    for &child in &tree[id].children {
        if tree[child].on_screen {
            result += compute_desired_size(tree, child, ctx);
            children_count += 1;
        }
    }
    if children_count > 0 {
        result += (children_count - 1) * tree[id].padding_x;
    }
    result
}

/// [`relayout_with_constraint`] for vertical panels and configured borders.
pub fn relayout_with_constraint_ctx(
    tree: &mut AreaTree,
    root: AreaId,
    maximum: i32,
    ctx: &LayoutCtx<'_>,
) -> i32 {
    let borders = ctx.border_widths(&tree[root]);
    let padding_xlr = tree[root].padding_xlr;
    let padding_x = tree[root].padding_x;
    let count = tree[root].children.len();
    let mut fixed_count = 0;
    let mut dynamic_count = 0;

    if ctx.horizontal {
        let mut size = tree[root].width - 2 * padding_xlr - borders.left_right();
        for index in 0..count {
            let child = tree[root].children[index];
            if !tree[child].on_screen {
                continue;
            }
            match tree[child].size_mode {
                SizeMode::Fixed => {
                    size -= tree[child].width;
                    fixed_count += 1;
                }
                SizeMode::Dynamic => dynamic_count += 1,
            }
        }
        if fixed_count + dynamic_count > 0 {
            size -= (fixed_count + dynamic_count - 1) * padding_x;
        }

        let mut width = 0;
        let mut modulo = 0;
        if dynamic_count > 0 {
            width = size / dynamic_count;
            modulo = size % dynamic_count;
            // C uses `maximum_size > 0` on the horizontal path.
            if width > maximum && maximum > 0 {
                width = maximum;
                modulo = 0;
            }
        }

        for index in 0..count {
            let child = tree[root].children[index];
            if !tree[child].on_screen || tree[child].size_mode != SizeMode::Dynamic {
                continue;
            }
            let old_width = tree[child].width;
            tree[child].width = width;
            if modulo != 0 {
                tree[child].width += 1;
                modulo -= 1;
            }
            if tree[child].width != old_width {
                tree[child].changed = true;
            }
        }
    } else {
        let mut size = tree[root].height - 2 * padding_xlr - borders.top_bottom();
        for index in 0..count {
            let child = tree[root].children[index];
            if !tree[child].on_screen {
                continue;
            }
            match tree[child].size_mode {
                SizeMode::Fixed => {
                    size -= tree[child].height;
                    fixed_count += 1;
                }
                SizeMode::Dynamic => dynamic_count += 1,
            }
        }
        if fixed_count + dynamic_count > 0 {
            size -= (fixed_count + dynamic_count - 1) * padding_x;
        }

        let mut height = 0;
        let mut modulo = 0;
        if dynamic_count > 0 {
            height = size / dynamic_count;
            modulo = size % dynamic_count;
            // C uses `maximum_size != 0` on the vertical path; preserve the
            // asymmetry (a negative maximum still caps vertical sizes).
            if height > maximum && maximum != 0 {
                height = maximum;
                modulo = 0;
            }
        }

        for index in 0..count {
            let child = tree[root].children[index];
            if !tree[child].on_screen || tree[child].size_mode != SizeMode::Dynamic {
                continue;
            }
            let old_height = tree[child].height;
            tree[child].height = height;
            if modulo != 0 {
                tree[child].height += 1;
                modulo -= 1;
            }
            if tree[child].height != old_height {
                tree[child].changed = true;
            }
        }
    }
    0
}

/// Full horizontal relayout: cross-axis fill, fixed pass, dynamic pass.
pub fn relayout(tree: &mut AreaTree, root: AreaId) {
    relayout_oriented(tree, root, true);
}

/// [`relayout`] for a vertical panel.
pub fn relayout_oriented(tree: &mut AreaTree, root: AreaId, horizontal: bool) {
    let mut ctx = LayoutCtx::new(horizontal);
    relayout_with_ctx(tree, root, &mut ctx);
}

/// [`relayout`] with explicit border widths and orientation.
pub fn relayout_with_ctx(tree: &mut AreaTree, root: AreaId, ctx: &mut LayoutCtx<'_>) {
    initialize_positions_with_ctx(tree, root, ctx);
    relayout_fixed(tree, root, ctx);
    relayout_dynamic(tree, root, 1, ctx);
}

/// Horizontal [`relayout_with_constraint_ctx`] with zero borders.
pub fn relayout_with_constraint(tree: &mut AreaTree, root: AreaId, maximum: i32) -> i32 {
    relayout_with_constraint_oriented(tree, root, maximum, true)
}

/// [`relayout_with_constraint`] for a vertical panel.
pub fn relayout_with_constraint_oriented(
    tree: &mut AreaTree,
    root: AreaId,
    maximum: i32,
    horizontal: bool,
) -> i32 {
    let ctx = LayoutCtx::new(horizontal);
    relayout_with_constraint_ctx(tree, root, maximum, &ctx)
}

/// True when the pointer is inside `id`'s inclusive rectangle.
pub fn area_is_under_mouse(
    tree: &AreaTree,
    id: AreaId,
    x: i32,
    y: i32,
    ctx: &LayoutCtx<'_>,
) -> bool {
    let area = &tree[id];
    if !area.on_screen || area.width == 0 || area.height == 0 {
        return false;
    }
    if let Some(result) = widget::is_under_mouse(tree, id, x, y, ctx, false) {
        return result;
    }
    x >= area.x && x <= area.x + area.width && y >= area.y && y <= area.y + area.height
}

/// Like [`area_is_under_mouse`], but checks only the panel main axis.
///
/// This lets clicks on the panel border still reach edge task buttons.
pub fn full_width_area_is_under_mouse(
    tree: &AreaTree,
    id: AreaId,
    x: i32,
    y: i32,
    ctx: &LayoutCtx<'_>,
) -> bool {
    let area = &tree[id];
    if !area.on_screen {
        return false;
    }
    if let Some(result) = widget::is_under_mouse(tree, id, x, y, ctx, true) {
        return result;
    }
    if ctx.horizontal {
        x >= area.x && x <= area.x + area.width
    } else {
        y >= area.y && y <= area.y + area.height
    }
}

/// Deepest area under the pointer, or `root` when none matches.
pub fn find_area_under_mouse(
    tree: &AreaTree,
    root: AreaId,
    x: i32,
    y: i32,
    ctx: &LayoutCtx<'_>,
) -> AreaId {
    let mut result = root;
    let mut new_result = result;
    loop {
        result = new_result;
        let mut next = result;
        for child in tree.children(result) {
            if area_is_under_mouse(tree, child, x, y, ctx) {
                next = child;
                break;
            }
        }
        new_result = next;
        if new_result == result {
            return result;
        }
    }
}
