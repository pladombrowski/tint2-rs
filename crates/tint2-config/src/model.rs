//! Pure configuration data model mirrored from tint2 17.0.2.
//!
//! Every type here is plain data: no X11, cairo, pango, imlib or pointer
//! types. Runtime state (windows, pixmaps, timers, loaded images, resolved
//! monitor sizes) belongs to the runtime crates, not to the config model.
//!
//! Pointers to backgrounds and gradients in C are represented as indices into
//! [`Config::backgrounds`] and [`Config::gradients`]. Index 0 always exists:
//! it is the built-in fully transparent background and the built-in vertical
//! gradient, matching `default_panel()`.
//!
//! Fields are public so the parser can set them directly.

pub use tint2_core::color::Color;
pub use tint2_core::geometry::BorderSides;

/// C `DEFAULT_FONT` from `panel.h`.
pub const DEFAULT_FONT: &str = "sans 10";

/// C `PanelPosition` bit flags.
///
/// The numeric values are private to this model; only the flag semantics are
/// preserved. Use the associated constants and `|` / `&`:
///
/// ```
/// use tint2_config::Position;
/// let p = Position::CENTER | Position::LEFT;
/// assert!(p.contains(Position::LEFT));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position(u32);

impl Position {
    pub const TOP: Position = Position(1);
    pub const BOTTOM: Position = Position(2);
    pub const LEFT: Position = Position(4);
    pub const RIGHT: Position = Position(8);
    pub const CENTER: Position = Position(16);

    /// Whether every flag in `other` is set in `self`.
    pub const fn contains(self, other: Position) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no flag is set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Position {
    type Output = Position;

    fn bitor(self, rhs: Position) -> Position {
        Position(self.0 | rhs.0)
    }
}

impl std::ops::BitAnd for Position {
    type Output = Position;

    fn bitand(self, rhs: Position) -> Position {
        Position(self.0 & rhs.0)
    }
}

impl std::ops::BitOrAssign for Position {
    fn bitor_assign(&mut self, rhs: Position) {
        self.0 |= rhs.0;
    }
}

impl std::ops::BitAndAssign for Position {
    fn bitand_assign(&mut self, rhs: Position) {
        self.0 &= rhs.0;
    }
}

/// C `Layer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layer {
    #[default]
    Bottom,
    Normal,
    Top,
}

/// C `Strut` (`strut_policy`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StrutPolicy {
    Minimum,
    #[default]
    FollowSize,
    None,
}

/// C `TaskbarMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskbarMode {
    #[default]
    SingleDesktop,
    MultiDesktop,
}

/// C `TaskbarSortMethod`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskbarSort {
    #[default]
    NoSort,
    Center,
    Title,
    Application,
    Lru,
    Mrv,
}

/// C `TaskbarState`, indexing `background` / `background_name` arrays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskbarState {
    #[default]
    Normal,
    Active,
}

impl TaskbarState {
    pub const COUNT: usize = 2;
    pub const ALL: [TaskbarState; Self::COUNT] = [TaskbarState::Normal, TaskbarState::Active];
}

/// C `TaskState`, indexing the task's per-state arrays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskState {
    #[default]
    Normal,
    Active,
    Iconified,
    Urgent,
}

impl TaskState {
    pub const COUNT: usize = 4;
    pub const ALL: [TaskState; Self::COUNT] = [
        TaskState::Normal,
        TaskState::Active,
        TaskState::Iconified,
        TaskState::Urgent,
    ];
}

/// C `Alignment` / `task_align`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
    #[default]
    Left,
    Center,
    Right,
}

/// C `monitor` selections (`panel_monitor`, `systray_monitor`,
/// `execp_monitor`).
///
/// C resolves selections at parse time in `config_get_monitor`:
///
/// * `"all"` -> `-1` (all monitors);
/// * `"primary"` -> the primary monitor index, or 0;
/// * a positive number `n` -> `atoi(n) - 1`, so numeric `"1"` is
///   `MonitorSelection::Index(0)` and `"2"` is
///   `MonitorSelection::Index(1)`;
/// * `"0"`, negative numbers and unmatched names -> `-1` (all).
///
/// [`MonitorSelection::Index`] is **not** the raw numeric value. The Rust
/// model stores the raw config token because `tint2-config` has no monitor
/// list; [`MonitorSelection::from_config_token`] implements this mapping
/// (Task 9/10 must use it or subtract 1 from positive numbers) and
/// [`MonitorSelection::resolve`] resolves names/primary against live
/// monitors. Systray runtime maps the resolved `All`/unmatched value to index
/// 0 (C `MAX(0, config_get_monitor(value))`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MonitorSelection {
    /// `panel_monitor = all` (C `-1`).
    All,
    /// `panel_monitor = primary` (C resolves primary to its index, or 0).
    Primary,
    /// Zero-based monitor index (C `atoi(value) - 1`).
    Index(usize),
    /// Monitor name, matched against the XRandR output names in C.
    Name(String),
}

impl MonitorSelection {
    /// Maps a raw config token like C `config_get_monitor` with no monitor
    /// list available.
    ///
    /// `"all"` is `All`; `"primary"` is `Primary`; a positive integer `n` is
    /// `Index(n - 1)`; `"0"`, negative integers and everything non-numeric
    /// become `All` (numeric zeros/negatives) or `Name` (potential monitor
    /// names, which `resolve` falls back to `All` when unmatched).
    pub fn from_config_token(token: &str) -> MonitorSelection {
        if token == "all" {
            return MonitorSelection::All;
        }
        if token == "primary" {
            return MonitorSelection::Primary;
        }
        match token.parse::<i64>() {
            Ok(value) if value >= 1 => MonitorSelection::Index((value - 1) as usize),
            Ok(_) => MonitorSelection::All,
            Err(_) => MonitorSelection::Name(token.to_owned()),
        }
    }

    /// Resolves `Name` and `Primary` against plain monitor names.
    ///
    /// `monitors[i]` is the list of XRandR names for monitor `i`, and
    /// `primary` is its index when one was reported. Matching C
    /// `config_get_monitor`:
    ///
    /// * `All` stays `All`;
    /// * `Primary` becomes `Index(primary)` or `Index(0)` when no primary was
    ///   reported;
    /// * `Name` becomes `Index(i)` for the first monitor containing the name,
    ///   or `All` when nothing matches;
    /// * `Index(i)` is returned unchanged (bounds are the caller's job).
    pub fn resolve(&self, monitors: &[Vec<String>], primary: Option<usize>) -> MonitorSelection {
        match self {
            MonitorSelection::All => MonitorSelection::All,
            MonitorSelection::Primary => MonitorSelection::Index(primary.unwrap_or(0)),
            MonitorSelection::Name(name) => monitors
                .iter()
                .position(|names| names.iter().any(|candidate| candidate == name))
                .map_or(MonitorSelection::All, MonitorSelection::Index),
            MonitorSelection::Index(index) => MonitorSelection::Index(*index),
        }
    }
}

/// C `SystraySortMethod`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SystraySort {
    Ascending,
    Descending,
    #[default]
    Left2Right,
    Right2Left,
}

/// C `SeparatorStyle`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SeparatorStyle {
    Empty,
    Line,
    #[default]
    Dots,
}

/// C `GradientType` (`radial` is called `GRADIENT_CENTERED` in C).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GradientKind {
    #[default]
    Vertical,
    Horizontal,
    Radial,
}

/// C `Element`: which area a gradient offset is measured against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Element {
    #[default]
    Own,
    Parent,
    Panel,
}

/// C `SizeVariable`: which geometry value a gradient offset uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SizeVariable {
    #[default]
    Width,
    Height,
    Radius,
    Left,
    Right,
    Top,
    Bottom,
    CenterX,
    CenterY,
}

/// C `MouseAction` from `common.h`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseAction {
    #[default]
    None,
    Close,
    Toggle,
    Iconify,
    Shade,
    ToggleIconify,
    MaximizeRestore,
    Maximize,
    Restore,
    DesktopLeft,
    DesktopRight,
    NextTask,
    PrevTask,
}

impl MouseAction {
    /// Parses one C `get_action` token (`src/config.c`). This is the single
    /// string table shared by the config parser and the runtime dispatcher.
    ///
    /// `maximize` and `restore` are enum-only: C's `get_action` does not
    /// accept them, so they return `None` here.
    pub fn from_config_str(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "close" => Some(Self::Close),
            "toggle" => Some(Self::Toggle),
            "iconify" => Some(Self::Iconify),
            "shade" => Some(Self::Shade),
            "toggle_iconify" => Some(Self::ToggleIconify),
            "maximize_restore" => Some(Self::MaximizeRestore),
            "desktop_left" => Some(Self::DesktopLeft),
            "desktop_right" => Some(Self::DesktopRight),
            "next_task" => Some(Self::NextTask),
            "prev_task" => Some(Self::PrevTask),
            _ => None,
        }
    }
}

/// C `MouseState`, indexing `Background::gradient_ids`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseState {
    #[default]
    Normal,
    Over,
    Down,
}

impl MouseState {
    pub const COUNT: usize = 3;
}

/// C `(alpha, saturation, brightness)` triples, in the 0-100 unit used by the
/// `*_icon_asb` and `mouse_*_icon_asb` config keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asb {
    pub alpha: i32,
    pub saturation: i32,
    pub brightness: i32,
}

impl Asb {
    pub const fn new(alpha: i32, saturation: i32, brightness: i32) -> Self {
        Asb {
            alpha,
            saturation,
            brightness,
        }
    }
}

/// C `Background`: colors for the three mouse states, the border geometry and
/// optional gradient references.
///
/// The C `GradientClass *gradients[MOUSE_STATE_COUNT]` pointers become
/// `Option<usize>` indices into [`Config::gradients`]; `None` means no
/// gradient.
#[derive(Clone, Debug, PartialEq)]
pub struct Background {
    /// Normal fill color.
    pub fill: Color,
    /// Normal border color.
    pub border: Color,
    /// Hover fill color (inherits `fill` when unset).
    pub fill_hover: Color,
    /// Hover border color (inherits `border` when unset).
    pub border_hover: Color,
    /// Pressed fill color (inherits `fill_hover` when unset).
    pub fill_pressed: Color,
    /// Pressed border color (inherits `border_hover` when unset).
    pub border_pressed: Color,
    /// `background_color_hover` was explicitly configured.
    pub fill_hover_set: bool,
    /// `border_color_hover` was explicitly configured.
    pub border_hover_set: bool,
    /// `background_color_pressed` was explicitly configured.
    pub fill_pressed_set: bool,
    /// `border_color_pressed` was explicitly configured.
    pub border_pressed_set: bool,
    /// Border sides enabled by `border_sides`.
    pub border_mask: BorderSides,
    /// Border width in pixels.
    pub border_width: i32,
    /// Corner radius in pixels.
    pub radius: i32,
    /// Gradient index per [`MouseState`] (normal, over, down).
    ///
    /// C does **not** inherit gradient IDs when finalizing hover/pressed
    /// colors (`config.c` only copies colors), so an unset state stays
    /// `None` = "no gradient". Do not add gradient inheritance.
    pub gradient_ids: [Option<usize>; MouseState::COUNT],
    /// 0.0-1.0 weight used to tint the fill with the content color.
    pub fill_content_tint_weight: f64,
    /// 0.0-1.0 weight used to tint the border with the content color.
    pub border_content_tint_weight: f64,
}

impl Background {
    /// Builds a cheap, deterministic single-color background for tests and
    /// render helpers.
    ///
    /// The `fill` color is used for normal, hover and pressed states, the
    /// border is [`Color::TRANSPARENT`], every border side is enabled, the
    /// radius is 0, no gradient is referenced and content tinting is disabled.
    /// This is a test/render helper, not part of the C config model.
    pub fn test_solid(fill: Color, border_width: i32) -> Background {
        Background {
            fill,
            border: Color::TRANSPARENT,
            fill_hover: fill,
            border_hover: Color::TRANSPARENT,
            fill_pressed: fill,
            border_pressed: Color::TRANSPARENT,
            fill_hover_set: false,
            border_hover_set: false,
            fill_pressed_set: false,
            border_pressed_set: false,
            border_mask: BorderSides::ALL,
            border_width,
            radius: 0,
            gradient_ids: [None; MouseState::COUNT],
            fill_content_tint_weight: 0.0,
            border_content_tint_weight: 0.0,
        }
    }
}

/// C `ColorStop`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColorStop {
    pub color: Color,
    /// Offset in 0.0-1.0, parsed from the `color_stop` percentage.
    pub offset: f64,
}

/// C `Offset`.
///
/// `constant` is `Some(value)` for a constant offset and `None` for one
/// relative to an area geometry value, mirroring C's
/// `gboolean constant` + `constant_value`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Offset {
    pub constant: Option<f64>,
    pub element: Element,
    pub variable: SizeVariable,
    pub multiplier: f64,
}

/// C `ControlPoint` (`GradientClass::from` / `to`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControlPoint {
    pub offsets_x: Vec<Offset>,
    pub offsets_y: Vec<Offset>,
    /// Only used by radial (C "centered") gradients.
    pub offsets_r: Vec<Offset>,
}

/// C `GradientClass`.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub start_color: Color,
    pub end_color: Color,
    /// Extra `color_stop` entries between the start and end colors.
    pub stops: Vec<ColorStop>,
    pub from: ControlPoint,
    pub to: ControlPoint,
}

impl Gradient {
    /// Builds the default [`GradientKind::Vertical`] gradient with the given
    /// start/end colors and no extra color stops.
    ///
    /// The control points are [`Gradient::new`] defaults (top to bottom of the
    /// area). This is a test/render helper, not part of the C config model.
    pub fn test_vertical(start: Color, end: Color) -> Gradient {
        let mut gradient = Gradient::new(GradientKind::Vertical);
        gradient.start_color = start;
        gradient.end_color = end;
        gradient
    }
}

/// C `Panel` config fields (the `Area` part is flattened into these fields).
#[derive(Clone, Debug, PartialEq)]
pub struct PanelConfig {
    /// `panel_items`, e.g. `"TLBC"`. Empty before parsing; `finalize` turns a
    /// legacy empty value into `"T"`.
    pub items: String,
    /// `panel_size` width token. Raw config value forever: percentages remain
    /// percentages (`100` + [`Self::fractional_width`]); [`Self::resolve_size`]
    /// converts to pixels per monitor.
    pub width: i32,
    /// `panel_size` height token. Raw config value forever; see
    /// [`Self::width`].
    pub height: i32,
    /// Width token was given as a percentage.
    pub fractional_width: bool,
    /// Height token was given as a percentage.
    pub fractional_height: bool,
    /// `panel_margin` x.
    pub margin_x: i32,
    /// `panel_margin` y.
    pub margin_y: i32,
    /// `panel_padding` left/right.
    pub padding_xlr: i32,
    /// `panel_padding` vertical.
    pub padding_y: i32,
    /// `panel_padding` spacing between children.
    pub padding_x: i32,
    /// `panel_background_id`, index into [`Config::backgrounds`].
    pub background: usize,
    /// `panel_position`, a combination of the [`Position`] flags.
    pub position: Position,
    /// `panel_position` horizontal/vertical mode.
    pub horizontal: bool,
    /// `panel_monitor`.
    pub monitor: MonitorSelection,
    /// `panel_layer`.
    pub layer: Layer,
    /// `panel_dock`.
    pub dock: bool,
    /// `panel_pivot_struts`.
    pub pivot_struts: bool,
    /// `panel_window_name`.
    pub window_name: String,
    /// `wm_menu`.
    pub wm_menu: bool,
    /// `autohide`.
    pub autohide: bool,
    /// `autohide_show_timeout` in milliseconds.
    pub autohide_show_ms: i32,
    /// `autohide_hide_timeout` in milliseconds.
    pub autohide_hide_ms: i32,
    /// `autohide_height` in pixels (width for vertical panels).
    pub autohide_height: i32,
    /// `panel_shrink`.
    pub shrink: bool,
    /// `strut_policy`.
    pub strut_policy: StrutPolicy,
    /// `font_shadow`.
    pub font_shadow: bool,
    /// `mouse_effects`.
    pub mouse_effects: bool,
    /// `mouse_hover_icon_asb`.
    pub mouse_over_asb: Asb,
    /// `mouse_pressed_icon_asb`.
    pub mouse_pressed_asb: Asb,
    /// `disable_transparency` (C stores it on the server struct).
    pub disable_transparency: bool,
    /// `scale_relative_to_dpi`.
    pub scale_dpi_ref: f64,
    /// `scale_relative_to_screen_height`.
    pub scale_screen_ref: f64,
    /// `urgent_nb_of_blink`.
    pub urgent_blink_count: i32,
    /// Parser bookkeeping: `panel_position` was present in the config.
    ///
    /// C uses the static `read_panel_position` for this; `finalize` needs the
    /// bit to reproduce "no panel_position -> bottom, horizontal".
    pub position_set: bool,
    /// Parser bookkeeping: `panel_items` was present in the config, or
    /// [`crate::Config::finalize`] applied the legacy `T` prepend.
    ///
    /// C uses `new_config_file` for this before finalization; after
    /// finalization the flag means "the legacy default was already applied".
    /// The writer (Task 10b) must key off [`Self::items`], never this flag.
    pub items_set: bool,
}

/// C `GlobalTaskbar` plus the taskbarname globals.
///
/// Parser contract: call [`TaskbarConfig::set_background_id`] /
/// [`TaskbarConfig::set_background_name_id`] instead of assigning the arrays
/// directly. These encode C's immediate normal→active copy: the first
/// `taskbar_background_id` also fills ACTIVE, so two normal keys
/// (`= 2` then `= 3`) yield `[3, 2]`, not `[3, 3]`.
///
/// `Config::finalize` still applies the C `init_taskbar_panel` fallback for
/// programmatically built configs (normal unset -> both 0; normal set and
/// active unset -> copy normal), and is idempotent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskbarConfig {
    /// `taskbar_mode`.
    pub mode: TaskbarMode,
    /// `taskbar_distribute_size`.
    pub distribute_size: bool,
    /// `taskbar_hide_inactive_tasks`.
    pub hide_inactive_tasks: bool,
    /// `taskbar_hide_different_monitor`.
    pub hide_different_monitor: bool,
    /// `taskbar_hide_different_desktop`.
    pub hide_different_desktop: bool,
    /// `taskbar_hide_if_empty`.
    pub hide_if_empty: bool,
    /// `taskbar_always_show_all_desktop_tasks`.
    pub always_show_all_desktop_tasks: bool,
    /// `taskbar_sort_order`.
    pub sort: TaskbarSort,
    /// `task_align`.
    pub alignment: Alignment,
    /// `taskbar_padding` left/right.
    pub padding_xlr: i32,
    /// `taskbar_padding` vertical.
    pub padding_y: i32,
    /// `taskbar_padding` spacing between children.
    pub padding_x: i32,
    /// `taskbar_background_id` / `taskbar_active_background_id`, indexed by
    /// [`TaskbarState`].
    pub background: [usize; TaskbarState::COUNT],
    /// `taskbar_name_background_id` / `taskbar_name_active_background_id`.
    pub background_name: [usize; TaskbarState::COUNT],
    /// Bits of [`Self::background`] assigned: bit 0 = `taskbar_background_id`
    /// (normal); bit 1 = active assigned, either explicitly by
    /// `taskbar_active_background_id` or by the first-normal implicit copy in
    /// [`Self::set_background_id`].
    pub background_mask: u8,
    /// Bits of [`Self::background_name`] assigned: bit 0 =
    /// `taskbar_name_background_id` (normal); bit 1 = active assigned, either
    /// explicitly by `taskbar_name_active_background_id` or by the
    /// first-normal implicit copy in [`Self::set_background_name_id`].
    pub background_name_mask: u8,
    /// `taskbar_name*` options.
    pub name: TaskbarNameConfig,
}

impl TaskbarConfig {
    /// Applies C's `taskbar_background_id` / `taskbar_active_background_id`
    /// semantics: set `state`, mark it configured, and for `Normal` copy the
    /// value to `Active` while `Active` is still unset. A later `Normal`
    /// therefore only updates `Normal` (`2` then `3` -> `[3, 2]`).
    pub fn set_background_id(&mut self, state: TaskbarState, id: usize) {
        self.background[state as usize] = id;
        self.background_mask |= 1 << (state as usize);
        let active = TaskbarState::Active as usize;
        if state == TaskbarState::Normal && self.background_mask & (1 << active) == 0 {
            self.background[active] = id;
            self.background_mask |= 1 << active;
        }
    }

    /// Same as [`Self::set_background_id`] for `taskbar_name_background_id` /
    /// `taskbar_name_active_background_id`.
    pub fn set_background_name_id(&mut self, state: TaskbarState, id: usize) {
        self.background_name[state as usize] = id;
        self.background_name_mask |= 1 << (state as usize);
        let active = TaskbarState::Active as usize;
        if state == TaskbarState::Normal && self.background_name_mask & (1 << active) == 0 {
            self.background_name[active] = id;
            self.background_name_mask |= 1 << active;
        }
    }
}

/// C `taskbarname.h` globals and the name `Area` config fields.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskbarNameConfig {
    /// `taskbar_name`.
    pub enabled: bool,
    /// `taskbar_name_padding` left/right.
    pub padding_xlr: i32,
    /// `taskbar_name_padding` vertical.
    pub padding_y: i32,
    /// Spacing (same value as `padding_xlr` in C).
    pub padding_x: i32,
    /// `taskbar_name_font`; raw Pango font string.
    pub font: Option<String>,
    /// A font was explicitly configured.
    pub has_font: bool,
    /// `taskbar_name_font_color`.
    pub font_color: Color,
    /// `taskbar_name_active_font_color`.
    pub active_font_color: Color,
}

/// C `GlobalTask` (config fields only).
///
/// Per-state arrays are indexed by [`TaskState`]. A mask bit is set when the
/// corresponding `task_*` key was present; `finalize` fills the unset states
/// from `Normal` (and `Urgent` from `Active`) like `init_taskbar_panel`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskConfig {
    /// `task_text`.
    pub text: bool,
    /// `task_icon`.
    pub icon: bool,
    /// `task_centered`.
    pub centered: bool,
    /// `task_maximum_size` width.
    pub maximum_width: i32,
    /// `task_maximum_size` height.
    pub maximum_height: i32,
    /// `task_padding` left/right.
    pub padding_xlr: i32,
    /// `task_padding` vertical.
    pub padding_y: i32,
    /// `task_padding` spacing.
    pub padding_x: i32,
    /// `task_font`; raw Pango font string.
    pub font: Option<String>,
    /// A font was explicitly configured.
    pub has_font: bool,
    /// `task[_*]_font_color` per state.
    pub font_color: [Color; TaskState::COUNT],
    /// Bits of `font_color` explicitly configured.
    pub font_color_mask: u8,
    /// `task[_*]_icon_asb` per state.
    pub icon_asb: [Asb; TaskState::COUNT],
    /// Bits of `icon_asb` explicitly configured.
    pub asb_mask: u8,
    /// `task[_*]_background_id` per state.
    pub background: [usize; TaskState::COUNT],
    /// Bits of `background` explicitly configured.
    pub background_mask: u8,
    /// A task background has a non-zero content tint weight (C
    /// `has_content_tint`).
    pub has_content_tint: bool,
    /// `task_tooltip` (legacy `tooltip`).
    pub tooltip: bool,
    /// `task_thumbnail`.
    pub thumbnail: bool,
    /// `task_thumbnail_size`; 0 until `finalize` applies the 210 default.
    pub thumbnail_width: i32,
}

/// C `Systray` config fields plus the systray globals.
#[derive(Clone, Debug, PartialEq)]
pub struct SystrayConfig {
    /// `systray_padding` left/right.
    pub padding_xlr: i32,
    /// `systray_padding` vertical.
    pub padding_y: i32,
    /// `systray_padding` spacing.
    pub padding_x: i32,
    /// `systray_background_id`.
    pub background: usize,
    /// `systray_sort`.
    pub sort: SystraySort,
    /// `systray_icon_size`.
    pub icon_size: i32,
    /// `systray_icon_asb`.
    pub icon_asb: Asb,
    /// Raw `systray_monitor` selection.
    ///
    /// C resolves this at parse time in `config_get_monitor`; the Rust model
    /// stores the raw value because `tint2-config` has no monitor list.
    /// Runtime resolves with [`MonitorSelection::resolve`] and maps `All` or
    /// an unmatched name to index 0 (C `MAX(0, config_get_monitor(value))`);
    /// a resolved index `>=` the panel count also maps to panel 0 (C
    /// `systray_on_monitor`).
    /// Default: `Index(0)` (C `systray_monitor` zero-init).
    pub monitor: MonitorSelection,
    /// `systray_name_filter` regular expression source.
    pub name_filter: Option<String>,
}

/// C `Launcher` config fields plus launcher globals.
#[derive(Clone, Debug, PartialEq)]
pub struct LauncherConfig {
    /// `launcher_padding` left/right.
    pub padding_xlr: i32,
    /// `launcher_padding` vertical.
    pub padding_y: i32,
    /// `launcher_padding` spacing.
    pub padding_x: i32,
    /// `launcher_background_id`.
    pub background: usize,
    /// `launcher_icon_background_id`.
    pub icon_background: usize,
    /// `launcher_icon_size`.
    pub icon_size: i32,
    /// Explicit `launcher_item_app` entries only. Files discovered from
    /// [`Self::apps_dirs`] are expanded later by the launcher runtime
    /// (subdirectories first, natural case-insensitive sort).
    pub item_apps: Vec<String>,
    /// `launcher_apps_dir` paths expanded by the launcher runtime.
    pub apps_dirs: Vec<String>,
    /// `launcher_icon_theme`.
    pub icon_theme: Option<String>,
    /// `launcher_icon_theme_override`.
    pub icon_theme_override: bool,
    /// `launcher_icon_asb`.
    pub icon_asb: Asb,
    /// `launcher_tooltip`.
    pub tooltip: bool,
}

/// C `clock.h` globals plus the clock `Area` config fields.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClockConfig {
    /// `time1_format`.
    pub time1_format: Option<String>,
    /// `time1_timezone`.
    pub time1_timezone: Option<String>,
    /// `time2_format`.
    pub time2_format: Option<String>,
    /// `time2_timezone`.
    pub time2_timezone: Option<String>,
    /// `clock_tooltip`.
    pub tooltip_format: Option<String>,
    /// `clock_tooltip_timezone`.
    pub tooltip_timezone: Option<String>,
    /// `time1_font`; raw Pango font string.
    pub time1_font: Option<String>,
    /// `time1_font` was explicitly configured.
    pub time1_has_font: bool,
    /// `time2_font`; raw Pango font string.
    pub time2_font: Option<String>,
    /// `time2_font` was explicitly configured.
    pub time2_has_font: bool,
    /// `clock_font_color`.
    pub font_color: Color,
    /// `clock_padding` left/right.
    pub padding_xlr: i32,
    /// `clock_padding` vertical.
    pub padding_y: i32,
    /// `clock_padding` spacing.
    pub padding_x: i32,
    /// `clock_background_id`.
    pub background: usize,
    pub lclick_command: Option<String>,
    pub mclick_command: Option<String>,
    pub rclick_command: Option<String>,
    pub uwheel_command: Option<String>,
    pub dwheel_command: Option<String>,
}

/// C `battery.h` globals plus the battery `Area` config fields.
#[derive(Clone, Debug, PartialEq)]
pub struct BatteryConfig {
    /// `bat1_format`.
    pub bat1_format: Option<String>,
    /// `bat2_format`.
    pub bat2_format: Option<String>,
    /// `bat1_font`; raw Pango font string.
    pub bat1_font: Option<String>,
    /// `bat1_font` was explicitly configured.
    pub bat1_has_font: bool,
    /// `bat2_font`; raw Pango font string.
    pub bat2_font: Option<String>,
    /// `bat2_font` was explicitly configured.
    pub bat2_has_font: bool,
    /// `battery_font_color`.
    pub font_color: Color,
    /// `battery_padding` left/right.
    pub padding_xlr: i32,
    /// `battery_padding` vertical.
    pub padding_y: i32,
    /// `battery_padding` spacing.
    pub padding_x: i32,
    /// `battery_background_id`.
    pub background: usize,
    /// `battery_hide`; C maps 0 to 101.
    pub percentage_hide: i32,
    /// `battery_tooltip`.
    pub tooltip: bool,
    /// `battery_low_status` (clamped to 0-100 by the parser).
    pub low_status: i8,
    /// `battery_low_cmd`.
    pub low_cmd: Option<String>,
    /// `battery_full_cmd`.
    pub full_cmd: Option<String>,
    /// `ac_connected_cmd`.
    pub ac_connected_cmd: Option<String>,
    /// `ac_disconnected_cmd`.
    pub ac_disconnected_cmd: Option<String>,
    pub lclick_command: Option<String>,
    pub mclick_command: Option<String>,
    pub rclick_command: Option<String>,
    pub uwheel_command: Option<String>,
    pub dwheel_command: Option<String>,
}

/// C `Tooltip` config fields.
#[derive(Clone, Debug, PartialEq)]
pub struct TooltipConfig {
    /// `tooltip_font`; raw Pango font string.
    pub font: Option<String>,
    /// A font was explicitly configured.
    pub has_font: bool,
    /// `tooltip_font_color`.
    pub font_color: Color,
    /// `tooltip_background_id`.
    pub background: usize,
    /// `tooltip_padding` horizontal.
    pub padding_x: i32,
    /// `tooltip_padding` vertical.
    pub padding_y: i32,
    /// `tooltip_show_timeout` in milliseconds.
    pub show_timeout_ms: i32,
    /// `tooltip_hide_timeout` in milliseconds.
    pub hide_timeout_ms: i32,
}

/// C `ExecpBackend` config fields for one `execp = new` item.
///
/// Command output buffers, timers, child processes and loaded icons are
/// runtime state and are intentionally absent.
#[derive(Clone, Debug, PartialEq)]
pub struct ExecpConfig {
    /// `execp_name` (C limits it to 20 bytes).
    pub name: String,
    /// `execp_command`.
    pub command: Option<String>,
    /// `execp_interval` in seconds.
    pub interval: i32,
    /// Raw `execp_monitor` selection.
    ///
    /// C resolves this at parse time in `config_get_monitor` (default `-1`,
    /// meaning every panel); the Rust model stores the raw value because
    /// `tint2-config` has no monitor list. Runtime resolves with
    /// [`MonitorSelection::resolve`]. Default: [`MonitorSelection::All`].
    pub monitor: MonitorSelection,
    /// `execp_has_icon`.
    pub has_icon: bool,
    /// `execp_cache_icon`.
    pub cache_icon: bool,
    /// `execp_icon_w`.
    pub icon_w: i32,
    /// `execp_icon_h`.
    pub icon_h: i32,
    /// `execp_tooltip` was configured.
    pub has_user_tooltip: bool,
    /// `execp_tooltip`.
    pub tooltip: Option<String>,
    /// `execp_centered`.
    pub centered: bool,
    /// `execp_font`; raw Pango font string.
    pub font: Option<String>,
    /// A font was explicitly configured.
    pub has_font: bool,
    /// `execp_font_color`.
    pub font_color: Color,
    /// `execp_continuous`.
    pub continuous: i32,
    /// `execp_markup`.
    pub has_markup: bool,
    pub lclick_command: Option<String>,
    pub mclick_command: Option<String>,
    pub rclick_command: Option<String>,
    pub uwheel_command: Option<String>,
    pub dwheel_command: Option<String>,
    /// `execp_padding` left/right.
    pub padding_xlr: i32,
    /// `execp_padding` vertical.
    pub padding_y: i32,
    /// `execp_padding` spacing.
    pub padding_x: i32,
    /// `execp_background_id`.
    pub background: usize,
}

/// C `ButtonBackend` config fields for one `button = new` item.
///
/// Frontend state (loaded icons, computed text/icon rectangles) is runtime
/// state and is intentionally absent.
#[derive(Clone, Debug, PartialEq)]
pub struct ButtonConfig {
    /// `button_icon`; `~` is expanded by the parser.
    pub icon_name: Option<String>,
    /// `button_text`.
    pub text: Option<String>,
    /// `button_tooltip`.
    pub tooltip: Option<String>,
    /// `button_centered`.
    pub centered: bool,
    /// `button_max_icon_size`.
    pub max_icon_size: i32,
    /// `button_font`; raw Pango font string.
    pub font: Option<String>,
    /// A font was explicitly configured.
    pub has_font: bool,
    /// `button_font_color`.
    pub font_color: Color,
    pub lclick_command: Option<String>,
    pub mclick_command: Option<String>,
    pub rclick_command: Option<String>,
    pub uwheel_command: Option<String>,
    pub dwheel_command: Option<String>,
    /// `button_padding` left/right.
    pub padding_xlr: i32,
    /// `button_padding` vertical.
    pub padding_y: i32,
    /// `button_padding` spacing.
    pub padding_x: i32,
    /// `button_background_id`.
    pub background: usize,
}

/// C `Separator` config fields. The `length` member is computed at runtime
/// from the panel geometry and is intentionally absent.
#[derive(Clone, Debug, PartialEq)]
pub struct SeparatorConfig {
    /// `separator_style`.
    pub style: SeparatorStyle,
    /// `separator_color`.
    pub color: Color,
    /// `separator_size` (line thickness).
    pub thickness: i32,
    /// `separator_padding` left/right.
    pub padding_xlr: i32,
    /// `separator_padding` vertical.
    pub padding_y: i32,
    /// `separator_padding` spacing.
    pub padding_x: i32,
    /// `separator_background_id`.
    pub background: usize,
}

/// C `mouse_*` globals.
#[derive(Clone, Debug, PartialEq)]
pub struct MouseConfig {
    /// `mouse_left`.
    pub left: MouseAction,
    /// `mouse_middle`.
    pub middle: MouseAction,
    /// `mouse_right`.
    pub right: MouseAction,
    /// `mouse_scroll_up`.
    pub scroll_up: MouseAction,
    /// `mouse_scroll_down`.
    pub scroll_down: MouseAction,
    /// C `mouse_tilt_left`; no config key exists, so always `None`.
    pub tilt_left: MouseAction,
    /// C `mouse_tilt_right`; no config key exists, so always `None`.
    pub tilt_right: MouseAction,
}

/// The complete tint2 configuration.
///
/// Construct it with [`Config::default_tint2`], let the parser fill fields,
/// then call [`Config::finalize`] for post-parse defaults. `finalize` takes
/// the reference monitor dimensions (task maximum-size fallbacks);
/// [`PanelConfig::resolve_size`] converts the raw `panel_size` tokens per
/// monitor in the runtime.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub backgrounds: Vec<Background>,
    pub gradients: Vec<Gradient>,
    pub panel: PanelConfig,
    pub taskbar: TaskbarConfig,
    pub task: TaskConfig,
    pub systray: SystrayConfig,
    pub launcher: LauncherConfig,
    pub clock: ClockConfig,
    pub battery: BatteryConfig,
    pub tooltip: TooltipConfig,
    pub execps: Vec<ExecpConfig>,
    pub buttons: Vec<ButtonConfig>,
    pub separators: Vec<SeparatorConfig>,
    pub mouse: MouseConfig,
    /// `scale_relative_to_dpi`.
    pub ui_scale_dpi_ref: f64,
    /// `scale_relative_to_screen_height`.
    pub ui_scale_monitor_size_ref: f64,
    /// `startup_notifications`.
    pub startup_notifications: bool,
}
