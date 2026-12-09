//! Task button text/icon layout and drawing, ported from
//! `tint2/src/taskbar/task.c` (`draw_task`, `draw_task_icon`), the task layout
//! parts of `taskbar.c` (`init_taskbar_panel`, `resize_taskbar`) and the
//! background/content-color rules in `util/area.c`.
//!
//! The area tree owns geometry only; [`TaskView`] keeps the per-instance
//! rendering data: title/application/state, icon source and cached state /
//! hover / pressed variants, mean content color, font colors, backgrounds and
//! the measured text box. [`TaskView::update`] runs once after every relayout,
//! so drawing never measures text per frame.

use std::ffi::OsStr;
use std::fmt;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use cairo::Context;
use tint2_config::{Asb, Color, Config, MouseState, TaskState};
use tint2_render::{IconImage, ImlibAlpha, TextMetrics, draw_layout, task_text_layout};

use crate::area::{Area, AreaTree, SizeMode};
use crate::kind::AreaKind;
use crate::layout::{BorderWidths, LayoutCtx, ResizeOutcome};

use super::default_icon::{DEFAULT_ICON_ARGB, DEFAULT_ICON_HEIGHT, DEFAULT_ICON_WIDTH};

/// C `default_icon` from `init.c`/`default_icon.c`: the first decodable
/// `$XDG_DATA_DIRS/tint2/default_icon.png`, else the embedded C array.
static DEFAULT_ICON: LazyLock<Arc<IconImage>> = LazyLock::new(|| {
    Arc::new(load_default_task_icon().unwrap_or_else(|| {
        IconImage::from_argb(
            &DEFAULT_ICON_ARGB,
            DEFAULT_ICON_WIDTH as u32,
            DEFAULT_ICON_HEIGHT as u32,
        )
        .expect("embedded default icon dimensions")
    }))
});

/// C `load_default_task_icon`: user data dir first (the plan's XDG extension),
/// then each system data dir in order. The first existing, decodable file wins;
/// a missing or corrupt file falls through to the next candidate.
fn load_default_task_icon() -> Option<IconImage> {
    for dir in default_icon_data_dirs() {
        let path = dir.join("tint2").join("default_icon.png");
        if path.exists()
            && let Some(image) = IconImage::load_natural(&path)
        {
            return Some(image);
        }
    }
    None
}

/// `$XDG_DATA_HOME`, then `$XDG_DATA_DIRS` (default `/usr/local/share:
/// /usr/share:/opt/share`), matching `g_get_system_data_dirs` plus the plan's
/// `/opt/share` entry.
fn default_icon_data_dirs() -> Vec<PathBuf> {
    data_dirs_from_env(
        std::env::var_os("XDG_DATA_HOME").as_deref(),
        std::env::var_os("XDG_DATA_DIRS").as_deref(),
    )
}

fn data_dirs_from_env(data_home: Option<&OsStr>, data_dirs: Option<&OsStr>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(value) = data_home
        && !value.is_empty()
    {
        dirs.push(PathBuf::from(value));
    }
    let raw = match data_dirs {
        Some(value) if !value.is_empty() => value.to_os_string(),
        _ => std::ffi::OsString::from("/usr/local/share:/usr/share:/opt/share"),
    };
    for component in raw.as_bytes().split(|byte| *byte == b':') {
        if !component.is_empty() {
            dirs.push(PathBuf::from(OsStr::from_bytes(component)));
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_icon_dirs_prefer_data_home_and_skip_empty_components() {
        let dirs = data_dirs_from_env(
            Some(OsStr::new("/home/u/.local/share")),
            Some(OsStr::new("/opt/a::/opt/b")),
        );
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/home/u/.local/share"),
                PathBuf::from("/opt/a"),
                PathBuf::from("/opt/b")
            ]
        );
    }

    #[test]
    fn default_icon_dirs_fall_back_to_the_system_default() {
        let dirs = data_dirs_from_env(None, None);
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
                PathBuf::from("/opt/share")
            ]
        );
    }
}

/// Mean color of the embedded default icon, C `get_image_mean_color` on
/// `default_icon`; computed once.
static DEFAULT_ICON_MEAN: LazyLock<Color> = LazyLock::new(|| DEFAULT_ICON.mean_color());

/// The built-in icon used when a window has no `_NET_WM_ICON`/`WM_HINTS`
/// image, C `default_icon`.
pub(crate) fn default_icon() -> Arc<IconImage> {
    Arc::clone(&DEFAULT_ICON)
}

/// One task instance's rendering view.
#[derive(Clone)]
pub struct TaskView {
    pub window: u32,
    pub title: String,
    pub application: String,
    pub state: TaskState,
    pub urgent_tick: i32,
    /// `g_task.has_text` / `has_icon` / `centered`.
    pub show_text: bool,
    pub show_icon: bool,
    pub centered: bool,
    /// Icon source before scaling/ASB (the selected `_NET_WM_ICON`, the
    /// `WM_HINTS` icon or the built-in default), with its native size list.
    pub icon_source: Arc<IconImage>,
    pub icon_sizes: Vec<(u32, u32)>,
    /// Mean icon color before ASB adjustment, C `Task::icon_color`.
    pub content_color: Color,
    pub content_color_hover: Color,
    pub content_color_press: Color,
    /// Scaled square icon and its cached ASB variants, indexed by
    /// [`TaskState`].
    pub icon_size: i32,
    pub images: [Option<IconImage>; TaskState::COUNT],
    pub images_hover: [Option<IconImage>; TaskState::COUNT],
    pub images_press: [Option<IconImage>; TaskState::COUNT],
    /// State styles copied from the config for direct lookup.
    pub background: [usize; TaskState::COUNT],
    pub font_color: [Color; TaskState::COUNT],
    pub icon_asb: [Asb; TaskState::COUNT],
    pub font: tint2_render::FontSpec,
    pub mouse_effects: bool,
    pub mouse_state: MouseState,
    /// Measured text box, C `_text_width`/`_text_height`/`_text_posy`.
    pub text_x: i32,
    pub text_y: i32,
    pub text_width: i32,
    pub text_height: i32,
    /// C `g_task.text_height`, the layout height limit.
    pub text_layout_height: i32,
    /// C `Taskbar::text_width`, the layout width limit.
    pub text_limit: i32,
    pub icon_x: i32,
    pub icon_y: i32,
    /// Current state background radius after C's task-area clamp.
    pub background_radius: i32,
    /// Cache keys for the scaled/ASB image variants.
    icon_key: usize,
    icon_size_key: i32,
    mouse_effects_key: bool,
    asb_key: [Asb; TaskState::COUNT],
    hover_asb_key: Asb,
    press_asb_key: Asb,
}

impl fmt::Debug for TaskView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskView")
            .field("window", &self.window)
            .field("title", &self.title)
            .field("application", &self.application)
            .field("state", &self.state)
            .field("urgent_tick", &self.urgent_tick)
            .field("show_text", &self.show_text)
            .field("show_icon", &self.show_icon)
            .field("centered", &self.centered)
            .field(
                "icon_source",
                &(self.icon_source.width, self.icon_source.height),
            )
            .field("icon_sizes", &self.icon_sizes)
            .field("content_color", &self.content_color)
            .field("icon_size", &self.icon_size)
            .field("background", &self.background)
            .field("mouse_effects", &self.mouse_effects)
            .field("mouse_state", &self.mouse_state)
            .field(
                "text",
                &(self.text_x, self.text_y, self.text_width, self.text_height),
            )
            .field("text_layout_height", &self.text_layout_height)
            .field("text_limit", &self.text_limit)
            .field("icon_pos", &(self.icon_x, self.icon_y))
            .finish()
    }
}

impl Default for TaskView {
    fn default() -> Self {
        Self {
            window: 0,
            title: String::new(),
            application: String::new(),
            state: TaskState::Normal,
            urgent_tick: 0,
            show_text: true,
            show_icon: true,
            centered: false,
            icon_source: default_icon(),
            icon_sizes: Vec::new(),
            content_color: Color::TRANSPARENT,
            content_color_hover: Color::TRANSPARENT,
            content_color_press: Color::TRANSPARENT,
            icon_size: 0,
            images: std::array::from_fn(|_| None),
            images_hover: std::array::from_fn(|_| None),
            images_press: std::array::from_fn(|_| None),
            background: [0; TaskState::COUNT],
            font_color: [Color::TRANSPARENT; TaskState::COUNT],
            icon_asb: [Asb::new(100, 0, 0); TaskState::COUNT],
            font: tint2_render::FontSpec::parse("Sans 10"),
            mouse_effects: false,
            mouse_state: MouseState::Normal,
            text_x: 0,
            text_y: 0,
            text_width: 0,
            text_height: 0,
            text_layout_height: 0,
            text_limit: 0,
            icon_x: 0,
            icon_y: 0,
            background_radius: 0,
            icon_key: 0,
            icon_size_key: -1,
            mouse_effects_key: false,
            asb_key: [Asb::new(100, 0, 0); TaskState::COUNT],
            hover_asb_key: Asb::new(100, 0, 0),
            press_asb_key: Asb::new(100, 0, 0),
        }
    }
}

impl TaskView {
    /// Recomputes the measured text box and the icon/background styles.
    ///
    /// `area` is the task area after the final layout; `text_limit` is the
    /// taskbar's shared text width.
    pub(crate) fn update(
        &mut self,
        cfg: &Config,
        state: &super::taskbar::TaskbarState,
        info: &super::taskbar::TaskInfo,
        area: &Area,
        text_limit: i32,
        metrics: &TextMetrics,
    ) {
        if self.window != info.window {
            // An area reused for another window must not inherit hover/press.
            self.mouse_state = MouseState::Normal;
        }
        self.window = info.window;
        if self.title != info.title {
            self.title.clone_from(&info.title);
        }
        if self.application != info.application {
            self.application.clone_from(&info.application);
        }
        self.state = info.state;
        self.urgent_tick = info.urgent_tick;
        self.show_text = cfg.task.text;
        self.show_icon = cfg.task.icon;
        self.centered = cfg.task.centered;
        self.background = cfg.task.background;
        self.font_color = cfg.task.font_color;
        self.icon_asb = cfg.task.icon_asb;
        let font = cfg
            .task
            .font
            .clone()
            .unwrap_or_else(tint2_config::defaults::default_font_minus_one_point);
        if self.font.raw != font {
            self.font = tint2_render::FontSpec::parse(&font);
        }
        self.mouse_effects = cfg.panel.mouse_effects;
        if !self.mouse_effects {
            self.mouse_state = MouseState::Normal;
        }
        self.icon_source = info.icon.clone().unwrap_or_else(default_icon);
        self.icon_sizes = info.icon_sizes.clone();
        self.content_color = if info.icon.is_some() {
            info.mean_color
        } else {
            *DEFAULT_ICON_MEAN
        };
        self.content_color_hover = if self.mouse_effects {
            self.content_color.adjust_asb(
                cfg.panel.mouse_over_asb.alpha,
                cfg.panel.mouse_over_asb.saturation,
                cfg.panel.mouse_over_asb.brightness,
            )
        } else {
            self.content_color
        };
        self.content_color_press = if self.mouse_effects {
            self.content_color.adjust_asb(
                cfg.panel.mouse_pressed_asb.alpha,
                cfg.panel.mouse_pressed_asb.saturation,
                cfg.panel.mouse_pressed_asb.brightness,
            )
        } else {
            self.content_color
        };

        self.icon_size = icon_size(state);
        self.refresh_images(cfg);

        // C reads the current state's background border through `task->area.bg`
        // (set by `set_task_state`), not the normal background.
        let state_left_border = cfg
            .backgrounds
            .get(cfg.task.background[self.state as usize])
            .map(|background| BorderWidths::from_background(background).left)
            .unwrap_or(0);
        self.text_x = text_x(state);
        // C `g_task.text_height` is computed from the task template area
        // height: the taskbar cross size horizontally, or the task's
        // main-axis maximum height vertically. The per-button cross size is
        // not used (vertical task buttons may be shorter than the template).
        self.text_layout_height = state.task_text_height;
        self.text_height = self.text_layout_height;
        self.text_limit = text_limit;
        if self.show_text {
            (self.text_width, self.text_height) = metrics.task_text_size(
                &self.font,
                &self.title,
                text_limit,
                self.text_layout_height,
                self.centered,
                state.scale,
            );
        } else {
            self.text_width = 0;
            self.text_height = 0;
        }
        self.text_y = (state.task_text_area_height - self.text_height) / 2;

        self.icon_x = if self.centered {
            if self.show_text {
                (area.width - self.text_width - self.icon_size) / 2
            } else {
                (area.width - self.icon_size) / 2
            }
        } else {
            state_left_border + (f64::from(state.task_padding_xlr) * state.scale) as i32
        };
        self.icon_y = (area.height - self.icon_size) / 2;
        let radius = cfg
            .backgrounds
            .get(cfg.task.background[self.state as usize])
            .map_or(0, |background| background.radius);
        self.background_radius = radius.min(state.task_text_area_height / 2);
    }

    /// Rebuilds the scaled/ASB image variants when an input changed.
    ///
    /// Nothing is scaled or ASB-adjusted when the button has no icon. The
    /// mean content color still comes from the model for tinted backgrounds.
    fn refresh_images(&mut self, cfg: &Config) {
        if !self.show_icon {
            if self.images.iter().any(Option::is_some)
                || self.images_hover.iter().any(Option::is_some)
                || self.images_press.iter().any(Option::is_some)
            {
                self.images = std::array::from_fn(|_| None);
                self.images_hover = std::array::from_fn(|_| None);
                self.images_press = std::array::from_fn(|_| None);
            }
            self.icon_key = 0;
            self.icon_size_key = -1;
            return;
        }
        let key = Arc::as_ptr(&self.icon_source) as usize;
        let hover_asb = cfg.panel.mouse_over_asb;
        let press_asb = cfg.panel.mouse_pressed_asb;
        if key == self.icon_key
            && self.icon_size == self.icon_size_key
            && self.mouse_effects == self.mouse_effects_key
            && self.icon_asb == self.asb_key
            && hover_asb == self.hover_asb_key
            && press_asb == self.press_asb_key
        {
            return;
        }
        self.icon_key = key;
        self.icon_size_key = self.icon_size;
        self.mouse_effects_key = self.mouse_effects;
        self.asb_key = self.icon_asb;
        self.hover_asb_key = hover_asb;
        self.press_asb_key = press_asb;

        let side = self.icon_size.max(1);
        // C `task_update_icon` forces the Imlib2 alpha flag before scaling
        // `_NET_WM_ICON` data, even when every pixel is opaque.
        let scaled = self.icon_source.scaled_imlib(side, side, ImlibAlpha::Force);
        for index in 0..TaskState::COUNT {
            let asb = self.icon_asb[index];
            let image = scaled.adjust_asb(asb.alpha, asb.saturation, asb.brightness);
            self.images[index] = Some(image.clone());
            self.images_hover[index] = self.mouse_effects.then(|| {
                image.adjust_asb(hover_asb.alpha, hover_asb.saturation, hover_asb.brightness)
            });
            self.images_press[index] = self.mouse_effects.then(|| {
                image.adjust_asb(press_asb.alpha, press_asb.saturation, press_asb.brightness)
            });
        }
    }

    /// Icon image for the current state and mouse state, C `draw_task_icon`.
    pub fn current_image(&self) -> Option<&IconImage> {
        let index = self.state as usize;
        let base = self.images.get(index).and_then(Option::as_ref)?;
        if !self.mouse_effects {
            return Some(base);
        }
        match self.mouse_state {
            MouseState::Over => self
                .images_hover
                .get(index)
                .and_then(Option::as_ref)
                .or(Some(base)),
            MouseState::Down => self
                .images_press
                .get(index)
                .and_then(Option::as_ref)
                .or(Some(base)),
            MouseState::Normal => Some(base),
        }
    }

    /// Background index for the current task state.
    pub fn background_index(&self) -> usize {
        self.background
            .get(self.state as usize)
            .copied()
            .unwrap_or(0)
    }

    /// Font color for the current task state.
    pub fn current_font_color(&self) -> Color {
        self.font_color
            .get(self.state as usize)
            .copied()
            .unwrap_or(Color::TRANSPARENT)
    }

    /// Content color for background/border tint, C `task_get_content_color`.
    pub fn current_content_color(&self) -> Color {
        if !self.mouse_effects {
            return self.content_color;
        }
        match self.mouse_state {
            MouseState::Over => self.content_color_hover,
            MouseState::Down => self.content_color_press,
            MouseState::Normal => self.content_color,
        }
    }
}

/// C `init_taskbar_panel`'s `icon_size1` from explicit template values.
///
/// `template_height` is already truncated to `int` for a vertical panel, like
/// C's `g_task.area.height = maximum_height * scale` assignment.
#[allow(clippy::too_many_arguments)]
pub(crate) fn icon_size_from_parts(
    has_icon: bool,
    maximum_width: i32,
    maximum_height: i32,
    scale: f64,
    template_width: i32,
    template_height: i32,
    padding_y: i32,
    border_left_right: i32,
    border_top_bottom: i32,
) -> i32 {
    if !has_icon {
        return 0;
    }
    let minimum = (f64::from(maximum_width) * scale)
        .min(f64::from(maximum_height) * scale)
        .min(f64::from(template_width.min(template_height)));
    (minimum
        - 2.0 * f64::from(padding_y) * scale
        - f64::from(border_left_right.max(border_top_bottom))) as i32
}

/// C `init_taskbar_panel`'s `icon_size1`.
pub(crate) fn icon_size(state: &super::taskbar::TaskbarState) -> i32 {
    icon_size_from_parts(
        state.task_has_icon,
        state.task_max_width,
        state.task_max_height,
        state.scale,
        if state.horizontal {
            state.task_max_width
        } else {
            state.task_template_cross_size
        },
        if state.horizontal {
            state.task_template_cross_size
        } else {
            (f64::from(state.task_max_height) * state.scale) as i32
        },
        state.task_padding_y,
        state.task_border_left_right(),
        state.task_border_top_bottom(),
    )
}

/// C `init_taskbar_panel`'s `text_posx` (`double` in C).
pub(crate) fn text_posx(state: &super::taskbar::TaskbarState) -> f64 {
    let mut x = f64::from(state.task_border_left) + f64::from(state.task_padding_xlr) * state.scale;
    if state.task_has_icon {
        x += f64::from(state.task_icon_size) + f64::from(state.task_padding_x) * state.scale;
    }
    x
}

/// Truncated `text_posx` used by `draw_text`'s integer position.
pub(crate) fn text_x(state: &super::taskbar::TaskbarState) -> i32 {
    text_posx(state) as i32
}

/// C `init_taskbar_panel`'s `text_height` from the task template area height.
///
/// Horizontal uses the taskbar cross size; vertical uses the task's main-axis
/// maximum height, never the panel thickness.
pub(crate) fn text_height(state: &super::taskbar::TaskbarState, area_height: i32) -> i32 {
    (f64::from(area_height)
        - 2.0 * f64::from(state.task_padding_y) * state.scale
        - f64::from(state.task_border_top_bottom())) as i32
}

/// Draws a task's text and icon at area-local coordinates.
///
/// Text comes first, then the icon, like C `draw_task`. The caller has already
/// translated to the area origin and clipped to the area rectangle.
pub(crate) fn draw(cr: &Context, area: &Area, view: &TaskView, shadow: bool, scale: f64) {
    let _ = cr.save();
    cr.new_path();
    cr.rectangle(
        0.0,
        0.0,
        f64::from(area.width.max(0)),
        f64::from(area.height.max(0)),
    );
    cr.clip();

    if view.show_text && !view.title.is_empty() {
        let context = pangocairo::functions::create_context(cr);
        pangocairo::functions::context_set_resolution(&context, 96.0 * scale);
        let layout = task_text_layout(
            &context,
            &view.font,
            &view.title,
            view.text_limit,
            view.text_layout_height,
            view.centered,
        );
        draw_layout(
            cr,
            &layout,
            view.text_x,
            view.text_y,
            view.current_font_color(),
            shadow,
        );
    }

    if view.show_icon
        && view.icon_size > 0
        && let Some(image) = view.current_image()
    {
        super::draw_icon(cr, image, view.icon_x, view.icon_y);
    }

    cr.new_path();
    let _ = cr.restore();
}

/// Creates/resets one task area with C `init_taskbar_panel`'s template
/// geometry.
///
/// `cross_offset`/`cross_size` come from [`crate::widget::taskbar::TaskbarState`]
/// and are built from the panel size and *scaled* panel padding. The taskbar
/// container itself ends up with unscaled `initialize_positions` geometry, so
/// it must not be used for the task template.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reset_area(
    area: &mut Area,
    cfg: &Config,
    _desktop: usize,
    window: u32,
    _title: &str,
    scale: f64,
    horizontal: bool,
    cross_offset: i32,
    cross_size: i32,
) {
    // C copies the `g_task` template area (`init_taskbar_panel` names it
    // "Task") into every task instance; the per-window name in
    // `task_template.area` is never visible in `area_dump_geometry`.
    area.name = "Task".to_owned();
    area.kind = AreaKind::Task { handle: window };
    area.size_mode = SizeMode::Dynamic;
    area.on_screen = true;
    area.padding_xlr = cfg.task.padding_xlr;
    area.padding_y = cfg.task.padding_y;
    area.padding_x = cfg.task.padding_x;
    area.background = cfg.task.background[TaskState::Normal as usize];
    area.resize_needed = true;
    area.redraw_needed = true;
    area.changed = true;
    if horizontal {
        area.y = cross_offset;
        area.height = cross_size;
        area.width = cfg.task.maximum_width.max(0);
    } else {
        area.x = cross_offset;
        area.width = cross_size;
        area.height = (f64::from(cfg.task.maximum_height) * scale) as i32;
    }
}

/// Creates one task area with the stored task template geometry.
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_area(
    cfg: &Config,
    desktop: usize,
    window: u32,
    title: &str,
    scale: f64,
    horizontal: bool,
    cross_offset: i32,
    cross_size: i32,
) -> Area {
    let mut area = Area::new("");
    reset_area(
        &mut area,
        cfg,
        desktop,
        window,
        title,
        scale,
        horizontal,
        cross_offset,
        cross_size,
    );
    area
}

/// C `task_compute_desired_size`: the configured maximum task size.
pub(crate) fn desired_size(tree: &AreaTree, id: crate::area::AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    let Some(state) = ctx.taskbars else {
        return tree[id].desired;
    };
    // C multiplies the horizontal maximum width by the panel scale here;
    // `resize_taskbar`'s constraint does not (the asymmetry is intentional).
    if ctx.horizontal {
        (f64::from(state.task_max_width) * state.scale) as i32
    } else {
        (f64::from(state.task_max_height) * state.scale) as i32
    }
}

/// Task cross-size resize.
pub(crate) fn resize(
    tree: &mut AreaTree,
    id: crate::area::AreaId,
    ctx: &LayoutCtx<'_>,
) -> ResizeOutcome {
    if tree[id].size_mode != SizeMode::Dynamic || !tree[id].on_screen {
        return ResizeOutcome::Unchanged;
    }
    let Some(state) = ctx.taskbars else {
        return ResizeOutcome::Unchanged;
    };
    let old = if ctx.horizontal {
        tree[id].height
    } else {
        tree[id].width
    };
    let new = state.task_template_cross_size;
    let position = state.task_template_cross_offset;
    let old_position = if ctx.horizontal {
        tree[id].y
    } else {
        tree[id].x
    };
    let mut changed = false;
    if old != new {
        if ctx.horizontal {
            tree[id].height = new;
        } else {
            tree[id].width = new;
        }
        changed = true;
    }
    if old_position != position {
        if ctx.horizontal {
            tree[id].y = position;
        } else {
            tree[id].x = position;
        }
        changed = true;
    }
    if changed {
        ResizeOutcome::Changed
    } else {
        ResizeOutcome::Unchanged
    }
}
