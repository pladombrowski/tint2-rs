//! Systray container sizing and icon placement, ported from
//! `tint2/src/systray/systraybar.c::systray_compute_geometry`,
//! `on_change_systray` and `resize_systray`.
//!
//! The area tree only owns the tray container geometry; the app runtime owns
//! the real X child windows. [`SystrayWidget`] computes the square icon size
//! and the panel-local rectangle of every icon so the runtime can move,
//! resize and reparent the embed parents after layout.

use std::cell::{Cell, RefCell};

use cairo::Context;
use tint2_render::IconImage;

use crate::area::{Area, AreaId, AreaTree, SizeMode};
use crate::kind::AreaKind;
use crate::layout::{BorderWidths, LayoutCtx, ResizeOutcome};
use crate::widget::button::draw_icon_at;

/// Panel-local rectangle of one tray icon's embedding parent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystrayIconGeometry {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Geometry computed for the current tray cross size and icon count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystrayGeometry {
    /// Tray area main-axis size.
    pub size: i32,
    /// Square icon side after padding, borders and the configured cap.
    pub icon_size: i32,
    pub icons_per_column: i32,
    pub icons_per_row: i32,
    /// Slack on the cross axis, split around the icon block.
    pub margin: i32,
}

/// Systray layout state attached to one panel.
///
/// The area tree owns the container geometry; the icon rectangles are computed
/// from a shared `&LayoutCtx`, so they live behind interior mutability for the
/// duration of one layout pass (the engine is single-threaded).
#[derive(Clone, Debug)]
pub struct SystrayWidget {
    pub area_id: AreaId,
    /// `systray_icon_size` cap; 0 means uncapped.
    pub max_icon_size: i32,
    /// Number of docked icons. The app updates this before relayout.
    pub icon_count: usize,
    /// True once an icon has docked. C `init_systray_panel` calls `show`
    /// unconditionally; only `remove_icon` hides an empty tray, so an empty
    /// tray stays visible until the first icon disappears.
    ever_had_icons: bool,
    geometry: Cell<SystrayGeometry>,
    /// One entry per icon, in creation/dock order.
    icons: RefCell<Vec<SystrayIconGeometry>>,
    /// Docked icon names, aligned with [`Self::icons`] for `--dump-geometry`.
    names: RefCell<Vec<String>>,
    /// Captured icons in the same order as [`Self::icons`]; `None` entries are
    /// not drawn yet. Only composited rendering fills these.
    images: RefCell<Vec<Option<IconImage>>>,
}

impl SystrayWidget {
    pub fn new(area_id: AreaId, max_icon_size: i32) -> Self {
        Self {
            area_id,
            max_icon_size,
            icon_count: 0,
            ever_had_icons: false,
            geometry: Cell::new(SystrayGeometry::default()),
            icons: RefCell::new(Vec::new()),
            names: RefCell::new(Vec::new()),
            images: RefCell::new(Vec::new()),
        }
    }

    /// True once a tray icon docked at least once.
    pub fn ever_had_icons(&self) -> bool {
        self.ever_had_icons
    }

    /// Geometry computed by the last resize/on-change pass.
    pub fn geometry_state(&self) -> SystrayGeometry {
        self.geometry.get()
    }

    /// Rectangle of icon `index`, or `None` before the first layout.
    pub fn icon(&self, index: usize) -> Option<SystrayIconGeometry> {
        self.icons.borrow().get(index).copied()
    }

    /// Replaces the docked icon names used by the geometry dump.
    pub fn set_names(&self, names: &[String]) {
        let mut current = self.names.borrow_mut();
        current.clear();
        current.extend_from_slice(names);
    }

    /// Dock name of icon `index`.
    pub fn icon_name(&self, index: usize) -> Option<String> {
        self.names.borrow().get(index).cloned()
    }

    /// Replaces the captured icon images.
    ///
    /// Returns true when the contents or order changed, so the panel can mark
    /// itself dirty. The app calls this after the tray runtime captured new
    /// damage; non-composited rendering leaves the slice empty.
    pub fn set_images(&self, images: &[Option<IconImage>]) -> bool {
        let mut current = self.images.borrow_mut();
        if current.as_slice() == images {
            return false;
        }
        current.clear();
        current.extend_from_slice(images);
        true
    }

    /// Paints the captured icons into the tray area foreground.
    ///
    /// The cairo context is already translated and clipped to `area`; icon
    /// rectangles are panel-local, so the area origin is subtracted. The
    /// panel background under each icon was painted earlier in the same pass,
    /// which is the Rust equivalent of C's `render_background` patch.
    pub fn draw(&self, cr: &Context, area: &Area) {
        let icons = self.icons.borrow();
        let images = self.images.borrow();
        for (geometry, image) in icons.iter().zip(images.iter()) {
            let Some(image) = image else {
                continue;
            };
            draw_icon_at(
                cr,
                image,
                f64::from(geometry.x - area.x),
                f64::from(geometry.y - area.y),
            );
        }
    }

    /// Number of positioned icons (usually equal to `icon_count`).
    pub fn positioned_icon_count(&self) -> usize {
        self.icons.borrow().len()
    }

    /// C `(int)(value * scale)` for the positive scale factors layout uses.
    fn scaled(value: i32, scale: f64) -> i32 {
        (f64::from(value) * scale) as i32
    }

    /// Sets the icon count and returns true when it changed.
    pub fn set_icon_count(&mut self, count: usize) -> bool {
        if self.icon_count == count {
            return false;
        }
        self.icon_count = count;
        if count > 0 {
            self.ever_had_icons = true;
        }
        if count == 0 {
            self.icons.borrow_mut().clear();
            self.names.borrow_mut().clear();
            self.images.borrow_mut().clear();
            self.geometry.set(SystrayGeometry::default());
        }
        true
    }

    /// Computes the tray size and grid from the current area geometry.
    ///
    /// `area` must have its cross-axis size from `initialize_positions`.
    pub fn geometry(
        &self,
        area: &Area,
        scale: f64,
        horizontal: bool,
        borders: BorderWidths,
    ) -> SystrayGeometry {
        let padding_y = Self::scaled(area.padding_y, scale);
        let padding_x = Self::scaled(area.padding_x, scale);
        let padding_xlr = Self::scaled(area.padding_xlr, scale);
        let mut icon_size = if horizontal { area.height } else { area.width };
        icon_size -= borders.left_right().max(borders.top_bottom()) + 2 * padding_y;
        if self.max_icon_size > 0 {
            icon_size = icon_size.min(Self::scaled(self.max_icon_size, scale));
        }

        let mut geometry = SystrayGeometry {
            icon_size,
            ..SystrayGeometry::default()
        };
        let border_main = if horizontal {
            borders.left_right()
        } else {
            borders.top_bottom()
        };
        if self.icon_count == 0 {
            // C computes the same formula with `icons_per_*` zero, yielding
            // `border + 2*paddingxlr - paddingx`. The negative desired size is
            // part of C's layout: it shrinks the neighbouring taskbar by one
            // `paddingx` in snapshot and live sessions with an empty tray.
            geometry.size = border_main + 2 * padding_xlr - padding_x;
            return geometry;
        }
        if icon_size <= 0 {
            return geometry;
        }

        let count = self.icon_count as i32;
        let spacing = icon_size + padding_x;
        if horizontal {
            let height = area.height - borders.top_bottom() - 2 * padding_y;
            // C divides by `icon_size + paddingx` without a guard; clamping to
            // one keeps a degenerate panel from panicking.
            let per_column = ((height + padding_x) / spacing).max(1);
            geometry.icons_per_column = per_column;
            geometry.margin = height - (per_column - 1) * spacing - icon_size;
            geometry.icons_per_row = (count + per_column - 1) / per_column;
            geometry.size = borders.left_right()
                + 2 * padding_xlr
                + icon_size * geometry.icons_per_row
                + (geometry.icons_per_row - 1) * padding_x;
        } else {
            let width = area.width - borders.left_right() - 2 * padding_y;
            let per_row = ((width + padding_x) / spacing).max(1);
            geometry.icons_per_row = per_row;
            geometry.margin = width - (per_row - 1) * spacing - icon_size;
            geometry.icons_per_column = (count + per_row - 1) / per_row;
            geometry.size = borders.top_bottom()
                + 2 * padding_xlr
                + icon_size * geometry.icons_per_column
                + (geometry.icons_per_column - 1) * padding_x;
        }
        geometry
    }

    /// C `on_change_systray`: places every icon in the tray area.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_positions(
        &self,
        area: &Area,
        scale: f64,
        horizontal: bool,
        borders: BorderWidths,
        panel_padding_y: i32,
        geometry: SystrayGeometry,
    ) {
        self.geometry.set(geometry);
        let mut icons = self.icons.borrow_mut();
        icons.clear();
        if self.icon_count == 0 || geometry.icon_size <= 0 {
            return;
        }
        let padding_x = Self::scaled(area.padding_x, scale);
        let step = geometry.icon_size + padding_x;
        let count = self.icon_count;
        icons.reserve(count);

        // `area.y`/`area.x` hold the unscaled panel padding from
        // `initialize_positions`; C's `on_change_systray` starts from the panel
        // border plus the *scaled* panel padding.
        let panel_padding = Self::scaled(panel_padding_y, scale) - panel_padding_y;
        if horizontal {
            let start = area.y
                + panel_padding
                + borders.top
                + Self::scaled(area.padding_y, scale)
                + geometry.margin / 2;
            let mut posx = area.x + borders.left + Self::scaled(area.padding_xlr, scale);
            let mut posy = start;
            for index in 1..=count {
                icons.push(SystrayIconGeometry {
                    x: posx,
                    y: posy,
                    width: geometry.icon_size,
                    height: geometry.icon_size,
                });
                if index as i32 % geometry.icons_per_column != 0 {
                    posy += step;
                } else {
                    posy = start;
                    posx += step;
                }
            }
        } else {
            let start = area.x
                + panel_padding
                + borders.left
                + Self::scaled(area.padding_y, scale)
                + geometry.margin / 2;
            let mut posy = area.y + borders.top + Self::scaled(area.padding_xlr, scale);
            let mut posx = start;
            for index in 1..=count {
                icons.push(SystrayIconGeometry {
                    x: posx,
                    y: posy,
                    width: geometry.icon_size,
                    height: geometry.icon_size,
                });
                if index as i32 % geometry.icons_per_row != 0 {
                    posx += step;
                } else {
                    posx = start;
                    posy += step;
                }
            }
        }
    }
}

/// C `resize_systray`: applies the fixed main-axis size and icon grid.
pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    let Some(widget) = ctx.systray else {
        return ResizeOutcome::Unchanged;
    };
    if widget.area_id != id || tree[id].size_mode != SizeMode::Fixed {
        return ResizeOutcome::Unchanged;
    }
    let borders = ctx.border_widths(&tree[id]);
    let scale = ctx.widgets.map_or(1.0, |widgets| widgets.scale);
    let geometry = widget.geometry(&tree[id], scale, ctx.horizontal, borders);
    widget.apply_positions(
        &tree[id],
        scale,
        ctx.horizontal,
        borders,
        ctx.panel_padding_y,
        geometry,
    );

    let area = &mut tree[id];
    let current = if ctx.horizontal {
        area.width
    } else {
        area.height
    };
    if current == geometry.size {
        return ResizeOutcome::Unchanged;
    }
    if ctx.horizontal {
        area.width = geometry.size;
    } else {
        area.height = geometry.size;
    }
    ResizeOutcome::Changed
}

/// C `systray_compute_desired_size`.
pub(crate) fn desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    let Some(widget) = ctx.systray else {
        return tree[id].desired;
    };
    if widget.area_id != id || !tree[id].on_screen {
        return 0;
    }
    widget
        .geometry(
            &tree[id],
            ctx.widgets.map_or(1.0, |widgets| widgets.scale),
            ctx.horizontal,
            ctx.border_widths(&tree[id]),
        )
        .size
}

/// C `_on_change_layout`: re-place the icon grid after the tray moved.
pub(crate) fn on_change_layout(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) {
    let Some(widget) = ctx.systray else {
        return;
    };
    if !matches!(tree[id].kind, AreaKind::Systray) || widget.area_id != id {
        return;
    }
    let borders = ctx.border_widths(&tree[id]);
    let scale = ctx.widgets.map_or(1.0, |widgets| widgets.scale);
    let geometry = widget.geometry(&tree[id], scale, ctx.horizontal, borders);
    widget.apply_positions(
        &tree[id],
        scale,
        ctx.horizontal,
        borders,
        ctx.panel_padding_y,
        geometry,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(width: i32, height: i32, x: i32, y: i32) -> Area {
        let mut area = Area::new("Systray");
        area.kind = AreaKind::Systray;
        area.width = width;
        area.height = height;
        area.x = x;
        area.y = y;
        area.size_mode = SizeMode::Fixed;
        area.on_screen = true;
        area
    }

    #[test]
    fn horizontal_icons_fill_top_to_bottom_then_next_column() {
        let mut widget = SystrayWidget::new(0, 0);
        widget.set_icon_count(3);
        let area = area(300, 32, 10, 5);
        let borders = BorderWidths::default();
        let geometry = widget.geometry(&area, 1.0, true, borders);
        assert_eq!(geometry.icon_size, 32);
        assert_eq!(geometry.icons_per_column, 1);
        assert_eq!(geometry.icons_per_row, 3);
        assert_eq!(geometry.size, 96);
        widget.apply_positions(&area, 1.0, true, borders, 0, geometry);
        assert_eq!(
            *widget.icons.borrow(),
            [
                SystrayIconGeometry {
                    x: 10,
                    y: 5,
                    width: 32,
                    height: 32
                },
                SystrayIconGeometry {
                    x: 42,
                    y: 5,
                    width: 32,
                    height: 32
                },
                SystrayIconGeometry {
                    x: 74,
                    y: 5,
                    width: 32,
                    height: 32
                },
            ]
        );
    }

    #[test]
    fn vertical_icons_fill_left_to_right_then_next_row() {
        let mut widget = SystrayWidget::new(0, 0);
        widget.set_icon_count(3);
        let area = area(32, 300, 4, 7);
        let borders = BorderWidths::default();
        let geometry = widget.geometry(&area, 1.0, false, borders);
        assert_eq!(geometry.icon_size, 32);
        assert_eq!(geometry.icons_per_row, 1);
        assert_eq!(geometry.icons_per_column, 3);
        assert_eq!(geometry.size, 96);
        widget.apply_positions(&area, 1.0, false, borders, 0, geometry);
        assert_eq!(widget.icon(0).unwrap().x, 4);
        assert_eq!(widget.icon(0).unwrap().y, 7);
        assert_eq!(widget.icon(1).unwrap().y, 39);
        assert_eq!(widget.icon(2).unwrap().y, 71);
    }

    #[test]
    fn icon_size_is_capped_and_padding_is_scaled() {
        let mut widget = SystrayWidget::new(0, 12);
        widget.set_icon_count(1);
        let mut area = area(300, 32, 0, 0);
        area.padding_y = 2;
        area.padding_xlr = 3;
        let borders = BorderWidths::default();
        let geometry = widget.geometry(&area, 2.0, true, borders);
        // Cross 32 - 2*2*2 = 24, capped at 12*2 = 24.
        assert_eq!(geometry.icon_size, 24);
        // Desired size includes both scaled left/right paddings.
        assert_eq!(geometry.size, 12 + 24);
        widget.apply_positions(&area, 2.0, true, borders, 0, geometry);
        assert_eq!(widget.icon(0).unwrap().x, 6);
        assert_eq!(widget.icon(0).unwrap().y, 4);
    }

    #[test]
    fn scaled_panel_padding_moves_the_first_icon_cross_start() {
        let mut widget = SystrayWidget::new(0, 24);
        widget.set_icon_count(1);
        let borders = BorderWidths::default();

        // Panel 300x68, panel_padding 4 at scale 2: the layout engine gives
        // the tray area y=4 and height=60 (unscaled padding); C starts the
        // icon at 4*2 + margin/2 = 14.
        let horizontal = area(300, 60, 4, 4);
        let geometry = widget.geometry(&horizontal, 2.0, true, borders);
        assert_eq!(geometry.icon_size, 48);
        assert_eq!(geometry.size, 48);
        assert_eq!(geometry.margin, 12);
        widget.apply_positions(&horizontal, 2.0, true, borders, 4, geometry);
        assert_eq!(
            widget.icon(0),
            Some(SystrayIconGeometry {
                x: 4,
                y: 14,
                width: 48,
                height: 48
            })
        );

        let vertical = area(60, 300, 4, 4);
        let geometry = widget.geometry(&vertical, 2.0, false, borders);
        widget.apply_positions(&vertical, 2.0, false, borders, 4, geometry);
        assert_eq!(
            widget.icon(0),
            Some(SystrayIconGeometry {
                x: 14,
                y: 4,
                width: 48,
                height: 48
            })
        );
    }

    #[test]
    fn empty_tray_has_no_icons_and_no_desired_size() {
        let widget = SystrayWidget::new(0, 0);
        let area = area(300, 32, 0, 0);
        let ctx = LayoutCtx::new(true);
        assert_eq!(desired_size(&area_tree(area.clone(), 0), 0, &ctx), 0);
        assert_eq!(widget.positioned_icon_count(), 0);
    }

    fn area_tree(area: Area, id: AreaId) -> AreaTree {
        let mut tree = AreaTree::default();
        let added = tree.add(area);
        assert_eq!(added, id);
        tree
    }
}
