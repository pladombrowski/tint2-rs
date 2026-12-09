//! Panel area resize, ported from `resize_panel` in `tint2/src/panel.c`.
//!
//! The panel size is configured per monitor and never derived from children,
//! but C re-runs `relayout_with_constraint` and then recomputes every
//! free-space area after the fixed pass has resized the other children. That
//! second free-space pass is what makes the stable layout converge in one
//! relayout.

use crate::area::{AreaId, AreaTree};
use crate::kind::AreaKind;
use crate::layout::{LayoutCtx, ResizeOutcome, relayout_with_constraint_ctx};
use crate::widget::freespace;

pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    if ctx.widgets.is_none() {
        // Geometry-only layouts keep the Task 11 placeholder contract.
        return ResizeOutcome::Unhandled;
    }
    relayout_with_constraint_ctx(tree, id, 0, ctx);

    // C `resize_panel`'s single-desktop propagation and multi-desktop
    // distribute-size branch run after the constraint pass.
    let mut changed = ctx
        .taskbars
        .is_some_and(|taskbars| taskbars.distribute_panel_size(tree, ctx));

    // C `resize_panel` ends with `resize_freespace` for every freespace area.
    let freespaces: Vec<AreaId> = tree
        .children(id)
        .filter(|&child| tree[child].kind == AreaKind::Freespace)
        .collect();
    for freespace_id in freespaces {
        if freespace::resize(tree, freespace_id, ctx) == ResizeOutcome::Changed {
            changed = true;
        }
    }
    if changed {
        ResizeOutcome::Changed
    } else {
        ResizeOutcome::Unchanged
    }
}
