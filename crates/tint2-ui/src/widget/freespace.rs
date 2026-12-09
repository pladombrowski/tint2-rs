//! Free-space distribution, ported from `tint2/src/freespace/freespace.c`.
//!
//! A free-space area is `Fixed` like in C: its resize callback steals the
//! panel's leftover main-axis size. The panel root is found by walking the
//! parent chain, so the calculation does not depend on a global panel pointer.

use crate::area::{AreaId, AreaTree, SizeMode};
use crate::layout::{LayoutCtx, ResizeOutcome};

/// C `freespace_get_max_size`.
///
/// The arithmetic follows C's `int` → `double` → `int` conversions: panel and
/// sibling padding are multiplied by the panel scale before truncation, and
/// only one `paddingxlr` is subtracted (C subtracts it once, not twice).
fn max_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> Option<i32> {
    let widgets = ctx.widgets?;
    let panel_id = root_panel(tree, id)?;
    let panel = &tree[panel_id];
    if widgets.panel_shrink {
        return Some(0);
    }

    // C uses `panel.area.paddingx` for horizontal panels and
    // `panel.area.paddingy` for vertical ones. The accumulator is an `int`
    // and each child's `size + padding * scale` is truncated on assignment,
    // so accumulate per child rather than as one f64.
    let padding = if ctx.horizontal {
        panel.padding_x
    } else {
        panel.padding_y
    };
    let mut used = 0i32;
    let mut spacers = 0i32;
    for &child in &panel.children {
        let area = &tree[child];
        if !area.on_screen {
            continue;
        }
        if area.kind == crate::kind::AreaKind::Freespace {
            spacers += 1;
            continue;
        }
        let size = if ctx.horizontal {
            area.width
        } else {
            area.height
        };
        let contribution = (f64::from(size) + f64::from(padding) * widgets.scale) as i32;
        used = used.saturating_add(contribution);
    }
    if spacers == 0 {
        return Some(0);
    }

    let panel_size = if ctx.horizontal {
        panel.width
    } else {
        panel.height
    };
    let borders = ctx.border_widths(panel);
    let border = if ctx.horizontal {
        borders.left_right()
    } else {
        borders.top_bottom()
    };
    let leftover = f64::from(panel_size)
        - f64::from(used)
        - f64::from(border)
        - f64::from(panel.padding_xlr) * widgets.scale;
    Some((leftover as i32) / spacers)
}

fn root_panel(tree: &AreaTree, id: AreaId) -> Option<AreaId> {
    let mut current = id;
    loop {
        let parent = tree[current].parent?;
        current = parent;
        if tree[current].kind == crate::kind::AreaKind::Panel {
            return Some(current);
        }
    }
}

/// C `freespace_area_compute_desired_size`.
pub(crate) fn desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    max_size(tree, id, ctx).unwrap_or_else(|| {
        let area = &tree[id];
        if ctx.horizontal {
            area.width
        } else {
            area.height
        }
    })
}

/// C `resize_freespace`.
pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    if tree[id].size_mode != SizeMode::Fixed {
        return ResizeOutcome::Unchanged;
    }
    let Some(size) = max_size(tree, id, ctx) else {
        return ResizeOutcome::Unchanged;
    };
    let area = &mut tree[id];
    let old = if ctx.horizontal {
        area.width
    } else {
        area.height
    };
    if old == size {
        return ResizeOutcome::Unchanged;
    }
    if ctx.horizontal {
        area.width = size;
    } else {
        area.height = size;
    }
    ResizeOutcome::Changed
}
