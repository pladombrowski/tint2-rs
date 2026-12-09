//! Per-panel runtime, object assembly and panel geometry, ported from
//! `tint2/src/panel.c::init_panel`, `panel_compute_size` and
//! `panel_compute_position`, plus `set_panel_items_order`.
//!
//! The pure functions ([`panel_scale`], [`panel_placement`],
//! [`assemble_panel_area`], [`layout_panel`]) have no X11 dependency and are
//! unit-tested in `tests/panel_runtime.rs`. [`PanelRuntime`] owns the X11
//! window, colormap, temporary pixmap and per-object layout metadata.

use std::fmt;
use std::rc::Rc;
use std::sync::atomic::Ordering;

use tint2_config::{
    Config, Layer as ConfigLayer, MouseState, Position, StrutPolicy as ConfigStrutPolicy,
};
use tint2_core::log::DEBUG_ICONS;
use tint2_core::tint2_log;
use tint2_render::{IconImage, IconTheme, TextMetrics};
use tint2_x11::{
    Layer, Monitor, PanelPlacement, PanelPosition, PanelWindow, PanelWindowSpec, StrutPolicy,
    VisualInfo, X11, X11Error, create_colormap, create_panel_window, update_panel_geometry,
    update_struts_with_monitor,
};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, Colormap, ConnectionExt as _, CreateGCAux, EventMask, Gcontext,
    Pixmap,
};

use crate::area::{Area, AreaId, AreaTree, SizeMode};
use crate::kind::AreaKind;
use crate::layout::{
    LayoutCtx, WidgetCtx, compute_desired_size, find_area_under_mouse, relayout_with_ctx,
};
use crate::widget::taskbar::{TaskSpec, TaskbarState};
use crate::widget::{
    BatteryView, BatteryWidget, ButtonLayout, ClockWidget, ExecpView, ExecpWidget, LauncherSpec,
    LauncherWidget, SystrayIconGeometry, SystrayWidget, button_layout, icon_size, launcher_icon_at,
    separator_length,
};

/// Area ids of the objects created for one panel, in `panel_items` order.
///
/// `buttons`, `separators` and `execps` are indexed by their configured object
/// index (the nth `P`/`:`/`E`), matching C's `g_list_nth`. Singletons are
/// appended again at every repeated letter, so the panel's `children` list can
/// contain the same id twice like C.
#[derive(Clone, Debug, Default)]
pub struct PanelObjects {
    pub buttons: Vec<AreaId>,
    pub separators: Vec<AreaId>,
    pub execps: Vec<AreaId>,
    pub freespaces: Vec<AreaId>,
    pub taskbars: Vec<AreaId>,
    pub battery: Option<AreaId>,
    pub clock: Option<AreaId>,
    pub launcher: Option<AreaId>,
    pub systray: Option<AreaId>,
    /// Computed icon/text rectangles, one per entry in `buttons`.
    pub button_layouts: Vec<ButtonLayout>,
    /// Computed line/dot length, one per entry in `separators`.
    pub separator_lengths: Vec<i32>,
}

/// Errors while creating a panel runtime.
#[derive(Debug)]
pub enum PanelError {
    X11(X11Error),
    NoMonitor(usize),
}

impl fmt::Display for PanelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::X11(error) => write!(f, "{error}"),
            Self::NoMonitor(index) => write!(f, "panel monitor index {index} is out of range"),
        }
    }
}

impl std::error::Error for PanelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::X11(error) => Some(error),
            Self::NoMonitor(_) => None,
        }
    }
}

impl From<X11Error> for PanelError {
    fn from(error: X11Error) -> Self {
        Self::X11(error)
    }
}

/// C `init_panel`'s scale formula, including the `1/8 ..= 8` reset.
///
/// `scale_relative_to_dpi` divides the monitor DPI (when both are positive),
/// then `scale_relative_to_screen_height` multiplies by the monitor height
/// ratio. A scale outside the bounds, or a non-finite one, resets to 1.0.
pub fn panel_scale(cfg: &Config, monitor: &Monitor) -> f64 {
    let mut scale = if cfg.panel.scale_dpi_ref > 0.0 && monitor.dpi > 0 {
        f64::from(monitor.dpi) / cfg.panel.scale_dpi_ref
    } else {
        1.0
    };
    if cfg.panel.scale_screen_ref > 0.0 {
        scale *= f64::from(monitor.height) / cfg.panel.scale_screen_ref;
    }
    if !scale.is_finite() || !(1.0 / 8.0..=8.0).contains(&scale) {
        scale = 1.0;
    }
    scale
}

/// Converts the config `panel_position` bitmask to the X11 placement flags.
pub fn panel_position(position: Position) -> PanelPosition {
    let mut result = PanelPosition::EMPTY;
    for (config, x11) in [
        (Position::LEFT, PanelPosition::LEFT),
        (Position::RIGHT, PanelPosition::RIGHT),
        (Position::CENTER, PanelPosition::CENTER),
        (Position::TOP, PanelPosition::TOP),
        (Position::BOTTOM, PanelPosition::BOTTOM),
    ] {
        if position.contains(config) {
            result |= x11;
        }
    }
    result
}

/// C `panel_compute_position`'s origin for an explicit panel size.
fn panel_origin(cfg: &Config, monitor: &Monitor, width: i32, height: i32) -> (i32, i32) {
    let position = panel_position(cfg.panel.position);
    let x = if position.contains(PanelPosition::LEFT) {
        monitor.x + cfg.panel.margin_x
    } else if position.contains(PanelPosition::RIGHT) {
        monitor.x + monitor.width - width - cfg.panel.margin_x
    } else if cfg.panel.horizontal {
        monitor.x + (monitor.width - width) / 2
    } else {
        monitor.x + cfg.panel.margin_x
    };
    let y = if position.contains(PanelPosition::TOP) {
        monitor.y + cfg.panel.margin_y
    } else if position.contains(PanelPosition::BOTTOM) {
        monitor.y + monitor.height - height - cfg.panel.margin_y
    } else {
        monitor.y + (monitor.height - height) / 2
    };
    (x, y)
}

/// C `panel_compute_position`'s autohide/strut hidden rectangle.
fn panel_hidden_size(cfg: &Config, width: i32, height: i32) -> (i32, i32) {
    let diff = if cfg.panel.horizontal {
        height - cfg.panel.autohide_height
    } else {
        width - cfg.panel.autohide_height
    };
    if cfg.panel.horizontal {
        (width, height - diff)
    } else {
        (width - diff, height)
    }
}

/// C `panel_compute_size` + `panel_compute_position` for one monitor.
pub fn panel_placement(cfg: &Config, monitor: &Monitor, monitor_index: usize) -> PanelPlacement {
    let scale = panel_scale(cfg, monitor);
    let (width, height) = cfg.panel.resolve_size(monitor.width, monitor.height, scale);
    let position = panel_position(cfg.panel.position);
    let (x, y) = panel_origin(cfg, monitor, width, height);
    let (hidden_width, hidden_height) = panel_hidden_size(cfg, width, height);

    PanelPlacement {
        x,
        y,
        width,
        height,
        margin_x: cfg.panel.margin_x,
        margin_y: cfg.panel.margin_y,
        hidden_width,
        hidden_height,
        position,
        horizontal: cfg.panel.horizontal,
        autohide: cfg.panel.autohide,
        pivot_struts: cfg.panel.pivot_struts,
        monitor: monitor_index,
    }
}

/// Applies C `shrink_panel`'s size and position update without X11.
///
/// `desired_size` is [`crate::layout::compute_desired_size`] for the panel; the
/// result is capped by `max_size` (C `panel->max_size`). Returns true when the
/// placement changed, so the caller can update the window and relayout.
/// `shrink = false` leaves the placement untouched. This keeps the shrink
/// geometry testable without a display; [`PanelRuntime::shrink`] adds the
/// window geometry and relayout.
pub fn shrink_placement(
    cfg: &Config,
    monitor: &Monitor,
    placement: &mut PanelPlacement,
    desired_size: i32,
    max_size: i32,
) -> bool {
    if !cfg.panel.shrink {
        return false;
    }
    let size = desired_size.min(max_size).max(0);
    let current = if placement.horizontal {
        placement.width
    } else {
        placement.height
    };
    if size == current {
        return false;
    }
    if placement.horizontal {
        placement.width = size;
    } else {
        placement.height = size;
    }
    let (x, y) = panel_origin(cfg, monitor, placement.width, placement.height);
    placement.x = x;
    placement.y = y;
    let (hidden_width, hidden_height) = panel_hidden_size(cfg, placement.width, placement.height);
    placement.hidden_width = hidden_width;
    placement.hidden_height = hidden_height;
    true
}

/// Creates one child area with C's fixed-size defaults for that object kind.
fn child_area(name: &str, kind: AreaKind, background: usize) -> Area {
    let mut area = Area::new(name);
    area.kind = kind;
    area.background = background;
    area.size_mode = SizeMode::Fixed;
    area.on_screen = true;
    area
}

fn button_area(cfg: &Config, index: usize) -> Option<Area> {
    let config = cfg.buttons.get(index)?;
    let mut area = child_area("Button", AreaKind::Button { index }, config.background);
    area.padding_xlr = config.padding_xlr;
    area.padding_y = config.padding_y;
    area.padding_x = config.padding_x;
    Some(area)
}

fn separator_area(cfg: &Config, index: usize) -> Option<Area> {
    let config = cfg.separators.get(index)?;
    let mut area = child_area(
        "separator",
        AreaKind::Separator { index },
        config.background,
    );
    area.padding_xlr = config.padding_xlr;
    area.padding_y = config.padding_y;
    area.padding_x = config.padding_x;
    Some(area)
}

fn execp_area(cfg: &Config, index: usize) -> Option<Area> {
    let config = cfg.execps.get(index)?;
    // C `snprintf(area.name, sizeof(area.name), ...)` truncates to 31 bytes.
    let mut name = format!("Execp {}", config.command.as_deref().unwrap_or("null"));
    while name.len() > 31 {
        if name.is_char_boundary(31) {
            name.truncate(31);
            break;
        }
        name.pop();
    }
    let mut area = child_area(&name, AreaKind::Execp { index }, config.background);
    area.padding_xlr = config.padding_xlr;
    area.padding_y = config.padding_y;
    area.padding_x = config.padding_x;
    // C sets `on_screen = TRUE` in `init_execp_panel` and immediately hides an
    // empty executor in `execp_update_post_read`; starting hidden is the same
    // visible state and keeps an empty area out of the first layout.
    area.on_screen = false;
    Some(area)
}

fn map_config_alignment(alignment: tint2_config::Alignment) -> crate::area::Alignment {
    match alignment {
        tint2_config::Alignment::Left => crate::area::Alignment::Left,
        tint2_config::Alignment::Center => crate::area::Alignment::Center,
        tint2_config::Alignment::Right => crate::area::Alignment::Right,
    }
}

/// C `init_taskbarname_panel`: fixed first child of the taskbar.
fn taskbar_name_area(cfg: &Config, desktop: usize) -> Area {
    let mut area = child_area(
        "Taskbarname",
        AreaKind::TaskbarName { desktop },
        cfg.taskbar.background_name[0],
    );
    area.size_mode = SizeMode::Fixed;
    area.padding_xlr = cfg.taskbar.name.padding_xlr;
    area.padding_y = cfg.taskbar.name.padding_y;
    area.padding_x = cfg.taskbar.name.padding_x;
    area.on_screen = true;
    area
}

/// Appends `id` to the panel's children again, matching C's repeated `L`,
/// `B`, `C`, `S` and `T` items.
fn append_again(tree: &mut AreaTree, panel: AreaId, child: AreaId) {
    tree[panel].children.push(child);
    tree[panel].resize_needed = true;
}

/// One desktop taskbar container, C `init_taskbar_panel`'s taskbar area.
fn taskbar_area(cfg: &Config, desktop: usize) -> Area {
    let mut area = child_area(
        "Taskbar",
        AreaKind::Taskbar { desktop },
        cfg.taskbar.background[0],
    );
    area.size_mode = SizeMode::Dynamic;
    area.alignment = map_config_alignment(cfg.taskbar.alignment);
    area.padding_xlr = cfg.taskbar.padding_xlr;
    area.padding_y = cfg.taskbar.padding_y;
    area.padding_x = cfg.taskbar.padding_x;
    // Hidden until the first `apply_taskbars` visibility pass, so a panel
    // build before the task runtime starts does not lay out empty taskbars
    // (C sets this true in `init_taskbar_panel`; the observable first frame is
    // the same because visibility runs before the first paint).
    area.on_screen = false;
    area
}

/// Builds the panel root area and its children from `panel_items`.
///
/// `num_desktops` is C's `server.num_desktops` for every `T`; the app passes
/// the count read from EWMH (minimum one).
pub fn assemble_panel_area(
    cfg: &Config,
    placement: &PanelPlacement,
    num_desktops: usize,
) -> (AreaTree, AreaId, PanelObjects) {
    let mut tree = AreaTree::default();
    let mut root = Area::new(format!("Panel {}", placement.monitor));
    root.width = placement.width;
    root.height = placement.height;
    root.on_screen = true;
    root.size_mode = SizeMode::Dynamic;
    root.padding_xlr = cfg.panel.padding_xlr;
    root.padding_y = cfg.panel.padding_y;
    root.padding_x = cfg.panel.padding_x;
    root.background = cfg.panel.background;
    let panel = tree.add(root);

    let mut objects = PanelObjects::default();
    let mut button_index = 0usize;
    let mut separator_index = 0usize;
    let mut execp_index = 0usize;
    let free_space_enabled = !cfg.panel.items.contains('T');
    let taskbar_desktops = num_desktops.max(1);

    for letter in cfg.panel.items.chars() {
        match letter {
            'P' => {
                if let Some(area) = button_area(cfg, button_index) {
                    let id = tree.add_child(panel, area);
                    objects.buttons.push(id);
                }
                button_index += 1;
            }
            ':' => {
                if let Some(area) = separator_area(cfg, separator_index) {
                    let id = tree.add_child(panel, area);
                    objects.separators.push(id);
                }
                separator_index += 1;
            }
            'E' => {
                if let Some(area) = execp_area(cfg, execp_index) {
                    let id = tree.add_child(panel, area);
                    objects.execps.push(id);
                }
                execp_index += 1;
            }
            'B' => {
                let mut area = child_area("Battery", AreaKind::Battery, cfg.battery.background);
                area.padding_xlr = cfg.battery.padding_xlr;
                area.padding_y = cfg.battery.padding_y;
                area.padding_x = cfg.battery.padding_x;
                area.on_screen = false; // Task 20's first battery poll shows it.
                if let Some(id) = objects.battery {
                    append_again(&mut tree, panel, id);
                } else {
                    let id = tree.add_child(panel, area);
                    objects.battery = Some(id);
                }
            }
            'C' => {
                let mut area = child_area("Clock", AreaKind::Clock, cfg.clock.background);
                area.padding_xlr = cfg.clock.padding_xlr;
                area.padding_y = cfg.clock.padding_y;
                area.padding_x = cfg.clock.padding_x;
                // C `init_clock_panel`: only a configured `time1_format`
                // maps the area; the `C` token alone leaves it hidden.
                area.on_screen = cfg.clock.time1_format.is_some();
                if let Some(id) = objects.clock {
                    append_again(&mut tree, panel, id);
                } else {
                    let id = tree.add_child(panel, area);
                    objects.clock = Some(id);
                }
            }
            'L' => {
                let mut area = child_area("Launcher", AreaKind::Launcher, cfg.launcher.background);
                area.padding_xlr = cfg.launcher.padding_xlr;
                area.padding_y = cfg.launcher.padding_y;
                area.padding_x = cfg.launcher.padding_x;
                area.on_screen = false; // `install_launcher` decides after loading entries.
                if let Some(id) = objects.launcher {
                    append_again(&mut tree, panel, id);
                } else {
                    let id = tree.add_child(panel, area);
                    objects.launcher = Some(id);
                }
            }
            'S' => {
                let mut area = child_area("Systray", AreaKind::Systray, cfg.systray.background);
                area.padding_xlr = cfg.systray.padding_xlr;
                area.padding_y = cfg.systray.padding_y;
                area.padding_x = cfg.systray.padding_x;
                // C `init_systray_panel` calls `show(&systray.area)`
                // unconditionally, even with zero icons; the empty tray is
                // hidden only when an icon is removed (`remove_icon`).
                area.on_screen = true;
                if let Some(id) = objects.systray {
                    append_again(&mut tree, panel, id);
                } else {
                    let id = tree.add_child(panel, area);
                    objects.systray = Some(id);
                }
            }
            'T' => {
                if objects.taskbars.is_empty() {
                    for desktop in 0..taskbar_desktops {
                        // C `init_taskbar_panel` starts every taskbar visible;
                        // `update_visibility` hides foreign desktops before the
                        // first painted frame.
                        let id = tree.add_child(panel, taskbar_area(cfg, desktop));
                        if cfg.taskbar.name.enabled {
                            let name = taskbar_name_area(cfg, desktop);
                            tree.add_child(id, name);
                        }
                        objects.taskbars.push(id);
                    }
                } else {
                    for &id in &objects.taskbars {
                        append_again(&mut tree, panel, id);
                    }
                }
            }
            'F' if free_space_enabled => {
                let area = child_area("Freespace", AreaKind::Freespace, 0);
                let id = tree.add_child(panel, area);
                objects.freespaces.push(id);
            }
            _ => {}
        }
    }

    objects.button_layouts = vec![ButtonLayout::default(); objects.buttons.len()];
    objects.separator_lengths = vec![0; objects.separators.len()];
    (tree, panel, objects)
}

fn refresh_object_layouts(
    tree: &AreaTree,
    panel: AreaId,
    cfg: &Config,
    scale: f64,
    metrics: &TextMetrics,
    objects: &mut PanelObjects,
) {
    let (panel_width, panel_height) = (tree[panel].width, tree[panel].height);
    let horizontal = cfg.panel.horizontal;
    let borders = LayoutCtx::with_backgrounds(horizontal, &cfg.backgrounds);

    for index in 0..objects.buttons.len() {
        let id = objects.buttons[index];
        let Some(config) = cfg.buttons.get(index) else {
            continue;
        };
        objects.button_layouts[index] = button_layout(
            &tree[id],
            config,
            scale,
            horizontal,
            panel_width,
            panel_height,
            borders.border_widths(&tree[id]),
            metrics,
        );
    }
    for index in 0..objects.separators.len() {
        if cfg.separators.get(index).is_none() {
            continue;
        }
        let id = objects.separators[index];
        objects.separator_lengths[index] = separator_length(
            &tree[id],
            scale,
            horizontal,
            borders.border_widths(&tree[id]),
        );
    }
}

/// Runs the layout passes for one panel and refreshes the stored object
/// rectangles.
pub fn layout_panel(
    tree: &mut AreaTree,
    panel: AreaId,
    cfg: &Config,
    scale: f64,
    metrics: &TextMetrics,
    objects: &mut PanelObjects,
) {
    layout_panel_with_clock(tree, panel, cfg, scale, metrics, objects, None);
}

/// [`layout_panel`] with the panel clock state available to the clock widget.
///
/// C keeps the clock text in globals, so its `resize_clock` callback can read
/// it from the layout pass. Passing the widget explicitly keeps the pure
/// [`layout_panel`] API unchanged for geometry tests.
pub fn layout_panel_with_clock(
    tree: &mut AreaTree,
    panel: AreaId,
    cfg: &Config,
    scale: f64,
    metrics: &TextMetrics,
    objects: &mut PanelObjects,
    clock: Option<&ClockWidget>,
) {
    layout_panel_with_widgets(tree, panel, cfg, scale, metrics, objects, clock, &[], None);
}

/// [`layout_panel_with_clock`] with the per-panel executor frontends and
/// battery widget available to the widget dispatchers.
#[allow(clippy::too_many_arguments)]
pub fn layout_panel_with_widgets(
    tree: &mut AreaTree,
    panel: AreaId,
    cfg: &Config,
    scale: f64,
    metrics: &TextMetrics,
    objects: &mut PanelObjects,
    clock: Option<&ClockWidget>,
    execps: &[ExecpWidget],
    battery: Option<&BatteryWidget>,
) {
    layout_panel_with_launcher(
        tree, panel, cfg, scale, metrics, objects, clock, execps, battery, None,
    );
}

/// [`layout_panel_with_widgets`] with the launcher grid available to the
/// layout dispatcher.
#[allow(clippy::too_many_arguments)]
pub fn layout_panel_with_launcher(
    tree: &mut AreaTree,
    panel: AreaId,
    cfg: &Config,
    scale: f64,
    metrics: &TextMetrics,
    objects: &mut PanelObjects,
    clock: Option<&ClockWidget>,
    execps: &[ExecpWidget],
    battery: Option<&BatteryWidget>,
    launcher: Option<&LauncherWidget>,
) {
    layout_panel_full(
        tree, panel, cfg, scale, metrics, objects, clock, execps, battery, launcher, None, None,
    );
}

/// [`layout_panel_with_launcher`] plus the panel's taskbar state.
#[allow(clippy::too_many_arguments)]
pub fn layout_panel_with_taskbars(
    tree: &mut AreaTree,
    panel: AreaId,
    cfg: &Config,
    scale: f64,
    metrics: &TextMetrics,
    objects: &mut PanelObjects,
    clock: Option<&ClockWidget>,
    execps: &[ExecpWidget],
    battery: Option<&BatteryWidget>,
    launcher: Option<&LauncherWidget>,
    taskbars: Option<&TaskbarState>,
) {
    layout_panel_full(
        tree, panel, cfg, scale, metrics, objects, clock, execps, battery, launcher, taskbars, None,
    );
}

/// [`layout_panel_with_taskbars`] plus the panel systray layout state.
#[allow(clippy::too_many_arguments)]
pub fn layout_panel_with_systray(
    tree: &mut AreaTree,
    panel: AreaId,
    cfg: &Config,
    scale: f64,
    metrics: &TextMetrics,
    objects: &mut PanelObjects,
    clock: Option<&ClockWidget>,
    execps: &[ExecpWidget],
    battery: Option<&BatteryWidget>,
    launcher: Option<&LauncherWidget>,
    taskbars: Option<&TaskbarState>,
    systray: Option<&SystrayWidget>,
) {
    layout_panel_full(
        tree, panel, cfg, scale, metrics, objects, clock, execps, battery, launcher, taskbars,
        systray,
    );
}

#[allow(clippy::too_many_arguments)]
fn layout_panel_full(
    tree: &mut AreaTree,
    panel: AreaId,
    cfg: &Config,
    scale: f64,
    metrics: &TextMetrics,
    objects: &mut PanelObjects,
    clock: Option<&ClockWidget>,
    execps: &[ExecpWidget],
    battery: Option<&BatteryWidget>,
    launcher: Option<&LauncherWidget>,
    taskbars: Option<&TaskbarState>,
    systray: Option<&SystrayWidget>,
) {
    let (panel_width, panel_height) = (tree[panel].width, tree[panel].height);
    let widgets = WidgetCtx {
        scale,
        panel_width,
        panel_height,
        panel_shrink: cfg.panel.shrink,
        buttons: &cfg.buttons,
        separators: &cfg.separators,
        metrics,
    };
    let mut ctx = LayoutCtx::with_widgets(cfg.panel.horizontal, &cfg.backgrounds, &widgets)
        .with_clock(clock)
        .with_execps(execps)
        .with_battery(battery)
        .with_launcher(launcher)
        .with_taskbars(taskbars)
        .with_systray(systray)
        .with_panel_padding_y(cfg.panel.padding_y);
    relayout_with_ctx(tree, panel, &mut ctx);
    refresh_object_layouts(tree, panel, cfg, scale, metrics, objects);
}

fn x11_layer(layer: ConfigLayer) -> Layer {
    match layer {
        ConfigLayer::Bottom => Layer::Bottom,
        ConfigLayer::Normal => Layer::Normal,
        ConfigLayer::Top => Layer::Top,
    }
}

fn x11_strut_policy(policy: ConfigStrutPolicy) -> StrutPolicy {
    match policy {
        ConfigStrutPolicy::Minimum => StrutPolicy::Minimum,
        ConfigStrutPolicy::FollowSize => StrutPolicy::FollowSize,
        ConfigStrutPolicy::None => StrutPolicy::None,
    }
}

/// One live panel: X11 window, area tree, object metadata and cached draw
/// resources.
///
/// The runtime owns the connection reference, window, GC, temporary and hidden
/// pixmaps and, when real transparency was selected, its ARGB colormap.
/// [`Self::close`] releases them explicitly and is idempotent; [`Drop`] calls
/// it for rebuild/error paths. `hidden`/`dirty` are private: use
/// [`Self::is_hidden`], [`Self::set_hidden`], [`Self::mark_dirty`] and
/// [`Self::is_dirty`].
pub struct PanelRuntime {
    /// Monitor rectangle/DPI used for struts and shrink-time positioning.
    pub monitor_info: Monitor,
    /// C `panel->max_size`: the configured panel width (horizontal) or height.
    pub max_size: i32,
    pub scale: f64,
    pub area: AreaTree,
    pub panel_area: AreaId,
    pub window: PanelWindow,
    pub(crate) x11: Rc<X11>,
    pub(crate) temp_pixmap: Option<Pixmap>,
    /// Size of [`Self::temp_pixmap`], to recreate it when the panel resizes.
    pub(crate) temp_size: (i32, i32),
    /// Hidden strip copied from the bottom/right (or top/left) panel edge.
    pub(crate) hidden_pixmap: Option<Pixmap>,
    pub(crate) hidden_pixmap_size: (i32, i32),
    /// GC used for `copy_area` (wallpaper tiling and the final blit).
    pub(crate) gc: Gcontext,
    pub objects: PanelObjects,
    /// Configured clock state; `None` when the panel has no usable `C` area.
    pub clock: Option<ClockWidget>,
    /// Battery state when the panel has a `B` area.
    pub battery: Option<BatteryWidget>,
    /// Executor frontends, one per `E` area in `panel_items` order.
    pub execps: Vec<ExecpWidget>,
    /// Launcher grid, when the panel has an `L` area with configured apps.
    pub launcher: Option<LauncherWidget>,
    /// Desktop taskbars, once the app task model has been applied.
    pub taskbars: Option<TaskbarState>,
    /// Systray icon sizing/placement state, when the panel has an `S` area.
    pub systray: Option<SystrayWidget>,
    hidden: bool,
    pub placement: PanelPlacement,
    pub real_transparency: bool,
    pub depth: u8,
    /// The visual the panel window was created with; the tooltip reuses it.
    pub visual: VisualInfo,
    colormap: Colormap,
    owns_colormap: bool,
    pub metrics: TextMetrics,
    /// Loaded icons, indexed by configured button index (`None` when absent or
    /// not loadable, matching C drawing nothing but still reserving icon_w).
    pub icons: Vec<Option<IconImage>>,
    pub strut_policy: StrutPolicy,
    pub horizontal: bool,
    /// Snapshot mode: the window is unmapped and the pixmap is not blitted.
    pub(crate) snapshot: bool,
    /// The oversized panel-background warning was logged once.
    pub(crate) radius_warning_logged: bool,
    /// Set when the next non-forced render must repaint.
    dirty: bool,
}

impl PanelRuntime {
    /// Creates the panel window and object tree for one monitor.
    ///
    /// `snapshot` keeps the window unmapped and forces fake transparency like
    /// C's `snapshot_path`; in that mode the pixmap created by
    /// `create_panel_window` is moved into [`Self::temp_pixmap`] and reused by
    /// the first render. `theme` may be absent when icon theme discovery fails;
    /// configs without icons render identically, and icon buttons keep their
    /// C-reserved `icon_w` without drawing an image.
    pub fn build(
        x11: &Rc<X11>,
        cfg: &Config,
        monitor: usize,
        monitors: &[Monitor],
        num_desktops: usize,
        theme: Option<&IconTheme>,
        snapshot: bool,
    ) -> Result<Self, PanelError> {
        let real_transparency =
            x11.real_transparency() && !cfg.panel.disable_transparency && !snapshot;
        Self::build_with_real_transparency(
            x11,
            cfg,
            monitor,
            monitors,
            num_desktops,
            theme,
            snapshot,
            real_transparency,
        )
    }

    /// Like [`Self::build`] with a session-wide real-transparency decision.
    ///
    /// The app snapshots the compositor owner once before building every
    /// panel, so a compositor appearing mid-construction cannot give panels
    /// mixed depths/visuals.
    #[allow(clippy::too_many_arguments)]
    pub fn build_with_real_transparency(
        x11: &Rc<X11>,
        cfg: &Config,
        monitor: usize,
        monitors: &[Monitor],
        num_desktops: usize,
        theme: Option<&IconTheme>,
        snapshot: bool,
        real_transparency: bool,
    ) -> Result<Self, PanelError> {
        let monitor_info = monitors
            .get(monitor)
            .cloned()
            .ok_or(PanelError::NoMonitor(monitor))?;
        let scale = panel_scale(cfg, &monitor_info);
        let placement = panel_placement(cfg, &monitor_info, monitor);
        let max_size = if placement.horizontal {
            placement.width
        } else {
            placement.height
        };
        let (mut area, panel_area, objects) =
            assemble_panel_area(cfg, &placement, num_desktops.max(1));
        let mut clock = if cfg.clock.time1_format.is_some() {
            objects
                .clock
                .map(|id| ClockWidget::new(&cfg.clock, &cfg.backgrounds, id))
        } else {
            None
        };
        if let Some(clock) = clock.as_mut() {
            // C `init_clock_panel` calls `update_clocks_sec` before the first
            // layout, so the clock is never drawn empty at startup.
            let (epoch, _) = tint2_core::timefmt::now_epoch();
            clock.update(epoch);
        }
        let battery = objects
            .battery
            .map(|id| BatteryWidget::new(&cfg.battery, &cfg.backgrounds, id));
        let systray = objects
            .systray
            .map(|id| SystrayWidget::new(id, cfg.systray.icon_size));
        if let Some(id) = objects.systray {
            area[id].on_change_layout = true;
        }

        let real_transparency = real_transparency && !snapshot;
        let (depth, visual, colormap, owns_colormap) = if real_transparency {
            let visual = x11
                .argb_visual
                .ok_or(PanelError::X11(X11Error::NoArgbVisual))?;
            (32, visual, create_colormap(x11, Some(&visual))?, true)
        } else {
            (
                x11.screen_depth,
                x11.default_visual,
                create_colormap(x11, None)?,
                false,
            )
        };

        let mut event_mask = EventMask::EXPOSURE
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::LEAVE_WINDOW
            | EventMask::STRUCTURE_NOTIFY
            | EventMask::PROPERTY_CHANGE;
        // C adds EnterWindowMask for autohide panels; without it a real
        // pointer entering the 5 px strip never schedules a show.
        if cfg.panel.autohide {
            event_mask |= EventMask::ENTER_WINDOW;
        }
        let event_mask = u32::from(event_mask);
        let spec = PanelWindowSpec {
            placement: &placement,
            monitor: &monitor_info,
            name: &cfg.panel.window_name,
            layer: x11_layer(cfg.panel.layer),
            dock: cfg.panel.dock,
            strut_policy: x11_strut_policy(cfg.panel.strut_policy),
            autohide: cfg.panel.autohide,
            snapshot,
            depth,
            visual,
            colormap,
            event_mask,
        };
        let mut window = match create_panel_window(x11, &spec) {
            Ok(window) => window,
            Err(error) => {
                if owns_colormap {
                    let _ = x11.conn.free_colormap(colormap);
                }
                return Err(error.into());
            }
        };

        let gc = match x11.conn.generate_id() {
            Ok(gc) => match x11.conn.create_gc(gc, window.window, &CreateGCAux::new()) {
                Ok(_) => gc,
                Err(error) => {
                    if let Some(pixmap) = window.temp_pixmap.take() {
                        let _ = x11.conn.free_pixmap(pixmap);
                    }
                    let _ = x11.conn.destroy_window(window.window);
                    if owns_colormap {
                        let _ = x11.conn.free_colormap(colormap);
                    }
                    return Err(X11Error::from(error).into());
                }
            },
            Err(error) => {
                if let Some(pixmap) = window.temp_pixmap.take() {
                    let _ = x11.conn.free_pixmap(pixmap);
                }
                let _ = x11.conn.destroy_window(window.window);
                if owns_colormap {
                    let _ = x11.conn.free_colormap(colormap);
                }
                return Err(X11Error::from(error).into());
            }
        };

        // Snapshot mode's window already owns a panel-sized pixmap; take it so
        // the first render reuses exactly that id.
        let temp_pixmap = window.temp_pixmap.take();
        let temp_size = if temp_pixmap.is_some() {
            (placement.width, placement.height)
        } else {
            (0, 0)
        };

        let mut runtime = Self {
            monitor_info,
            max_size,
            scale,
            area,
            panel_area,
            window,
            x11: Rc::clone(x11),
            temp_pixmap,
            temp_size,
            hidden_pixmap: None,
            hidden_pixmap_size: (0, 0),
            gc,
            objects,
            clock,
            battery,
            execps: Vec::new(),
            launcher: None,
            taskbars: None,
            systray,
            hidden: false,
            placement,
            real_transparency,
            depth,
            visual,
            colormap,
            owns_colormap,
            metrics: TextMetrics::new(),
            icons: Vec::new(),
            strut_policy: x11_strut_policy(cfg.panel.strut_policy),
            horizontal: cfg.panel.horizontal,
            snapshot,
            radius_warning_logged: false,
            dirty: true,
        };
        runtime.relayout(cfg);
        runtime.load_icons(cfg, theme);
        Ok(runtime)
    }

    /// True when the panel is currently in its autohide strip state.
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    /// Marks the panel for repaint on the next non-forced render.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// True when a non-forced render would repaint the panel.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The colormap shared with the panel window; the tooltip reuses it and
    /// never frees it.
    pub fn colormap(&self) -> Colormap {
        self.colormap
    }

    /// The panel temporary pixmap, including the snapshot window's pixmap.
    pub fn temp_pixmap(&self) -> Option<Pixmap> {
        self.temp_pixmap
    }

    /// Size of [`Self::temp_pixmap`].
    pub fn temp_pixmap_size(&self) -> (i32, i32) {
        self.temp_size
    }

    /// The hidden strip pixmap, when the panel has rendered hidden.
    pub fn hidden_pixmap(&self) -> Option<Pixmap> {
        self.hidden_pixmap
    }

    /// Frees the window, GC, pixmaps and owned colormap. Idempotent.
    ///
    /// Cleanup errors are intentionally ignored: a dropped connection or a
    /// server-side resource already gone must not turn shutdown into a panic.
    /// The connection is flushed once after the requests so the server sees
    /// them before the final `Rc<X11>` is released.
    pub fn close(&mut self) {
        // Destroy the window first so it no longer references the hidden-strip
        // background pixmap; then release the resources it used.
        if self.window.window != 0 {
            let _ = self.x11.conn.destroy_window(self.window.window);
            self.window.window = 0;
        }
        if let Some(pixmap) = self.hidden_pixmap.take() {
            let _ = self.x11.conn.free_pixmap(pixmap);
        }
        self.hidden_pixmap_size = (0, 0);
        if let Some(pixmap) = self.temp_pixmap.take() {
            let _ = self.x11.conn.free_pixmap(pixmap);
        }
        self.temp_size = (0, 0);
        if let Some(pixmap) = self.window.temp_pixmap.take() {
            let _ = self.x11.conn.free_pixmap(pixmap);
        }
        if self.gc != 0 {
            let _ = self.x11.conn.free_gc(self.gc);
            self.gc = 0;
        }
        if self.owns_colormap && self.colormap != 0 {
            let _ = self.x11.conn.free_colormap(self.colormap);
            self.owns_colormap = false;
            self.colormap = 0;
        }
        let _ = self.x11.flush();
    }

    /// Relayouts the area tree and refreshes stored object rectangles.
    pub fn layout(&mut self, cfg: &Config) {
        self.relayout(cfg);
    }

    fn relayout(&mut self, cfg: &Config) {
        layout_panel_with_systray(
            &mut self.area,
            self.panel_area,
            cfg,
            self.scale,
            &self.metrics,
            &mut self.objects,
            self.clock.as_ref(),
            &self.execps,
            self.battery.as_ref(),
            self.launcher.as_ref(),
            self.taskbars.as_ref(),
            self.systray.as_ref(),
        );
        if let Some(taskbars) = self.taskbars.as_mut() {
            taskbars.refresh_text_widths(&self.area);
            taskbars.refresh_views(&self.area, cfg, &self.metrics);
        }
        self.refresh_clock_positions();
        self.refresh_execp_positions();
        self.refresh_battery_positions();
        self.dirty = true;
    }

    /// Recomputes the battery line offsets from the final area geometry.
    fn refresh_battery_positions(&mut self) {
        let (Some(battery), Some(id)) = (self.battery.as_mut(), self.objects.battery) else {
            return;
        };
        let area = &self.area[id];
        let panel = &self.area[self.panel_area];
        battery.update_positions(
            self.horizontal,
            tint2_render::AreaGeom::new(area.x, area.y, area.width, area.height),
            tint2_render::TextSize {
                width: panel.width,
                height: panel.height,
            },
            &self.metrics,
            self.scale,
        );
    }

    /// Recomputes executor icon/text rectangles from the final area geometry.
    fn refresh_execp_positions(&mut self) {
        if self.execps.is_empty() {
            return;
        }
        let panel_width = self.area[self.panel_area].width;
        let panel_height = self.area[self.panel_area].height;
        for widget in &mut self.execps {
            let id = widget.area_id;
            let Some(area) = self.area.get(id) else {
                continue;
            };
            widget.refresh_layout(
                area,
                panel_width,
                panel_height,
                &self.metrics,
                self.scale,
                self.horizontal,
            );
        }
    }

    /// Recomputes the clock line offsets from the final area geometry.
    ///
    /// C's `resize_clock` assigns them during the layout pass; this port keeps
    /// the widget state out of the layout context, so the same formula runs
    /// once the clock area has its final height.
    fn refresh_clock_positions(&mut self) {
        let (Some(clock), Some(id)) = (self.clock.as_mut(), self.objects.clock) else {
            return;
        };
        let area = &self.area[id];
        let panel = &self.area[self.panel_area];
        clock.update_positions(
            self.horizontal,
            tint2_render::AreaGeom::new(area.x, area.y, area.width, area.height),
            tint2_render::TextSize {
                width: panel.width,
                height: panel.height,
            },
            &self.metrics,
            self.scale,
        );
    }

    /// Formats the clock for `epoch` and marks the panel dirty when any text
    /// changed, C `update_clocks`.
    ///
    /// The caller must relayout (or call [`Self::layout`]) before the next
    /// render so a wider line gets its new area width; the app event loop does
    /// this after each changed clock tick.
    pub fn update_clock(&mut self, epoch: i64) -> bool {
        let Some(clock) = self.clock.as_mut() else {
            return false;
        };
        if !clock.update(epoch) {
            return false;
        }
        if let Some(id) = self.objects.clock {
            self.area[id].resize_needed = true;
        }
        self.dirty = true;
        true
    }

    /// Copies a battery display snapshot into the widget and toggles the
    /// area's visibility, C `update_battery_tick`'s show/hide and redraw test.
    ///
    /// Returns true when the area visibility or a drawn line changed; the
    /// caller must relayout before the next render. A warning-overlay-only
    /// change dirties the panel without a relayout.
    pub fn update_battery(&mut self, view: &BatteryView) -> bool {
        let Some(widget) = self.battery.as_mut() else {
            return false;
        };
        let old_warn_red = widget.warn_red;
        let text_changed = widget.apply(view);
        let warn_changed = widget.warn_red != old_warn_red;

        let Some(id) = self.objects.battery else {
            return false;
        };
        let parent = self.area[id].parent;
        let visibility_changed = self.area[id].on_screen != view.visible;
        if visibility_changed {
            self.area[id].on_screen = view.visible;
            self.area[id].resize_needed = true;
            if let Some(parent) = parent {
                self.area[parent].resize_needed = true;
            }
        }
        if view.visible && text_changed {
            self.area[id].resize_needed = true;
        }
        let needs_layout = visibility_changed || (view.visible && text_changed);
        if needs_layout || (view.visible && warn_changed) {
            self.dirty = true;
        }
        needs_layout
    }

    /// Creates/updates the panel executor frontends from display snapshots.
    ///
    /// C `execp_update_post_read` hides an executor whose text and icon are
    /// both empty and shows/marks the rest for resize. Returns true when an
    /// area became visible/hidden or display data changed; the caller must
    /// relayout before the next render.
    pub fn update_execps(&mut self, cfg: &Config, views: &[ExecpView]) -> bool {
        let mut changed = false;

        for &id in &self.objects.execps {
            let AreaKind::Execp { index } = self.area[id].kind else {
                continue;
            };
            if self
                .execps
                .iter()
                .any(|widget| widget.config_index == index)
            {
                continue;
            }
            if let Some(config) = cfg.execps.get(index) {
                self.execps
                    .push(ExecpWidget::new(index, config, &cfg.backgrounds, id));
                changed = true;
            }
        }

        for widget in &mut self.execps {
            let Some(config) = cfg.execps.get(widget.config_index) else {
                continue;
            };
            let Some(view) = views
                .iter()
                .find(|view| view.config_index == widget.config_index)
            else {
                continue;
            };
            let id = widget.area_id;
            let Some(area) = self.area.get_mut(id) else {
                continue;
            };
            let data_changed = widget.apply(config, area, view);
            let visible = view.on_screen && widget.has_display();
            let parent = area.parent;
            let visibility_changed = area.on_screen != visible;
            if visibility_changed {
                area.on_screen = visible;
                area.resize_needed = true;
            }
            if visible {
                area.resize_needed = true;
            }
            if let Some(parent) = parent
                && visibility_changed
            {
                self.area[parent].resize_needed = true;
            }
            changed |= visibility_changed || (data_changed && visible);
        }

        if changed {
            self.refresh_execp_positions();
            self.dirty = true;
        }
        changed
    }

    /// Name area paired with each taskbar container, in desktop order.
    fn taskbar_area_pairs(&self) -> Vec<(AreaId, Option<AreaId>)> {
        self.objects
            .taskbars
            .iter()
            .map(|&taskbar| {
                let name =
                    self.area[taskbar].children.iter().copied().find(|&child| {
                        matches!(self.area[child].kind, AreaKind::TaskbarName { .. })
                    });
                (taskbar, name)
            })
            .collect()
    }

    /// Grows the taskbar areas when `_NET_NUMBER_OF_DESKTOPS` increases.
    ///
    /// New areas are inserted after the last existing taskbar so a `T` token
    /// that is not the last `panel_items` entry keeps its position. Repeated
    /// `T` tokens share the same area ids, so the layout remains valid.
    fn ensure_taskbar_areas(&mut self, cfg: &Config, count: usize) -> bool {
        if count <= self.objects.taskbars.len() {
            let mut hid = false;
            for &id in &self.objects.taskbars[count..] {
                if self.area[id].on_screen {
                    self.area[id].on_screen = false;
                    hid = true;
                }
            }
            if hid {
                self.area[self.panel_area].resize_needed = true;
            }
            return false;
        }
        let old_ids = self.objects.taskbars.clone();
        let old_count = old_ids.len();
        let mut new_ids = Vec::new();
        for desktop in old_count..count {
            let id = self
                .area
                .add_child(self.panel_area, taskbar_area(cfg, desktop));
            if cfg.taskbar.name.enabled {
                let name = taskbar_name_area(cfg, desktop);
                self.area.add_child(id, name);
            }
            new_ids.push(id);
        }
        let new_set: std::collections::HashSet<AreaId> = new_ids.iter().copied().collect();
        let children: Vec<AreaId> = self.area[self.panel_area]
            .children
            .iter()
            .copied()
            .filter(|id| !new_set.contains(id))
            .collect();
        let mut reordered = Vec::with_capacity(children.len() + new_ids.len());
        let mut index = 0;
        while index < children.len() {
            if old_count > 0
                && index + old_count <= children.len()
                && children[index..index + old_count] == old_ids[..]
            {
                // One `T` occurrence: keep its old desktop taskbars and append
                // the new desktops before the next `T` group.
                reordered.extend_from_slice(&children[index..index + old_count]);
                reordered.extend(new_ids.iter().copied());
                index += old_count;
            } else {
                reordered.push(children[index]);
                index += 1;
            }
        }
        if !reordered.iter().any(|id| new_ids.contains(id)) {
            reordered.extend(new_ids.iter().copied());
        }
        self.area[self.panel_area].children = reordered;
        self.objects.taskbars.extend(new_ids);
        self.area[self.panel_area].resize_needed = true;
        true
    }

    /// Builds the taskbar state from the app model and applies it to the area
    /// tree. Returns true when the panel needs a relayout/repaint.
    ///
    /// `specs[desktop]` is in taskbar order from the shared task model; this
    /// keeps hidden areas as tombstones, creates new task areas and reorders
    /// children without reusing [`AreaId`] slots.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_taskbars(
        &mut self,
        cfg: &Config,
        specs: &[Vec<TaskSpec>],
        names: &[String],
        current_desktop: usize,
        num_panels: usize,
        panel_monitor: usize,
    ) -> bool {
        if self.objects.taskbars.is_empty() {
            return false;
        }
        // Removals accumulate until the panel's next apply; the application
        // aggregates the queues from every panel before deleting properties.
        if let Some(state) = self.taskbars.as_mut() {
            state.removed_windows.clear();
        }
        let count = specs.len().max(1);
        self.ensure_taskbar_areas(cfg, count);
        let pairs: Vec<(AreaId, Option<AreaId>)> =
            self.taskbar_area_pairs().into_iter().take(count).collect();
        if self.taskbars.is_none() {
            let state = crate::widget::taskbar::new_state(
                cfg,
                self.horizontal,
                self.scale,
                self.monitor_info.width,
                self.monitor_info.height,
                if self.horizontal {
                    self.placement.height
                } else {
                    self.placement.width
                },
                current_desktop,
                num_panels,
                &pairs,
                names,
            );
            self.taskbars = Some(state);
        }

        let mut changed = false;
        {
            let Some(state) = self.taskbars.as_mut() else {
                return false;
            };
            state.current_desktop = current_desktop;
            state.num_panels = num_panels.max(1);
            state.mode = cfg.taskbar.mode;
            state.sort = cfg.taskbar.sort;
            state.alignment = crate::widget::taskbar::map_alignment(cfg.taskbar.alignment);
            changed |= state.set_taskbar_areas(cfg, &pairs, &mut self.area);
            changed |= state.set_names(names);
            changed |= state.sync_tasks(&mut self.area, cfg, specs);
            changed |= crate::widget::taskbar::sort_all(state);
            changed |= state.apply_order(&mut self.area);

            let ctx = crate::widget::taskbar::VisibilityCtx {
                hide_if_empty: cfg.taskbar.hide_if_empty,
                hide_different_desktop: cfg.taskbar.hide_different_desktop,
                always_show_sticky: cfg.taskbar.always_show_all_desktop_tasks,
                hide_inactive: cfg.taskbar.hide_inactive_tasks,
                hide_different_monitor: cfg.taskbar.hide_different_monitor,
                panel_monitor,
            };
            let visibility_changed = state.update_visibility(&ctx);
            changed |= visibility_changed;
            changed |= state.apply_visibility(&mut self.area);
            if changed {
                // Name text/width and sort changes can alter the distribute
                // reserves; C re-runs `resize_panel` for them as well.
                self.area[self.panel_area].resize_needed = true;
                for taskbar in &state.taskbars {
                    if let Some(name) = taskbar.name_area
                        && let Some(name) = self.area.get_mut(name)
                    {
                        name.resize_needed = true;
                    }
                }
            }
        }
        if changed {
            self.relayout(cfg);
        }
        changed
    }

    /// Updates the tray icon count and the area visibility.
    ///
    /// Returns true when the count changed, so the caller must relayout before
    /// reading [`Self::systray_icon`]. Matching C, an empty tray is visible
    /// from startup until an icon docks and is later removed (`show` in
    /// `init_systray_panel`, `hide` in `remove_icon`).
    pub fn set_systray_icon_count(&mut self, count: usize) -> bool {
        let Some(widget) = self.systray.as_mut() else {
            return false;
        };
        let Some(id) = self.objects.systray else {
            return false;
        };
        if !widget.set_icon_count(count) {
            return false;
        }
        let visible = count > 0 || !widget.ever_had_icons();
        self.area[id].on_screen = visible;
        self.area[id].resize_needed = true;
        self.area[self.panel_area].resize_needed = true;
        self.dirty = true;
        true
    }

    /// Panel-local rectangle of tray icon `index`, in dock order.
    ///
    /// `None` until the count was applied and the panel relaid out.
    pub fn systray_icon(&self, index: usize) -> Option<SystrayIconGeometry> {
        self.systray.as_ref().and_then(|widget| widget.icon(index))
    }

    /// Replaces the captured tray icon images and repaints when they changed.
    ///
    /// The images are in the same order as [`Self::systray_icon`]; the app
    /// passes the runtime's sorted icon order, so a sort change reorders the
    /// painted images as well as the embed parents.
    pub fn set_systray_images(&mut self, images: &[Option<IconImage>]) -> bool {
        let Some(widget) = self.systray.as_mut() else {
            return false;
        };
        if !widget.set_images(images) {
            return false;
        }
        self.dirty = true;
        true
    }

    /// Docked icon names for the geometry dump, in [`Self::systray_icon`] order.
    pub fn set_systray_names(&mut self, names: &[String]) {
        if let Some(widget) = self.systray.as_mut() {
            widget.set_names(names);
        }
    }

    /// C `systray_compute_geometry`'s icon size, available even when the tray
    /// has no icons yet.
    pub fn systray_icon_size(&self, cfg: &Config) -> Option<i32> {
        let widget = self.systray.as_ref()?;
        let area = self.area.get(widget.area_id)?;
        let ctx = LayoutCtx::with_backgrounds(self.horizontal, &cfg.backgrounds);
        Some(
            widget
                .geometry(area, self.scale, self.horizontal, ctx.border_widths(area))
                .icon_size,
        )
    }

    /// Per-task areas for `_NET_WM_ICON_GEOMETRY`.
    pub fn task_area_geometry(&self) -> Vec<crate::widget::taskbar::TaskGeometry> {
        self.taskbars
            .as_ref()
            .map(|state| state.task_area_geometry(&self.area))
            .unwrap_or_default()
    }

    /// Sorted visible task window order per taskbar desktop, for next/prev.
    pub fn visible_taskbar_orders(&self) -> Vec<Vec<u32>> {
        self.taskbars
            .as_ref()
            .map(crate::widget::taskbar::TaskbarState::visible_taskbar_orders)
            .unwrap_or_default()
    }

    /// Creates the launcher icon areas and grid for this panel.
    ///
    /// C `init_launcher_panel` + `launcher_load_icons`: one area per desktop
    /// spec, images loaded through the icon theme, then the first resize. The
    /// launcher container stays visible whenever at least one entry is
    /// configured; failed entries only hide their own icons.
    pub fn install_launcher(
        &mut self,
        cfg: &Config,
        specs: &[LauncherSpec],
        theme: Option<&IconTheme>,
    ) {
        let Some(launcher_id) = self.objects.launcher else {
            return;
        };
        if self.launcher.is_some() {
            return;
        }

        let initial_size = LauncherWidget::initial_icon_size(&cfg.launcher, self.scale);
        let mut icons = Vec::with_capacity(specs.len());
        for (index, spec) in specs.iter().enumerate() {
            let mut area = child_area(
                &format!("LauncherIcon {}", index + 1),
                AreaKind::LauncherIcon { index },
                cfg.launcher.icon_background,
            );
            area.on_screen = spec.on_screen;
            area.on_change_layout = true;
            let id = self.area.add_child(launcher_id, area);
            let mut icon = crate::widget::LauncherIcon::new(id, spec);
            if DEBUG_ICONS.load(Ordering::Relaxed) {
                tint2_log!("Loading launcher icon {}", icon.icon_name);
            }
            icon.reload_images(
                theme,
                &cfg.launcher,
                initial_size,
                cfg.panel.mouse_effects,
                cfg.panel.mouse_over_asb,
                cfg.panel.mouse_pressed_asb,
            );
            if DEBUG_ICONS.load(Ordering::Relaxed) {
                if icon.image.is_some() {
                    tint2_log!("Found launcher icon {}", icon.icon_name);
                } else {
                    tint2_log!("Launcher icon {} not found", icon.icon_name);
                }
            }
            icons.push(icon);
        }

        self.area[launcher_id].on_change_layout = true;
        self.launcher = Some(LauncherWidget::new(
            launcher_id,
            &cfg.launcher,
            self.scale,
            icons,
        ));
        self.update_launcher_visibility();
        self.area[launcher_id].resize_needed = true;
        self.relayout(cfg);
        self.refresh_launcher_icon_images(cfg, theme, false);
    }

    /// Reloads existing launcher icons after a theme change without touching
    /// the configured path list or icon areas, C
    /// `launcher_default_icon_theme_changed`.
    ///
    /// `entries` must be aligned with the existing icons. `None` hides that
    /// icon and keeps its stale command; `apps_dirs` is never rescanned here,
    /// so a newly added desktop file appears only after a restart.
    pub fn reload_launcher_icons(
        &mut self,
        cfg: &Config,
        entries: &[Option<LauncherSpec>],
        theme: Option<&IconTheme>,
    ) {
        let Some(launcher_id) = self.objects.launcher else {
            return;
        };
        let Some(widget) = self.launcher.as_mut() else {
            return;
        };
        widget.max_icon_size = cfg.launcher.icon_size;
        widget.apply_reload_specs(entries);
        for icon in &mut widget.icons {
            icon.mouse_state = MouseState::Normal;
            if let Some(area) = self.area.get_mut(icon.area_id) {
                area.on_screen = icon.on_screen;
                area.resize_needed = true;
            }
        }
        self.update_launcher_visibility();
        self.area[launcher_id].resize_needed = true;
        self.relayout(cfg);
        self.refresh_launcher_icon_images(cfg, theme, true);
    }

    /// Applies a freshly parsed desktop entry to one launcher icon.
    pub fn update_launcher_icon(
        &mut self,
        cfg: &Config,
        index: usize,
        spec: &LauncherSpec,
        theme: Option<&IconTheme>,
    ) {
        let Some(launcher_id) = self.objects.launcher else {
            return;
        };
        let Some(widget) = self.launcher.as_mut() else {
            return;
        };
        let size = widget.icon_size;
        let Some(icon) = widget.icons.get_mut(index) else {
            return;
        };
        icon.apply_spec(spec);
        icon.reload_images(
            theme,
            &cfg.launcher,
            size,
            cfg.panel.mouse_effects,
            cfg.panel.mouse_over_asb,
            cfg.panel.mouse_pressed_asb,
        );
        if let Some(area) = self.area.get_mut(icon.area_id) {
            area.on_screen = spec.on_screen;
            area.resize_needed = true;
        }
        self.update_launcher_visibility();
        self.area[launcher_id].resize_needed = true;
        self.relayout(cfg);
        self.refresh_launcher_icon_images(cfg, theme, false);
    }

    /// Hides one launcher icon without touching its stale command, matching C
    /// `launcher_reload_icon`'s failure branch.
    pub fn hide_launcher_icon(&mut self, cfg: &Config, index: usize) {
        let Some(launcher_id) = self.objects.launcher else {
            return;
        };
        let Some(widget) = self.launcher.as_mut() else {
            return;
        };
        let Some(icon) = widget.icons.get_mut(index) else {
            return;
        };
        icon.on_screen = false;
        if let Some(area) = self.area.get_mut(icon.area_id) {
            area.on_screen = false;
        }
        self.update_launcher_visibility();
        self.area[launcher_id].resize_needed = true;
        self.relayout(cfg);
    }

    fn update_launcher_visibility(&mut self) -> bool {
        let Some(widget) = self.launcher.as_ref() else {
            return false;
        };
        let visible = widget.has_configured_icons();
        let Some(id) = self.objects.launcher else {
            return false;
        };
        let parent = self.area[id].parent;
        let changed = self.area[id].on_screen != visible;
        if changed {
            self.area[id].on_screen = visible;
            self.area[id].resize_needed = true;
            if let Some(parent) = parent {
                self.area[parent].resize_needed = true;
            }
            self.dirty = true;
        }
        changed
    }

    /// Reloads launcher images when the computed icon size changed.
    fn refresh_launcher_icon_images(
        &mut self,
        cfg: &Config,
        theme: Option<&IconTheme>,
        force: bool,
    ) {
        let actual = {
            let Some(widget) = self.launcher.as_ref() else {
                return;
            };
            let Some(area) = self.area.get(widget.area_id) else {
                return;
            };
            let borders =
                LayoutCtx::with_backgrounds(self.horizontal, &cfg.backgrounds).border_widths(area);
            widget
                .geometry(area, self.scale, self.horizontal, borders)
                .icon_size
        };
        let Some(widget) = self.launcher.as_mut() else {
            return;
        };
        let changed = force || actual != widget.icon_size;
        if !changed {
            return;
        }
        widget.icon_size = actual;
        for icon in &mut widget.icons {
            if !icon.on_screen {
                continue;
            }
            if DEBUG_ICONS.load(Ordering::Relaxed) {
                tint2_log!("Loading launcher icon {}", icon.icon_name);
            }
            icon.reload_images(
                theme,
                &cfg.launcher,
                actual,
                cfg.panel.mouse_effects,
                cfg.panel.mouse_over_asb,
                cfg.panel.mouse_pressed_asb,
            );
            if DEBUG_ICONS.load(Ordering::Relaxed) {
                if icon.image.is_some() {
                    tint2_log!("Found launcher icon {}", icon.icon_name);
                } else {
                    tint2_log!("Launcher icon {} not found", icon.icon_name);
                }
            }
        }
        self.dirty = true;
    }

    /// First launcher icon under the pointer, in configuration order.
    pub fn launcher_icon_at(&self, cfg: &Config, x: i32, y: i32) -> Option<usize> {
        let widget = self.launcher.as_ref()?;
        let widgets = WidgetCtx {
            scale: self.scale,
            panel_width: self.area[self.panel_area].width,
            panel_height: self.area[self.panel_area].height,
            panel_shrink: cfg.panel.shrink,
            buttons: &cfg.buttons,
            separators: &cfg.separators,
            metrics: &self.metrics,
        };
        let ctx = LayoutCtx::with_widgets(self.horizontal, &cfg.backgrounds, &widgets)
            .with_launcher(Some(widget));
        launcher_icon_at(&self.area, widget, &ctx, x, y)
    }

    /// Task area under panel-local `(x, y)`, when it is a task button.
    pub fn task_area_at(&self, cfg: &Config, x: i32, y: i32) -> Option<AreaId> {
        let ctx = LayoutCtx::with_backgrounds(self.horizontal, &cfg.backgrounds);
        let id = find_area_under_mouse(&self.area, self.panel_area, x, y, &ctx);
        matches!(self.area[id].kind, AreaKind::Task { .. }).then_some(id)
    }

    /// Applies a task mouse state (`Over`/`Down`/`Normal`) to the task under
    /// the pointer and reports whether a repaint is needed.
    pub fn set_task_mouse(&mut self, cfg: &Config, x: i32, y: i32, state: MouseState) -> bool {
        let target = if state == MouseState::Normal {
            None
        } else {
            self.task_area_at(cfg, x, y)
        };
        let Some(taskbars) = self.taskbars.as_mut() else {
            return false;
        };
        let changed = taskbars.set_task_mouse(target, state == MouseState::Down);
        if changed && cfg.panel.mouse_effects {
            self.dirty = true;
        }
        changed
    }

    /// Applies a launcher mouse state (`Over`/`Down`/`Normal`) and reports
    /// whether a repaint is needed. Only the icon under the pointer takes the
    /// requested state; the rest return to normal.
    pub fn set_launcher_mouse(&mut self, cfg: &Config, x: i32, y: i32, state: MouseState) -> bool {
        let target = if state == MouseState::Normal {
            None
        } else {
            self.launcher_icon_at(cfg, x, y)
        };
        let Some(widget) = self.launcher.as_mut() else {
            return false;
        };
        let changed = widget.set_mouse_state(target, state);
        if changed && cfg.panel.mouse_effects {
            self.dirty = true;
        }
        changed
    }

    /// Reloads the configured button images after a theme change.
    ///
    /// Launcher images are owned by [`Self::reload_launcher_icons`], so this
    /// deliberately does not decode them a second time.
    pub fn reload_button_icons(&mut self, cfg: &Config, theme: Option<&IconTheme>) {
        self.load_icons(cfg, theme);
        self.dirty = true;
    }

    /// C `shrink_panel`: resizes a `panel_shrink` panel to its desired main
    /// size capped by [`Self::max_size`], repositions it and updates the window.
    ///
    /// Returns true when the size/placement changed. Repeated calls after the
    /// following relayout are stable because `compute_desired_size` uses the
    /// final child sizes and freespace desired sizes are zero with shrink on.
    pub fn shrink(&mut self, x11: &X11, cfg: &Config) -> Result<bool, X11Error> {
        if !cfg.panel.shrink {
            return Ok(false);
        }
        let desired = self.desired_size(cfg);
        if !shrink_placement(
            cfg,
            &self.monitor_info,
            &mut self.placement,
            desired,
            self.max_size,
        ) {
            return Ok(false);
        }
        let panel = &mut self.area[self.panel_area];
        panel.width = self.placement.width;
        panel.height = self.placement.height;
        panel.resize_needed = true;
        update_struts_with_monitor(
            x11,
            self.window.window,
            &self.placement,
            &self.monitor_info,
            self.strut_policy,
            self.hidden,
        )?;
        update_panel_geometry(x11, self.window.window, &self.placement, self.hidden)?;
        x11.flush()?;
        self.relayout(cfg);
        Ok(true)
    }

    /// Panel root desired main-axis size, C `compute_desired_size`.
    fn desired_size(&self, cfg: &Config) -> i32 {
        let (panel_width, panel_height) = (
            self.area[self.panel_area].width,
            self.area[self.panel_area].height,
        );
        let widgets = WidgetCtx {
            scale: self.scale,
            panel_width,
            panel_height,
            panel_shrink: cfg.panel.shrink,
            buttons: &cfg.buttons,
            separators: &cfg.separators,
            metrics: &self.metrics,
        };
        let ctx = LayoutCtx::with_widgets(self.horizontal, &cfg.backgrounds, &widgets)
            .with_clock(self.clock.as_ref())
            .with_execps(&self.execps)
            .with_battery(self.battery.as_ref())
            .with_launcher(self.launcher.as_ref())
            .with_taskbars(self.taskbars.as_ref())
            .with_systray(self.systray.as_ref())
            .with_panel_padding_y(cfg.panel.padding_y);
        compute_desired_size(&self.area, self.panel_area, &ctx)
    }

    /// Repaints the panel into its temporary pixmap and copies it to the
    /// window. `force` bypasses the dirty check.
    pub fn render(&mut self, x11: &Rc<X11>, cfg: &Config, force: bool) -> Result<(), X11Error> {
        if !force && !self.dirty {
            return Ok(());
        }
        crate::render::render_panel(self, x11, cfg)?;
        self.dirty = false;
        Ok(())
    }

    /// Shows or hides the panel with C's window rectangle and strut update.
    ///
    /// The hidden strip pixmap is freed on every visibility change; the next
    /// render recreates it at the current hidden size.
    pub fn set_hidden(&mut self, x11: &X11, hidden: bool) -> Result<(), X11Error> {
        if self.hidden == hidden {
            return Ok(());
        }
        self.hidden = hidden;
        if self.hidden_pixmap.is_some() {
            let _ = x11.conn.change_window_attributes(
                self.window.window,
                &ChangeWindowAttributesAux::new().background_pixmap(Some(0)),
            );
        }
        if let Some(pixmap) = self.hidden_pixmap.take() {
            let _ = x11.conn.free_pixmap(pixmap);
        }
        self.hidden_pixmap_size = (0, 0);
        update_struts_with_monitor(
            x11,
            self.window.window,
            &self.placement,
            &self.monitor_info,
            self.strut_policy,
            hidden,
        )?;
        update_panel_geometry(x11, self.window.window, &self.placement, hidden)?;
        x11.flush()?;
        self.dirty = true;
        Ok(())
    }

    fn load_icons(&mut self, cfg: &Config, theme: Option<&IconTheme>) {
        self.icons.clear();
        let borders_context = LayoutCtx::with_backgrounds(self.horizontal, &cfg.backgrounds);
        for index in 0..self.objects.buttons.len() {
            let id = self.objects.buttons[index];
            let Some(config) = cfg.buttons.get(index) else {
                self.icons.push(None);
                continue;
            };
            let Some(name) = config.icon_name.as_deref() else {
                self.icons.push(None);
                continue;
            };
            let size = icon_size(
                &self.area[id],
                config,
                self.scale,
                borders_context.border_widths(&self.area[id]),
                self.horizontal,
            )
            .max(0);
            if DEBUG_ICONS.load(Ordering::Relaxed) {
                tint2_log!("Loading button icon {name} size {size}");
            }
            let image = theme.and_then(|theme| {
                let path = theme.lookup(name, size)?;
                IconImage::load(&path, size)
            });
            if DEBUG_ICONS.load(Ordering::Relaxed) {
                if image.is_some() {
                    tint2_log!("Found button icon {name}");
                } else {
                    tint2_log!("Button icon {name} not found");
                }
            }
            self.icons.push(image);
        }
    }
}

impl Drop for PanelRuntime {
    fn drop(&mut self) {
        self.close();
    }
}
