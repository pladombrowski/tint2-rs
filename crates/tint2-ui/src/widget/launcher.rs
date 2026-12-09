//! Launcher grid layout, icon images and drawing, ported from
//! `tint2/src/launcher/launcher.c`.
//!
//! The widget owns one [`LauncherIcon`] per configured desktop file. Icon areas
//! are real children of the launcher [`crate::area::Area`] so backgrounds,
//! clipping and hit testing use the shared layout/render code; C's custom
//! table layout is reproduced by [`LauncherWidget::geometry`] and
//! [`LauncherWidget::apply_positions`] from the widget's `on_change_layout`
//! notification.

use std::path::{Path, PathBuf};

use cairo::Context;
use tint2_config::{Asb, LauncherConfig, MouseState};
use tint2_render::{DEFAULT_ICON, IconImage, IconTheme};

use crate::area::{Area, AreaId, AreaTree, SizeMode};
use crate::layout::{BorderWidths, LayoutCtx, ResizeOutcome};
use crate::widget::draw_icon;

/// Input data for one launcher icon, produced by the app's desktop parser.
///
/// `on_screen` is false when the desktop file could not be parsed; the icon
/// still exists so a later click can retry it, but it occupies no grid space.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LauncherSpec {
    pub config_path: String,
    /// Original path used to reopen the entry; unlike [`Self::config_path`]
    /// this preserves non-UTF-8 file names.
    pub source_path: PathBuf,
    pub cmd: String,
    pub cwd: Option<String>,
    pub start_in_terminal: bool,
    pub startup_notification: bool,
    pub icon_name: String,
    pub tooltip: String,
    pub on_screen: bool,
}

impl LauncherSpec {
    /// A hidden spec for a desktop file that failed to load.
    pub fn hidden(config_path: impl Into<String>) -> Self {
        let config_path = config_path.into();
        LauncherSpec {
            source_path: PathBuf::from(&config_path),
            config_path,
            icon_name: DEFAULT_ICON.to_owned(),
            ..LauncherSpec::default()
        }
    }

    /// A hidden spec for a failed discovery, retaining the exact source path.
    pub fn hidden_with_source(config_path: impl Into<String>, source_path: PathBuf) -> Self {
        LauncherSpec {
            source_path,
            ..Self::hidden(config_path)
        }
    }
}

/// One launcher entry plus its loaded images.
#[derive(Clone, Debug)]
pub struct LauncherIcon {
    pub area_id: AreaId,
    pub config_path: String,
    pub source_path: PathBuf,
    pub cmd: String,
    pub cwd: Option<String>,
    pub start_in_terminal: bool,
    pub startup_notification: bool,
    pub icon_name: String,
    pub tooltip: String,
    pub image: Option<IconImage>,
    pub image_hover: Option<IconImage>,
    pub image_pressed: Option<IconImage>,
    /// Resolved image path, diagnostics only.
    pub icon_path: Option<PathBuf>,
    /// C `area.on_screen`: failed entries are hidden but still retried.
    pub on_screen: bool,
    pub mouse_state: MouseState,
}

impl LauncherIcon {
    /// Creates an icon for `spec`, initially without any loaded image.
    pub fn new(area_id: AreaId, spec: &LauncherSpec) -> Self {
        LauncherIcon {
            area_id,
            config_path: spec.config_path.clone(),
            source_path: spec.source_path.clone(),
            cmd: spec.cmd.clone(),
            cwd: spec.cwd.clone(),
            start_in_terminal: spec.start_in_terminal,
            startup_notification: spec.startup_notification,
            icon_name: spec.icon_name.clone(),
            tooltip: spec.tooltip.clone(),
            image: None,
            image_hover: None,
            image_pressed: None,
            icon_path: None,
            on_screen: spec.on_screen,
            mouse_state: MouseState::Normal,
        }
    }

    /// Replaces the command/metadata from a freshly parsed desktop file.
    pub fn apply_spec(&mut self, spec: &LauncherSpec) {
        self.config_path = spec.config_path.clone();
        self.source_path = spec.source_path.clone();
        self.cmd = spec.cmd.clone();
        self.cwd = spec.cwd.clone();
        self.start_in_terminal = spec.start_in_terminal;
        self.startup_notification = spec.startup_notification;
        self.icon_name = spec.icon_name.clone();
        self.tooltip = spec.tooltip.clone();
        self.on_screen = spec.on_screen;
    }

    /// C `launcher_action`'s `%f`/`%F` removal for the click command.
    pub fn click_command(&self) -> String {
        self.cmd.replace("%f", "").replace("%F", "")
    }

    /// Tooltip text exposed to the Task 23 provider, or `None` when
    /// `launcher_tooltip` is disabled (or the text is empty).
    pub fn tooltip_text<'a>(&'a self, config: &LauncherConfig) -> Option<&'a str> {
        if !config.tooltip || self.tooltip.is_empty() {
            return None;
        }
        Some(self.tooltip.as_str())
    }

    /// Loads the icon by theme name, with C's `DEFAULT_ICON` and white-square
    /// fallbacks, then applies `launcher_icon_asb` and the mouse ASB variants.
    pub fn reload_images(
        &mut self,
        theme: Option<&IconTheme>,
        config: &LauncherConfig,
        size: i32,
        mouse_effects: bool,
        hover_asb: Asb,
        pressed_asb: Asb,
    ) {
        if !self.on_screen {
            self.image = None;
            self.image_hover = None;
            self.image_pressed = None;
            self.icon_path = None;
            return;
        }
        let requested = if self.icon_name.is_empty() {
            DEFAULT_ICON
        } else {
            self.icon_name.as_str()
        };
        let mut path = resolve_icon_path(theme, requested, size);
        let mut base = path.as_deref().and_then(|path| IconImage::load(path, size));
        if base.is_none() {
            path = resolve_icon_path(theme, DEFAULT_ICON, size);
            base = path.as_deref().and_then(|path| IconImage::load(path, size));
        }

        let loaded = base.is_some();
        let base = base.unwrap_or_else(|| white_square(size));
        self.icon_path = path;
        self.set_base_image(base, config, loaded, mouse_effects, hover_asb, pressed_asb);
    }

    /// Applies launcher and mouse ASB to an already decoded image.
    ///
    /// Used by tests; [`Self::reload_images`] uses the same path with
    /// `apply_launcher_asb = false` for the white-square fallback.
    pub fn install_base_image(
        &mut self,
        base: IconImage,
        config: &LauncherConfig,
        mouse_effects: bool,
        hover_asb: Asb,
        pressed_asb: Asb,
    ) {
        self.set_base_image(base, config, true, mouse_effects, hover_asb, pressed_asb);
    }

    fn set_base_image(
        &mut self,
        base: IconImage,
        config: &LauncherConfig,
        apply_launcher_asb: bool,
        mouse_effects: bool,
        hover_asb: Asb,
        pressed_asb: Asb,
    ) {
        let normal = if apply_launcher_asb {
            base.adjust_asb(
                config.icon_asb.alpha,
                config.icon_asb.saturation,
                config.icon_asb.brightness,
            )
        } else {
            base
        };
        self.image_hover = mouse_effects.then(|| {
            normal.adjust_asb(hover_asb.alpha, hover_asb.saturation, hover_asb.brightness)
        });
        self.image_pressed = mouse_effects.then(|| {
            normal.adjust_asb(
                pressed_asb.alpha,
                pressed_asb.saturation,
                pressed_asb.brightness,
            )
        });
        self.image = Some(normal);
    }

    /// Image selected by the current mouse state, matching C
    /// `draw_launcher_icon`.
    pub fn current_image(&self, mouse_effects: bool) -> Option<&IconImage> {
        if mouse_effects {
            match self.mouse_state {
                MouseState::Over => self.image_hover.as_ref().or(self.image.as_ref()),
                MouseState::Down => self.image_pressed.as_ref().or(self.image.as_ref()),
                MouseState::Normal => self.image.as_ref(),
            }
        } else {
            self.image.as_ref()
        }
    }

    /// C `draw_launcher_icon`: the image occupies the whole icon area.
    pub fn draw(&self, cr: &Context, mouse_effects: bool) {
        if let Some(image) = self.current_image(mouse_effects) {
            draw_icon(cr, image, 0, 0);
        }
    }

    /// Clears an entry for a failed theme reload, matching C's rebuild:
    /// `cleanup_launcher_theme` frees the old command/image and the new icon
    /// stays hidden with an empty command. Click reloads instead call
    /// `PanelRuntime::hide_launcher_icon` and keep the stale command.
    pub fn clear_after_failed_theme_reload(&mut self) {
        self.on_screen = false;
        self.cmd.clear();
        self.cwd = None;
        self.start_in_terminal = false;
        self.startup_notification = true;
        self.icon_name = DEFAULT_ICON.to_owned();
        self.tooltip.clear();
        self.image = None;
        self.image_hover = None;
        self.image_pressed = None;
        self.icon_path = None;
        self.mouse_state = MouseState::Normal;
    }
}

/// Resolves an icon name or a full `~/` path without a theme wrapper.
fn resolve_icon_path(theme: Option<&IconTheme>, name: &str, size: i32) -> Option<PathBuf> {
    if let Some(path) = full_path_icon(name) {
        return Some(path);
    }
    theme?.lookup(name, size)
}

/// C `icon_path_from_full_path`: absolute and `~` paths that exist.
fn full_path_icon(name: &str) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.is_absolute() && direct.is_file() {
        return Some(direct.to_path_buf());
    }
    let expanded = expand_tilde(name);
    if expanded.is_absolute() && expanded.is_file() {
        return Some(expanded);
    }
    None
}

/// Expands a leading `~` against the home directory, like C `expand_tilde`.
///
/// [`tint2_core::value::expand_tilde`] uses `$HOME` with the passwd fallback
/// expected from GLib `g_get_home_dir`.
fn expand_tilde(path: &str) -> PathBuf {
    PathBuf::from(tint2_core::value::expand_tilde(path))
}

/// Opaque white `size` x `size` image, C `scale_icon`'s final fallback.
fn white_square(size: i32) -> IconImage {
    let side = size.max(1);
    let pixels = usize::try_from(side)
        .ok()
        .and_then(|side| side.checked_mul(side))
        .and_then(|pixels| pixels.checked_mul(4))
        .map(|bytes| vec![255; bytes])
        .unwrap_or_else(|| vec![255; 4]);
    IconImage {
        width: side,
        height: side,
        pixels,
    }
}

/// Result of C `launcher_compute_geometry`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LauncherGeometry {
    pub icon_size: i32,
    pub icons_per_column: i32,
    pub icons_per_row: i32,
    pub margin: i32,
    /// Main-axis launcher size.
    pub size: i32,
}

/// One panel's launcher state.
#[derive(Clone, Debug)]
pub struct LauncherWidget {
    pub area_id: AreaId,
    /// Last icon size used for image loading.
    pub icon_size: i32,
    /// `launcher_icon_size`; zero means no cap.
    pub max_icon_size: i32,
    pub icons: Vec<LauncherIcon>,
}

impl LauncherWidget {
    /// C `init_launcher_panel`'s initial icon size, before the first resize.
    pub fn initial_icon_size(config: &LauncherConfig, scale: f64) -> i32 {
        if config.icon_size > 0 {
            scaled(config.icon_size, scale)
        } else {
            24
        }
    }

    /// C `init_launcher_panel`'s initial icon size, before the first resize.
    pub fn new(
        area_id: AreaId,
        config: &LauncherConfig,
        scale: f64,
        icons: Vec<LauncherIcon>,
    ) -> Self {
        let icon_size = Self::initial_icon_size(config, scale);
        LauncherWidget {
            area_id,
            icon_size,
            max_icon_size: config.icon_size,
            icons,
        }
    }

    /// Applies a theme reload without changing the icon count.
    ///
    /// `Some` applies fresh metadata and shows the icon; `None` rebuilds the
    /// failed entry as hidden with an empty command/image. Entries beyond the
    /// existing icons are ignored, so `apps_dirs` additions wait for a restart.
    pub fn apply_reload_specs(&mut self, entries: &[Option<LauncherSpec>]) {
        for (icon, entry) in self.icons.iter_mut().zip(entries) {
            match entry {
                Some(spec) => icon.apply_spec(spec),
                None => icon.clear_after_failed_theme_reload(),
            }
        }
    }

    /// Applies a mouse state to one icon index and returns true on a change.
    /// The rest return to normal.
    pub fn set_mouse_state(&mut self, target: Option<usize>, state: MouseState) -> bool {
        let mut changed = false;
        for (index, icon) in self.icons.iter_mut().enumerate() {
            let next = if Some(index) == target {
                state
            } else {
                MouseState::Normal
            };
            if icon.mouse_state != next {
                icon.mouse_state = next;
                changed = true;
            }
        }
        changed
    }

    /// True when at least one launcher entry is configured, including entries
    /// whose desktop file failed to load. C keeps the launcher container
    /// on-screen in that case; only the failed icons are hidden.
    pub fn has_configured_icons(&self) -> bool {
        !self.icons.is_empty()
    }

    /// True when at least one desktop entry loaded successfully.
    pub fn has_visible_icons(&self) -> bool {
        self.icons.iter().any(|icon| icon.on_screen)
    }

    /// Number of icons that occupy grid space.
    pub fn visible_count(&self) -> usize {
        self.icons.iter().filter(|icon| icon.on_screen).count()
    }

    /// C `launcher_compute_icon_size` + `launcher_compute_geometry`.
    ///
    /// The cross-axis border subtraction uses `max(left_right, top_bottom)` for
    /// the icon size, while the vertical `icons_per_row` calculation keeps C's
    /// `top_bottom` quirk on the transposed axis.
    pub fn geometry(
        &self,
        area: &Area,
        scale: f64,
        horizontal: bool,
        borders: BorderWidths,
    ) -> LauncherGeometry {
        let count = self.visible_count();
        let borders_cross = f64::from(borders.left_right().max(borders.top_bottom()));
        let padding_y = f64::from(area.padding_y) * scale;
        let padding_x = f64::from(area.padding_x) * scale;
        let padding_xlr = f64::from(area.padding_xlr) * scale;
        let base = if horizontal {
            f64::from(area.height)
        } else {
            f64::from(area.width)
        };
        let mut icon_size = base - borders_cross - 2.0 * padding_y;
        if self.max_icon_size != 0 {
            icon_size = icon_size.min(f64::from(self.max_icon_size) * scale);
        }
        let icon_size = icon_size as i32;

        let mut geometry = LauncherGeometry {
            icon_size,
            icons_per_column: 1,
            icons_per_row: 1,
            margin: 0,
            size: 0,
        };
        if count == 0 {
            return geometry;
        }

        let step = f64::from(icon_size) + padding_x;
        let top_bottom = f64::from(borders.top_bottom());
        if horizontal {
            let height = (f64::from(area.height) - top_bottom - 2.0 * padding_y) as i32;
            geometry.icons_per_column = if step > 0.0 {
                (((f64::from(height) + padding_x) / step) as i32).max(1)
            } else {
                1
            };
            geometry.margin = (f64::from(height)
                - f64::from(geometry.icons_per_column - 1) * step
                - f64::from(icon_size)) as i32;
            let rows = visible_rows(count, geometry.icons_per_column);
            geometry.icons_per_row = rows;
            geometry.size = (f64::from(borders.left_right())
                + 2.0 * padding_xlr
                + f64::from(icon_size) * f64::from(rows)
                + f64::from(rows - 1) * padding_x) as i32;
        } else {
            let width = (f64::from(area.width) - top_bottom - 2.0 * padding_y) as i32;
            geometry.icons_per_row = if step > 0.0 {
                (((f64::from(width) + padding_x) / step) as i32).max(1)
            } else {
                1
            };
            geometry.margin = (f64::from(width)
                - f64::from(geometry.icons_per_row - 1) * step
                - f64::from(icon_size)) as i32;
            let columns = visible_rows(count, geometry.icons_per_row);
            geometry.icons_per_column = columns;
            geometry.size = (f64::from(borders.top_bottom())
                + 2.0 * padding_xlr
                + f64::from(icon_size) * f64::from(columns)
                + f64::from(columns - 1) * padding_x) as i32;
        }
        geometry
    }

    /// Places visible icon areas in C's table, relative to the launcher area.
    ///
    /// Called from the widget resize and again from `on_change_layout`, so a
    /// panel/launcher move keeps the grid attached without re-running resize.
    pub fn apply_positions(
        &self,
        tree: &mut AreaTree,
        scale: f64,
        horizontal: bool,
        borders: BorderWidths,
    ) {
        let area = &tree[self.area_id];
        let geometry = self.geometry(area, scale, horizontal, borders);
        let spacing = f64::from(area.padding_x) * scale;
        let step = f64::from(geometry.icon_size) + spacing;
        let padding_xlr = f64::from(area.padding_xlr) * scale;
        let padding_y = f64::from(area.padding_y) * scale;
        let (start_x, start_y) = if horizontal {
            (
                (f64::from(area.x) + f64::from(borders.left) + padding_xlr) as i32,
                (f64::from(area.y)
                    + f64::from(borders.top)
                    + padding_y
                    + f64::from(geometry.margin / 2)) as i32,
            )
        } else {
            (
                (f64::from(area.x)
                    + f64::from(borders.left)
                    + padding_y
                    + f64::from(geometry.margin / 2)) as i32,
                (f64::from(area.y) + f64::from(borders.top) + padding_xlr) as i32,
            )
        };

        let mut visible_index = 0i32;
        let mut cursor_x = start_x;
        let mut cursor_y = start_y;
        for icon in &self.icons {
            let Some(icon_area) = tree.get_mut(icon.area_id) else {
                continue;
            };
            if !icon.on_screen {
                if icon_area.on_screen {
                    icon_area.on_screen = false;
                    icon_area.redraw_needed = true;
                }
                continue;
            }
            icon_area.on_screen = true;
            let (x, y) = (cursor_x, cursor_y);
            if icon_area.x != x
                || icon_area.y != y
                || icon_area.width != geometry.icon_size
                || icon_area.height != geometry.icon_size
            {
                icon_area.redraw_needed = true;
            }
            icon_area.x = x;
            icon_area.y = y;
            icon_area.width = geometry.icon_size;
            icon_area.height = geometry.icon_size;

            // C keeps an integer cursor and adds the exact double step on
            // every icon, truncating after each addition.
            if horizontal {
                if (visible_index + 1) % geometry.icons_per_column != 0 {
                    cursor_y = (f64::from(cursor_y) + step) as i32;
                } else {
                    cursor_y = start_y;
                    cursor_x = (f64::from(cursor_x) + step) as i32;
                }
            } else if (visible_index + 1) % geometry.icons_per_row != 0 {
                cursor_x = (f64::from(cursor_x) + step) as i32;
            } else {
                cursor_x = start_x;
                cursor_y = (f64::from(cursor_y) + step) as i32;
            }
            visible_index += 1;
        }
    }

    /// True when C installs `full_width_area_is_under_mouse` for this grid.
    fn uses_full_width_hit_test(&self, geometry: &LauncherGeometry, horizontal: bool) -> bool {
        if horizontal {
            geometry.icons_per_column == 1
        } else {
            geometry.icons_per_row == 1
        }
    }
}

/// C `(int)(value * scale)` for positive scale factors.
fn scaled(value: i32, scale: f64) -> i32 {
    (f64::from(value) * scale) as i32
}

fn visible_rows(count: usize, per_column: i32) -> i32 {
    let per_column = per_column.max(1) as usize;
    count.div_ceil(per_column) as i32
}

/// C `resize_launcher`.
pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    let Some(widget) = ctx.launcher else {
        return crate::widget::resize_to_desired(tree, id, ctx);
    };
    if widget.area_id != id || tree[id].size_mode != SizeMode::Fixed {
        return ResizeOutcome::Unchanged;
    }
    let borders = ctx.border_widths(&tree[id]);
    let geometry = widget.geometry(
        &tree[id],
        ctx.widgets.map_or(1.0, |widgets| widgets.scale),
        ctx.horizontal,
        borders,
    );
    widget.apply_positions(
        tree,
        ctx.widgets.map_or(1.0, |widgets| widgets.scale),
        ctx.horizontal,
        borders,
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

/// Fixes one icon's square size; positions are owned by the launcher grid.
pub(crate) fn resize_icon(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    let Some(widget) = ctx.launcher else {
        return ResizeOutcome::Unchanged;
    };
    let Some(parent) = tree[id].parent else {
        return ResizeOutcome::Unchanged;
    };
    if widget.area_id != parent {
        return ResizeOutcome::Unchanged;
    }
    let borders = ctx.border_widths(&tree[parent]);
    let geometry = widget.geometry(
        &tree[parent],
        ctx.widgets.map_or(1.0, |widgets| widgets.scale),
        ctx.horizontal,
        borders,
    );
    let area = &mut tree[id];
    area.width = geometry.icon_size;
    area.height = geometry.icon_size;
    ResizeOutcome::Unchanged
}

/// C `launcher_compute_desired_size`.
pub(crate) fn desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    let Some(widget) = ctx.launcher else {
        return tree[id].desired;
    };
    if widget.area_id != id {
        return tree[id].desired;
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

/// C `relayout_launcher`/`launcher_icon_on_change_layout`: re-attaches the grid
/// after the launcher or one of its icons changed position.
pub(crate) fn on_change_layout(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) {
    let Some(widget) = ctx.launcher else {
        return;
    };
    let launcher_id = match tree[id].kind {
        crate::kind::AreaKind::Launcher => id,
        crate::kind::AreaKind::LauncherIcon { .. } => match tree[id].parent {
            Some(parent) => parent,
            None => return,
        },
        _ => return,
    };
    if widget.area_id != launcher_id {
        return;
    }
    let borders = ctx.border_widths(&tree[launcher_id]);
    widget.apply_positions(
        tree,
        ctx.widgets.map_or(1.0, |widgets| widgets.scale),
        ctx.horizontal,
        borders,
    );
}

/// First visible launcher icon under the pointer, in configuration order.
///
/// Mirrors C `click_launcher` + `click_launcher_icon`, including the
/// full-width hit test when the grid has a single column (horizontal panel) or
/// a single row (vertical panel).
pub fn icon_at(
    tree: &AreaTree,
    widget: &LauncherWidget,
    ctx: &LayoutCtx<'_>,
    x: i32,
    y: i32,
) -> Option<usize> {
    let area = tree.get(widget.area_id)?;
    if !area.on_screen {
        return None;
    }
    let geometry = widget.geometry(
        area,
        ctx.widgets.map_or(1.0, |widgets| widgets.scale),
        ctx.horizontal,
        ctx.border_widths(area),
    );
    let full_width = widget.uses_full_width_hit_test(&geometry, ctx.horizontal);
    widget
        .icons
        .iter()
        .position(|icon| icon.on_screen && area_is_under(tree, icon.area_id, x, y, ctx, full_width))
}

fn area_is_under(
    tree: &AreaTree,
    id: AreaId,
    x: i32,
    y: i32,
    ctx: &LayoutCtx<'_>,
    full_width: bool,
) -> bool {
    if full_width {
        crate::layout::full_width_area_is_under_mouse(tree, id, x, y, ctx)
    } else {
        crate::layout::area_is_under_mouse(tree, id, x, y, ctx)
    }
}
