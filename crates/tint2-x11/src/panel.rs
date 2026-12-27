//! Panel window creation, EWMH properties and struts, ported from
//! `tint2/src/panel.c` (`set_panel_properties`, `set_panel_layer`,
//! `update_strut`, `set_panel_window_geometry`) and the atoms interned by
//! `tint2/src/util/server.c`.

use std::ops::{BitAnd, BitOr, BitOrAssign};

use x11rb::connection::Connection as _;
use x11rb::properties::{WmSizeHints, WmSizeHintsSpecification};
use x11rb::protocol::xproto::{
    AtomEnum, Colormap, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, Pixmap,
    Window, WindowClass,
};

use crate::{Monitor, VisualInfo, X11, X11Error, get_monitors};

/// `ALL_DESKTOPS` from `util/common.h`: the panel is shown on every desktop.
pub const ALL_DESKTOPS: u32 = 0xffff_ffff;

/// XDND protocol version written to the `XdndAware` property.
pub const XDND_VERSION: u32 = 4;

/// Panel position, with the exact values of C's `PanelPosition` enum.
///
/// `LEFT`, `RIGHT`, `CENTER`, `TOP` and `BOTTOM` can be combined with
/// [`BitOr`], like the C bitmask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelPosition(u8);

impl PanelPosition {
    /// No position flag; used when converting the config bitmask.
    pub const EMPTY: Self = Self(0x00);
    pub const LEFT: Self = Self(0x01);
    pub const RIGHT: Self = Self(0x02);
    pub const CENTER: Self = Self(0x04);
    pub const TOP: Self = Self(0x08);
    pub const BOTTOM: Self = Self(0x10);

    /// The raw bitmask, as stored in C.
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// True when every bit of `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for PanelPosition {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for PanelPosition {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for PanelPosition {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

/// C's `Layer` enum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Bottom,
    Normal,
    Top,
}

/// C's `Strut` enum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrutPolicy {
    Minimum,
    FollowSize,
    None,
}

/// The resolved panel rectangle and positioning flags, equivalent to the
/// fields `Panel` gets from `panel_compute_size`/`panel_compute_position`.
///
/// All coordinates are absolute root-window coordinates, as in C (`posx`,
/// `posy`, `area.width`, `area.height`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelPlacement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub margin_x: i32,
    pub margin_y: i32,
    pub hidden_width: i32,
    pub hidden_height: i32,
    pub position: PanelPosition,
    pub horizontal: bool,
    /// C's global `panel_autohide`. Controls whether a hidden FollowSize panel
    /// reserves its hidden thickness in [`compute_struts`].
    pub autohide: bool,
    pub pivot_struts: bool,
    pub monitor: usize,
}

impl PanelPlacement {
    /// A full-width bottom panel on a `monitor_width` x `monitor_height`
    /// monitor, used by the tooltip geometry tests.
    pub fn test_bottom(monitor_width: i32, monitor_height: i32, panel_height: i32) -> Self {
        Self::test_horizontal(
            monitor_width,
            monitor_height,
            panel_height,
            PanelPosition::BOTTOM | PanelPosition::CENTER,
            monitor_height - panel_height,
        )
    }

    /// A full-width top panel on a `monitor_width` x `monitor_height` monitor,
    /// used by the tooltip geometry tests.
    pub fn test_top(monitor_width: i32, monitor_height: i32, panel_height: i32) -> Self {
        Self::test_horizontal(
            monitor_width,
            monitor_height,
            panel_height,
            PanelPosition::TOP | PanelPosition::CENTER,
            0,
        )
    }

    fn test_horizontal(
        monitor_width: i32,
        _monitor_height: i32,
        panel_height: i32,
        position: PanelPosition,
        y: i32,
    ) -> Self {
        Self {
            x: 0,
            y,
            width: monitor_width,
            height: panel_height,
            margin_x: 0,
            margin_y: 0,
            hidden_width: monitor_width,
            hidden_height: panel_height,
            position,
            horizontal: true,
            autohide: false,
            pivot_struts: false,
            monitor: 0,
        }
    }
}

/// Everything [`create_panel_window`] needs to create and describe one panel.
#[derive(Clone, Debug)]
pub struct PanelWindowSpec<'a> {
    pub placement: &'a PanelPlacement,
    pub monitor: &'a Monitor,
    pub name: &'a str,
    pub layer: Layer,
    pub dock: bool,
    pub strut_policy: StrutPolicy,
    /// The effective `panel_autohide` flag used for `WM_NORMAL_HINTS`; normally
    /// equal to [`PanelPlacement::autohide`].
    pub autohide: bool,
    pub snapshot: bool,
    pub depth: u8,
    pub visual: VisualInfo,
    pub colormap: Colormap,
    pub event_mask: u32,
}

/// A created panel window and, in snapshot mode, its temporary render pixmap.
///
/// The caller owns both X resources: free `temp_pixmap` with `FreePixmap` and
/// destroy `window` when the panel goes away.
#[derive(Debug)]
pub struct PanelWindow {
    pub window: Window,
    pub temp_pixmap: Option<Pixmap>,
}

// Indexes of C's `struts[]` array.
const STRUT_LEFT: usize = 0;
const STRUT_RIGHT: usize = 1;
const STRUT_TOP: usize = 2;
const STRUT_BOTTOM: usize = 3;
const STRUT_LEFT_Y1: usize = 4;
const STRUT_LEFT_Y2: usize = 5;
const STRUT_RIGHT_Y1: usize = 6;
const STRUT_RIGHT_Y2: usize = 7;
const STRUT_TOP_X1: usize = 8;
const STRUT_TOP_X2: usize = 9;
const STRUT_BOTTOM_X1: usize = 10;
const STRUT_BOTTOM_X2: usize = 11;

// XWMHints flag bits (ICCCM) and WithdrawnState (0).
const INPUT_HINT: u32 = 1;
const STATE_HINT: u32 = 2;
const ICON_WINDOW_HINT: u32 = 8;
const WINDOW_GROUP_HINT: u32 = 64;

/// Computes `_NET_WM_STRUT_PARTIAL`, exactly like C's `update_strut`.
///
/// `screen_w`/`screen_h` are the root window size. With
/// [`StrutPolicy::None`] the result is all zeros; the caller must delete both
/// strut properties instead of writing it.
pub fn compute_struts(
    p: &PanelPlacement,
    monitor: &Monitor,
    screen_w: u16,
    screen_h: u16,
    policy: StrutPolicy,
    is_hidden: bool,
) -> [u32; 12] {
    let mut struts = [0u32; 12];
    if policy == StrutPolicy::None {
        return struts;
    }

    let minimum_or_hidden = policy == StrutPolicy::Minimum
        || (policy == StrutPolicy::FollowSize && p.autohide && is_hidden);
    let screen_w = i64::from(screen_w);
    let screen_h = i64::from(screen_h);
    let monitor_x = i64::from(monitor.x);
    let monitor_y = i64::from(monitor.y);
    let monitor_w = i64::from(monitor.width);
    let monitor_h = i64::from(monitor.height);
    let x = i64::from(p.x);
    let y = i64::from(p.y);
    let width = i64::from(p.width);
    let height = i64::from(p.height);

    if p.horizontal ^ p.pivot_struts {
        let mut thickness = height + i64::from(p.margin_y);
        if minimum_or_hidden {
            thickness = i64::from(p.hidden_height);
        }
        if p.position.contains(PanelPosition::TOP) {
            struts[STRUT_TOP] = (thickness + monitor_y) as u32;
            struts[STRUT_TOP_X1] = x as u32;
            struts[STRUT_TOP_X2] = (x + width - 1) as u32;
        } else {
            struts[STRUT_BOTTOM] = (thickness + screen_h - monitor_y - monitor_h) as u32;
            struts[STRUT_BOTTOM_X1] = x as u32;
            struts[STRUT_BOTTOM_X2] = (x + width - 1) as u32;
        }
    } else {
        let mut thickness = width + i64::from(p.margin_x);
        if minimum_or_hidden {
            thickness = i64::from(p.hidden_width);
        }
        if p.position.contains(PanelPosition::LEFT) {
            struts[STRUT_LEFT] = (thickness + monitor_x) as u32;
            struts[STRUT_LEFT_Y1] = y as u32;
            struts[STRUT_LEFT_Y2] = (y + height - 1) as u32;
        } else {
            struts[STRUT_RIGHT] = (thickness + screen_w - monitor_x - monitor_w) as u32;
            struts[STRUT_RIGHT_Y1] = y as u32;
            struts[STRUT_RIGHT_Y2] = (y + height - 1) as u32;
        }
    }
    struts
}

/// Sets every panel property from C's `set_panel_properties`, then applies
/// struts, normal size hints and the visible geometry.
///
/// The caller maps the window afterwards (except in snapshot mode); C does the
/// same in `init_panel`, after `set_panel_properties`.
pub fn set_panel_properties(
    x11: &X11,
    win: Window,
    spec: &PanelWindowSpec<'_>,
) -> Result<(), X11Error> {
    let p = spec.placement;

    // XStoreName / XSetIconName: legacy STRING properties.
    x11.set_property_bytes(
        win,
        x11.atoms.wm_name,
        AtomEnum::STRING.into(),
        spec.name.as_bytes(),
    )?;
    // XSetIconName writes WM_ICON_NAME, a predefined atom and distinct from
    // _NET_WM_ICON_NAME.
    x11.set_property_bytes(
        win,
        AtomEnum::WM_ICON_NAME.into(),
        AtomEnum::STRING.into(),
        spec.name.as_bytes(),
    )?;

    // XChangeProperty(..., UTF8_STRING, 8, name, len)
    let utf8_name = String::from_utf8_lossy(spec.name.as_bytes());
    x11.set_property_bytes(
        win,
        x11.atoms.net_wm_name,
        x11.atoms.utf8_string,
        utf8_name.as_bytes(),
    )?;
    x11.set_property_bytes(
        win,
        x11.atoms.net_wm_icon_name,
        x11.atoms.utf8_string,
        utf8_name.as_bytes(),
    )?;

    x11.set_property_u32(
        win,
        x11.atoms.net_wm_pid,
        AtomEnum::CARDINAL.into(),
        &[std::process::id()],
    )?;

    // Dock
    x11.set_property_u32(
        win,
        x11.atoms.net_wm_window_type,
        AtomEnum::ATOM.into(),
        &[x11.atoms.net_wm_window_type_dock],
    )?;

    // place_panel_all_desktops
    x11.set_property_u32(
        win,
        x11.atoms.net_wm_desktop,
        AtomEnum::CARDINAL.into(),
        &[ALL_DESKTOPS],
    )?;
    set_panel_layer(x11, win, spec.layer)?;

    // XWMHints: InputHint always; dock adds IconWindow, WindowGroup and
    // WithdrawnState so Openbox/Fluxbox place the panel in their dock.
    let mut hints = [0u32; 9];
    hints[0] = INPUT_HINT;
    if spec.dock {
        hints[0] |= STATE_HINT | ICON_WINDOW_HINT | WINDOW_GROUP_HINT;
        hints[4] = win; // icon_window
        hints[8] = win; // window_group
    }
    // hints[1] = input = False; hints[2] = WithdrawnState (0).
    x11.set_property_u32(win, x11.atoms.wm_hints, AtomEnum::WM_HINTS.into(), &hints)?;

    // Undecorated: _MOTIF_WM_HINTS type is the atom itself, as in C.
    x11.set_property_u32(
        win,
        x11.atoms.motif_wm_hints,
        x11.atoms.motif_wm_hints,
        &[2, 0, 0, 0, 0],
    )?;

    // XdndAware - register for Xdnd events. C writes XA_ATOM/32.
    x11.set_property_u32(
        win,
        x11.atoms.xdnd_aware,
        AtomEnum::ATOM.into(),
        &[XDND_VERSION],
    )?;

    // XSetClassHint("tint2", "Tint2"): both NUL-separated strings.
    x11.set_property_bytes(
        win,
        x11.atoms.wm_class,
        AtomEnum::STRING.into(),
        b"tint2\0Tint2\0",
    )?;

    write_struts(x11, win, p, spec.monitor, spec.strut_policy, false)?;
    update_panel_geometry_with_autohide(x11, win, p, false, spec.autohide)
}

fn apply_size_hints(
    x11: &X11,
    win: Window,
    p: &PanelPlacement,
    autohide: bool,
) -> Result<(), X11Error> {
    // Fixed position and non-resizable window; min size is the hidden size
    // while autohide is on, so the WM accepts the hidden resize.
    let min_width = if autohide { p.hidden_width } else { p.width };
    let min_height = if autohide { p.hidden_height } else { p.height };
    let mut hints = WmSizeHints::new();
    hints.position = Some((WmSizeHintsSpecification::ProgramSpecified, 0, 0));
    hints.min_size = Some((min_width, min_height));
    hints.max_size = Some((p.width, p.height));
    hints.set_normal_hints(&x11.conn, win)?;
    Ok(())
}

/// Applies C's `set_panel_window_geometry`: normal size hints plus the visible
/// or hidden rectangle.
///
/// This does not touch struts, because the strut policy is not part of
/// [`PanelPlacement`]; call [`update_struts`] with the policy when it changes.
/// `create_panel_window` and [`set_panel_properties`] already write struts.
pub fn update_panel_geometry(
    x11: &X11,
    win: Window,
    p: &PanelPlacement,
    hidden: bool,
) -> Result<(), X11Error> {
    update_panel_geometry_with_autohide(x11, win, p, hidden, p.autohide)
}

fn update_panel_geometry_with_autohide(
    x11: &X11,
    win: Window,
    p: &PanelPlacement,
    hidden: bool,
    autohide: bool,
) -> Result<(), X11Error> {
    apply_size_hints(x11, win, p, autohide)?;

    let (x, y, width, height) = panel_window_rect(p, hidden);
    let aux = ConfigureWindowAux::new()
        .x(x)
        .y(y)
        .width(width)
        .height(height);
    x11.conn.configure_window(win, &aux)?;
    Ok(())
}

/// The window rectangle C's `set_panel_window_geometry` passes to
/// `XMoveResizeWindow`.
fn panel_window_rect(p: &PanelPlacement, hidden: bool) -> (i32, i32, u32, u32) {
    if !hidden {
        return (p.x, p.y, p.width.max(0) as u32, p.height.max(0) as u32);
    }

    let (x, y) = if p.horizontal {
        if p.position.contains(PanelPosition::TOP) {
            (p.x, p.y)
        } else {
            (p.x, p.y + (p.height - p.hidden_height))
        }
    } else if p.position.contains(PanelPosition::LEFT) {
        (p.x, p.y)
    } else {
        (p.x + (p.width - p.hidden_width), p.y)
    };
    (
        x,
        y,
        p.hidden_width.max(0) as u32,
        p.hidden_height.max(0) as u32,
    )
}

/// Creates the panel window exactly like C's `init_panel`:
/// `XCreateWindow` on the root with the panel depth/visual/colormap, all
/// properties, struts and geometry, then `XMapWindow` unless in snapshot mode.
///
/// In snapshot mode the window stays unmapped and a temporary root-depth
/// pixmap of the panel size is returned in [`PanelWindow::temp_pixmap`],
/// mirroring `save_screenshot`.
pub fn create_panel_window(x11: &X11, spec: &PanelWindowSpec<'_>) -> Result<PanelWindow, X11Error> {
    let p = spec.placement;
    let window = x11.conn.generate_id()?;
    let aux = CreateWindowAux::new()
        .background_pixel(0)
        .border_pixel(0)
        .colormap(spec.colormap)
        .event_mask(EventMask::from(spec.event_mask));
    x11.conn.create_window(
        spec.depth,
        window,
        x11.root,
        p.x as i16,
        p.y as i16,
        p.width.max(0) as u16,
        p.height.max(0) as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        spec.visual.id,
        &aux,
    )?;

    if let Err(error) = set_panel_properties(x11, window, spec) {
        let _ = x11.conn.destroy_window(window);
        return Err(error);
    }

    let temp_pixmap = if spec.snapshot {
        let pixmap = match x11.conn.generate_id() {
            Ok(pixmap) => pixmap,
            Err(error) => {
                let _ = x11.conn.destroy_window(window);
                return Err(error.into());
            }
        };
        if let Err(error) = x11.conn.create_pixmap(
            spec.depth,
            pixmap,
            x11.root,
            p.width.max(0) as u16,
            p.height.max(0) as u16,
        ) {
            let _ = x11.conn.destroy_window(window);
            return Err(error.into());
        }
        Some(pixmap)
    } else {
        None
    };

    if !spec.snapshot
        && let Err(error) = x11.conn.map_window(window)
    {
        if let Some(pixmap) = temp_pixmap {
            let _ = x11.conn.free_pixmap(pixmap);
        }
        let _ = x11.conn.destroy_window(window);
        return Err(error.into());
    }
    Ok(PanelWindow {
        window,
        temp_pixmap,
    })
}

fn delete_struts(x11: &X11, win: Window) -> Result<(), X11Error> {
    x11.delete_property(win, x11.atoms.net_wm_strut)?;
    x11.delete_property(win, x11.atoms.net_wm_strut_partial)?;
    Ok(())
}

fn write_struts(
    x11: &X11,
    win: Window,
    p: &PanelPlacement,
    monitor: &Monitor,
    policy: StrutPolicy,
    is_hidden: bool,
) -> Result<(), X11Error> {
    if policy == StrutPolicy::None {
        return delete_struts(x11, win);
    }

    let struts = compute_struts(
        p,
        monitor,
        x11.screen_width,
        x11.screen_height,
        policy,
        is_hidden,
    );
    // Old specification: fluxbox needs _NET_WM_STRUT.
    x11.set_property_u32(
        win,
        x11.atoms.net_wm_strut,
        AtomEnum::CARDINAL.into(),
        &struts[..4],
    )?;
    x11.set_property_u32(
        win,
        x11.atoms.net_wm_strut_partial,
        AtomEnum::CARDINAL.into(),
        &struts,
    )?;
    Ok(())
}

/// Updates `_NET_WM_STRUT` and `_NET_WM_STRUT_PARTIAL` from `p` and an
/// explicitly supplied monitor rectangle.
///
/// Use this when the caller already owns the monitor list (the panel runtime
/// caches it), avoiding a RandR round-trip on every shrink/hide.
pub fn update_struts_with_monitor(
    x11: &X11,
    win: Window,
    p: &PanelPlacement,
    monitor: &Monitor,
    policy: StrutPolicy,
    is_hidden: bool,
) -> Result<(), X11Error> {
    if policy == StrutPolicy::None {
        return delete_struts(x11, win);
    }
    write_struts(x11, win, p, monitor, policy, is_hidden)
}

/// Updates `_NET_WM_STRUT` and `_NET_WM_STRUT_PARTIAL` from `p`.
///
/// The monitor is resolved by `p.monitor` from the live monitor list, because
/// C reads `server.monitors[p->monitor]` from a global. Callers inside this
/// crate that already hold the exact [`Monitor`] use `write_struts` instead.
pub fn update_struts(
    x11: &X11,
    win: Window,
    p: &PanelPlacement,
    policy: StrutPolicy,
    is_hidden: bool,
) -> Result<(), X11Error> {
    if policy == StrutPolicy::None {
        return delete_struts(x11, win);
    }
    let monitors = get_monitors(x11)?;
    let monitor = monitors
        .get(p.monitor)
        .cloned()
        .unwrap_or_else(|| fallback_monitor(x11));
    write_struts(x11, win, p, &monitor, policy, is_hidden)
}

fn fallback_monitor(x11: &X11) -> Monitor {
    Monitor::new(
        0,
        0,
        i32::from(x11.screen_width),
        i32::from(x11.screen_height),
        true,
    )
}

/// Sets `_NET_WM_STATE` exactly like C's `set_panel_layer`.
pub fn set_panel_layer(x11: &X11, win: Window, layer: Layer) -> Result<(), X11Error> {
    let mut state = vec![
        x11.atoms.net_wm_state_skip_pager,
        x11.atoms.net_wm_state_skip_taskbar,
        x11.atoms.net_wm_state_sticky,
    ];
    match layer {
        Layer::Top => state.push(x11.atoms.net_wm_state_above),
        Layer::Bottom => state.push(x11.atoms.net_wm_state_below),
        Layer::Normal => {}
    }
    x11.set_property_u32(win, x11.atoms.net_wm_state, AtomEnum::ATOM.into(), &state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        position: PanelPosition,
        horizontal: bool,
    ) -> PanelPlacement {
        PanelPlacement {
            x,
            y,
            width,
            height,
            margin_x: 0,
            margin_y: 0,
            hidden_width: width,
            hidden_height: 5,
            position,
            horizontal,
            autohide: false,
            pivot_struts: false,
            monitor: 0,
        }
    }

    #[test]
    fn bottom_panel_strut_on_second_monitor_matches_c() {
        let mon = Monitor::new(1920, 0, 1920, 1080, false);
        let p = placement(
            1920,
            1050,
            1920,
            30,
            PanelPosition::BOTTOM | PanelPosition::CENTER,
            true,
        );
        let s = compute_struts(&p, &mon, 3840, 1080, StrutPolicy::FollowSize, false);
        assert_eq!(s[3], 30); // bottom
        assert_eq!(s[8], 0); // top x1
        assert_eq!(s[10], 1920); // bottom x1
        assert_eq!(s[11], 3839); // bottom x2
    }

    #[test]
    fn hidden_autohide_follow_size_uses_hidden_thickness() {
        let mon = Monitor::new(0, 0, 1920, 1080, true);
        let mut p = placement(
            0,
            1050,
            1920,
            30,
            PanelPosition::BOTTOM | PanelPosition::CENTER,
            true,
        );
        p.autohide = true;
        let s = compute_struts(&p, &mon, 1920, 1080, StrutPolicy::FollowSize, true);
        assert_eq!(s[3], 5);
        assert_eq!(s[10], 0);
        assert_eq!(s[11], 1919);
    }

    #[test]
    fn top_panel_uses_top_strut_and_inclusive_x_range() {
        let mon = Monitor::new(0, 0, 1920, 1080, true);
        let p = placement(
            100,
            0,
            800,
            30,
            PanelPosition::TOP | PanelPosition::CENTER,
            true,
        );
        let s = compute_struts(&p, &mon, 1920, 1080, StrutPolicy::FollowSize, false);
        assert_eq!(s[STRUT_TOP], 30);
        assert_eq!(s[STRUT_TOP_X1], 100);
        assert_eq!(s[STRUT_TOP_X2], 899);
        assert_eq!(s[STRUT_BOTTOM], 0);
    }

    #[test]
    fn top_panel_on_second_monitor_includes_monitor_offset() {
        let mon = Monitor::new(1920, 0, 1920, 1080, false);
        let p = placement(
            1920,
            0,
            1920,
            30,
            PanelPosition::TOP | PanelPosition::CENTER,
            true,
        );
        let s = compute_struts(&p, &mon, 3840, 1080, StrutPolicy::FollowSize, false);
        assert_eq!(s[STRUT_TOP], 30);
        assert_eq!(s[STRUT_TOP_X1], 1920);
        assert_eq!(s[STRUT_TOP_X2], 3839);
    }

    #[test]
    fn vertical_left_and_right_match_c() {
        let mon = Monitor::new(0, 0, 1920, 1080, true);
        let left = placement(
            0,
            100,
            30,
            500,
            PanelPosition::LEFT | PanelPosition::CENTER,
            false,
        );
        let s = compute_struts(&left, &mon, 1920, 1080, StrutPolicy::FollowSize, false);
        assert_eq!(s[STRUT_LEFT], 30);
        assert_eq!(s[STRUT_LEFT_Y1], 100);
        assert_eq!(s[STRUT_LEFT_Y2], 599);
        assert_eq!(s[STRUT_RIGHT], 0);

        let right = placement(
            1890,
            100,
            30,
            500,
            PanelPosition::RIGHT | PanelPosition::CENTER,
            false,
        );
        let s = compute_struts(&right, &mon, 1920, 1080, StrutPolicy::FollowSize, false);
        assert_eq!(s[STRUT_RIGHT], 30);
        assert_eq!(s[STRUT_RIGHT_Y1], 100);
        assert_eq!(s[STRUT_RIGHT_Y2], 599);
        assert_eq!(s[STRUT_LEFT], 0);
    }

    #[test]
    fn minimum_policy_uses_hidden_thickness_even_when_visible() {
        let mon = Monitor::new(0, 0, 1920, 1080, true);
        let mut p = placement(
            0,
            1050,
            1920,
            30,
            PanelPosition::BOTTOM | PanelPosition::CENTER,
            true,
        );
        p.hidden_height = 5;
        let s = compute_struts(&p, &mon, 1920, 1080, StrutPolicy::Minimum, false);
        assert_eq!(s[STRUT_BOTTOM], 5);
    }

    #[test]
    fn pivot_struts_switch_to_the_vertical_axis() {
        let mon = Monitor::new(0, 0, 1920, 1080, true);
        let mut p = placement(
            0,
            1050,
            1920,
            30,
            PanelPosition::BOTTOM | PanelPosition::CENTER,
            true,
        );
        p.pivot_struts = true;
        let s = compute_struts(&p, &mon, 1920, 1080, StrutPolicy::FollowSize, false);
        // Horizontal XOR pivot selects the vertical branch: width + margin_x,
        // and RIGHT because the position is not LEFT.
        assert_eq!(s[STRUT_RIGHT], 1920);
        assert_eq!(s[STRUT_BOTTOM], 0);
    }

    #[test]
    fn strut_none_produces_no_reserved_space() {
        let mon = Monitor::new(0, 0, 1920, 1080, true);
        let p = placement(
            0,
            1050,
            1920,
            30,
            PanelPosition::BOTTOM | PanelPosition::CENTER,
            true,
        );
        assert_eq!(
            compute_struts(&p, &mon, 1920, 1080, StrutPolicy::None, false),
            [0; 12]
        );
    }

    #[test]
    fn margins_are_added_to_the_panel_thickness() {
        let mon = Monitor::new(0, 0, 1920, 1080, true);
        let mut p = placement(
            10,
            1040,
            1900,
            30,
            PanelPosition::BOTTOM | PanelPosition::CENTER,
            true,
        );
        p.margin_x = 10;
        p.margin_y = 10;
        let s = compute_struts(&p, &mon, 1920, 1080, StrutPolicy::FollowSize, false);
        assert_eq!(s[STRUT_BOTTOM], 40);
    }

    #[test]
    fn panel_window_rect_matches_c_for_visible_and_hidden_panels() {
        let mut p = placement(
            340,
            760,
            600,
            40,
            PanelPosition::BOTTOM | PanelPosition::CENTER,
            true,
        );
        p.hidden_width = 600;
        p.hidden_height = 5;
        assert_eq!(panel_window_rect(&p, false), (340, 760, 600, 40));
        assert_eq!(panel_window_rect(&p, true), (340, 795, 600, 5));

        p.position = PanelPosition::TOP | PanelPosition::CENTER;
        assert_eq!(panel_window_rect(&p, true), (340, 760, 600, 5));

        let mut vertical = placement(
            1880,
            100,
            40,
            400,
            PanelPosition::RIGHT | PanelPosition::CENTER,
            false,
        );
        vertical.hidden_width = 5;
        vertical.hidden_height = 400;
        assert_eq!(panel_window_rect(&vertical, false), (1880, 100, 40, 400));
        assert_eq!(panel_window_rect(&vertical, true), (1915, 100, 5, 400));

        vertical.position = PanelPosition::LEFT | PanelPosition::CENTER;
        assert_eq!(panel_window_rect(&vertical, true), (1880, 100, 5, 400));
    }
}

#[cfg(test)]
mod x11_tests {
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, Instant};

    use x11rb::protocol::xproto::{ConnectionExt as _, MapState, WindowClass};

    use super::*;
    use crate::create_colormap;
    use crate::test_support::test_display_required;

    const TEST_EVENT_MASK: u32 = 1 << 15 | 1 << 22; // Exposure | PropertyChange

    /// The panel tests create docks that Openbox positions relative to other
    /// docks; serialize them so each one sees an idle window manager.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_lock() -> MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the window manager to finish mapping the panel.
    fn wait_for_viewable(x11: &X11, window: Window) -> MapState {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let state = map_state(x11, window);
            if state == MapState::VIEWABLE || Instant::now() >= deadline {
                return state;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn test_spec<'a>(
        x11: &X11,
        p: &'a PanelPlacement,
        monitor: &'a Monitor,
        name: &'a str,
    ) -> PanelWindowSpec<'a> {
        PanelWindowSpec {
            placement: p,
            monitor,
            name,
            layer: Layer::Bottom,
            dock: false,
            strut_policy: StrutPolicy::FollowSize,
            autohide: false,
            snapshot: false,
            depth: x11.screen_depth,
            visual: x11.default_visual,
            colormap: create_colormap(x11, None).expect("default colormap"),
            event_mask: TEST_EVENT_MASK,
        }
    }

    fn geometry(x11: &X11, window: Window) -> (i16, i16, u16, u16) {
        let reply = x11
            .conn
            .get_geometry(window)
            .expect("GetGeometry")
            .reply()
            .expect("GetGeometry reply");
        // xwininfo reports absolute upper-left coordinates; get_geometry is
        // relative to the (possibly reparented) frame.
        let translated = x11
            .conn
            .translate_coordinates(window, x11.root, 0, 0)
            .expect("TranslateCoordinates")
            .reply()
            .expect("TranslateCoordinates reply");
        (
            translated.dst_x,
            translated.dst_y,
            reply.width,
            reply.height,
        )
    }

    /// Waits for the window manager to apply a configure request. Openbox
    /// redirects ConfigureWindow even for unmapped panel windows and applies
    /// it from its own event loop; `Connection::sync()` only waits for the X
    /// server, not for the WM.
    fn wait_for_geometry(
        x11: &X11,
        window: Window,
        expected: (i16, i16, u16, u16),
    ) -> (i16, i16, u16, u16) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let current = geometry(x11, window);
            if current == expected || Instant::now() >= deadline {
                return current;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn map_state(x11: &X11, window: Window) -> MapState {
        x11.conn
            .get_window_attributes(window)
            .expect("GetWindowAttributes")
            .reply()
            .expect("GetWindowAttributes reply")
            .map_state
    }

    fn cleanup(x11: &X11, panel: PanelWindow) {
        if let Some(pixmap) = panel.temp_pixmap {
            x11.conn.free_pixmap(pixmap).expect("FreePixmap");
        }
        x11.conn
            .destroy_window(panel.window)
            .expect("DestroyWindow");
        x11.sync().expect("sync after cleanup");
    }

    fn assert_common_properties(x11: &X11, panel: &PanelWindow, spec: &PanelWindowSpec<'_>) {
        let window = panel.window;
        let attrs = x11
            .conn
            .get_window_attributes(window)
            .expect("GetWindowAttributes")
            .reply()
            .expect("GetWindowAttributes reply");
        assert_eq!(attrs.class, WindowClass::INPUT_OUTPUT);
        assert_eq!(attrs.visual, spec.visual.id);
        assert_eq!(attrs.colormap, spec.colormap);
        assert_eq!(u32::from(attrs.your_event_mask), TEST_EVENT_MASK);

        let geom = x11
            .conn
            .get_geometry(window)
            .expect("GetGeometry")
            .reply()
            .expect("GetGeometry reply");
        assert_eq!(geom.depth, spec.depth);
        assert_eq!(geom.root, x11.root);
        assert_eq!(geom.border_width, 0);

        assert_eq!(
            x11.get_property_bytes(window, x11.atoms.wm_name, AtomEnum::STRING.into())
                .expect("WM_NAME"),
            spec.name.as_bytes()
        );
        assert_eq!(
            x11.get_property_bytes(
                window,
                AtomEnum::WM_ICON_NAME.into(),
                AtomEnum::STRING.into()
            )
            .expect("WM_ICON_NAME"),
            spec.name.as_bytes()
        );
        assert_eq!(
            x11.get_property_bytes(window, x11.atoms.net_wm_name, x11.atoms.utf8_string)
                .expect("_NET_WM_NAME"),
            spec.name.as_bytes()
        );
        assert_eq!(
            x11.get_property_bytes(window, x11.atoms.net_wm_icon_name, x11.atoms.utf8_string)
                .expect("_NET_WM_ICON_NAME"),
            spec.name.as_bytes()
        );
        assert_eq!(
            x11.get_property_u32(window, x11.atoms.net_wm_pid, AtomEnum::CARDINAL.into())
                .expect("_NET_WM_PID"),
            vec![std::process::id()]
        );
        assert_eq!(
            x11.get_property_u32(window, x11.atoms.net_wm_window_type, AtomEnum::ATOM.into())
                .expect("_NET_WM_WINDOW_TYPE"),
            vec![x11.atoms.net_wm_window_type_dock]
        );
        assert_eq!(
            x11.get_property_u32(window, x11.atoms.net_wm_desktop, AtomEnum::CARDINAL.into())
                .expect("_NET_WM_DESKTOP"),
            vec![ALL_DESKTOPS]
        );
        assert_eq!(
            x11.get_property_u32(window, x11.atoms.motif_wm_hints, x11.atoms.motif_wm_hints)
                .expect("_MOTIF_WM_HINTS"),
            vec![2, 0, 0, 0, 0]
        );
        assert_eq!(
            x11.get_property_u32(window, x11.atoms.xdnd_aware, AtomEnum::ATOM.into())
                .expect("XdndAware"),
            vec![XDND_VERSION]
        );
        assert_eq!(
            x11.get_property_bytes(window, x11.atoms.wm_class, AtomEnum::STRING.into())
                .expect("WM_CLASS"),
            b"tint2\0Tint2\0"
        );

        let hints = x11
            .get_property_u32(window, x11.atoms.wm_hints, AtomEnum::WM_HINTS.into())
            .expect("WM_HINTS");
        assert_eq!(hints.len(), 9);
        if spec.dock {
            assert_eq!(hints[0], 1 | 2 | 8 | 64);
            assert_eq!(hints[4], window);
            assert_eq!(hints[8], window);
        } else {
            assert_eq!(hints[0], 1);
            assert_eq!(hints[4], 0);
            assert_eq!(hints[8], 0);
        }
        assert_eq!(hints[1], 0, "input must be false");
        assert_eq!(hints[2], 0, "initial state must be WithdrawnState");

        let size_hints = WmSizeHints::get_normal_hints(&x11.conn, window)
            .expect("GetProperty WM_NORMAL_HINTS")
            .reply()
            .expect("WM_NORMAL_HINTS reply")
            .expect("WM_NORMAL_HINTS must exist");
        assert!(matches!(
            size_hints.position,
            Some((WmSizeHintsSpecification::ProgramSpecified, 0, 0))
        ));
        let (min_w, min_h) = if spec.autohide {
            (spec.placement.hidden_width, spec.placement.hidden_height)
        } else {
            (spec.placement.width, spec.placement.height)
        };
        assert_eq!(size_hints.min_size, Some((min_w, min_h)));
        assert_eq!(
            size_hints.max_size,
            Some((spec.placement.width, spec.placement.height))
        );
    }

    #[test]
    fn bottom_dock_panel_properties_and_struts_match_c() {
        let _guard = test_lock();
        let Some(x11) = test_display_required() else {
            return;
        };
        let monitor = get_monitors(&x11).expect("monitors")[0].clone();
        let p = PanelPlacement {
            x: monitor.x + (monitor.width - 600) / 2,
            y: monitor.y + monitor.height - 40,
            width: 600,
            height: 40,
            margin_x: 0,
            margin_y: 0,
            hidden_width: 600,
            hidden_height: 5,
            position: PanelPosition::BOTTOM | PanelPosition::CENTER,
            horizontal: true,
            autohide: false,
            pivot_struts: false,
            monitor: 0,
        };
        let mut spec = test_spec(&x11, &p, &monitor, "tint2-panel-bottom");
        spec.layer = Layer::Top;
        let panel = create_panel_window(&x11, &spec).expect("create panel");
        x11.sync().expect("sync");

        assert_common_properties(&x11, &panel, &spec);
        assert_eq!(wait_for_viewable(&x11, panel.window), MapState::VIEWABLE);
        assert_eq!(
            geometry(&x11, panel.window),
            (p.x as i16, p.y as i16, 600, 40)
        );

        let bottom = (40 + i32::from(x11.screen_height) - monitor.y - monitor.height) as u32;
        let expected_legacy = [0, 0, 0, bottom];
        let expected_partial = [
            0,
            0,
            0,
            bottom,
            0,
            0,
            0,
            0,
            0,
            0,
            p.x as u32,
            (p.x + 600 - 1) as u32,
        ];
        assert_eq!(
            x11.get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut,
                AtomEnum::CARDINAL.into()
            )
            .expect("_NET_WM_STRUT"),
            expected_legacy
        );
        assert_eq!(
            x11.get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut_partial,
                AtomEnum::CARDINAL.into()
            )
            .expect("_NET_WM_STRUT_PARTIAL"),
            expected_partial
        );

        // A bottom panel normally has exact C struts even after mapping; the
        // hidden rectangle and hidden strut are covered by the snapshot test.
        cleanup(&x11, panel);
    }

    #[test]
    fn top_dock_panel_properties_and_minimum_struts_match_c() {
        let _guard = test_lock();
        let Some(x11) = test_display_required() else {
            return;
        };
        let monitor = get_monitors(&x11).expect("monitors")[0].clone();
        let p = PanelPlacement {
            x: monitor.x + (monitor.width - 800) / 2,
            y: monitor.y,
            width: 800,
            height: 30,
            margin_x: 0,
            margin_y: 0,
            hidden_width: 800,
            hidden_height: 5,
            position: PanelPosition::TOP | PanelPosition::CENTER,
            horizontal: true,
            autohide: false,
            pivot_struts: false,
            monitor: 0,
        };
        let mut spec = test_spec(&x11, &p, &monitor, "tint2-panel-top");
        spec.layer = Layer::Normal;
        spec.dock = true;
        spec.strut_policy = StrutPolicy::Minimum;
        let panel = create_panel_window(&x11, &spec).expect("create panel");
        x11.sync().expect("sync");

        assert_common_properties(&x11, &panel, &spec);
        assert_eq!(wait_for_viewable(&x11, panel.window), MapState::VIEWABLE);
        // Openbox may place a top dock itself, so only the requested size is
        // asserted here; exact visible/hidden positions are pure-tested above.
        let (_, _, width, height) = geometry(&x11, panel.window);
        assert_eq!((width, height), (800, 30));
        // Normal layer has no ABOVE/BELOW atom.
        assert_eq!(
            x11.get_property_atoms(panel.window, x11.atoms.net_wm_state)
                .expect("_NET_WM_STATE"),
            vec![
                x11.atoms.net_wm_state_skip_pager,
                x11.atoms.net_wm_state_skip_taskbar,
                x11.atoms.net_wm_state_sticky,
            ]
        );

        // Minimum policy reserves the hidden thickness (5) even when visible.
        let top = (5 + monitor.y) as u32;
        assert_eq!(
            x11.get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut,
                AtomEnum::CARDINAL.into()
            )
            .expect("_NET_WM_STRUT"),
            [0, 0, top, 0]
        );
        assert_eq!(
            x11.get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut_partial,
                AtomEnum::CARDINAL.into()
            )
            .expect("_NET_WM_STRUT_PARTIAL"),
            [
                0,
                0,
                top,
                0,
                0,
                0,
                0,
                0,
                p.x as u32,
                (p.x + 800 - 1) as u32,
                0,
                0,
            ]
        );

        cleanup(&x11, panel);
    }

    #[test]
    fn snapshot_panel_stays_unmapped_and_returns_a_pixmap() {
        let _guard = test_lock();
        let Some(x11) = test_display_required() else {
            return;
        };
        let monitor = get_monitors(&x11).expect("monitors")[0].clone();
        let p = PanelPlacement {
            x: monitor.x + (monitor.width - 300) / 2,
            y: monitor.y + monitor.height - 40,
            width: 300,
            height: 40,
            margin_x: 0,
            margin_y: 0,
            hidden_width: 300,
            hidden_height: 5,
            position: PanelPosition::BOTTOM | PanelPosition::CENTER,
            horizontal: true,
            autohide: true,
            pivot_struts: false,
            monitor: 0,
        };
        let mut spec = test_spec(&x11, &p, &monitor, "tint2-panel-snapshot");
        spec.layer = Layer::Top;
        spec.autohide = true;
        spec.snapshot = true;
        let panel = create_panel_window(&x11, &spec).expect("create snapshot panel");
        x11.sync().expect("sync");
        assert_eq!(map_state(&x11, panel.window), MapState::UNMAPPED);
        // Unmapped means no window manager reparenting: the rectangle is the
        // exact one C asks XMoveResizeWindow for.
        assert_eq!(
            geometry(&x11, panel.window),
            (p.x as i16, p.y as i16, 300, 40)
        );

        // Exact _NET_WM_STATE lists, before a window manager can rewrite them.
        assert_eq!(
            x11.get_property_atoms(panel.window, x11.atoms.net_wm_state)
                .expect("top _NET_WM_STATE"),
            vec![
                x11.atoms.net_wm_state_skip_pager,
                x11.atoms.net_wm_state_skip_taskbar,
                x11.atoms.net_wm_state_sticky,
                x11.atoms.net_wm_state_above,
            ]
        );
        set_panel_layer(&x11, panel.window, Layer::Normal).expect("normal layer");
        assert_eq!(
            x11.get_property_atoms(panel.window, x11.atoms.net_wm_state)
                .expect("normal _NET_WM_STATE"),
            vec![
                x11.atoms.net_wm_state_skip_pager,
                x11.atoms.net_wm_state_skip_taskbar,
                x11.atoms.net_wm_state_sticky,
            ]
        );
        set_panel_layer(&x11, panel.window, Layer::Bottom).expect("bottom layer");
        assert_eq!(
            x11.get_property_atoms(panel.window, x11.atoms.net_wm_state)
                .expect("bottom _NET_WM_STATE"),
            vec![
                x11.atoms.net_wm_state_skip_pager,
                x11.atoms.net_wm_state_skip_taskbar,
                x11.atoms.net_wm_state_sticky,
                x11.atoms.net_wm_state_below,
            ]
        );

        let pixmap = panel.temp_pixmap.expect("snapshot allocates a pixmap");
        let pixmap_geometry = x11
            .conn
            .get_geometry(pixmap)
            .expect("GetGeometry pixmap")
            .reply()
            .expect("GetGeometry pixmap reply");
        assert_eq!((pixmap_geometry.width, pixmap_geometry.height), (300, 40));
        assert_eq!(pixmap_geometry.depth, x11.screen_depth);
        // Autohide min hints accept the hidden resize.
        let hints = WmSizeHints::get_normal_hints(&x11.conn, panel.window)
            .expect("GetProperty WM_NORMAL_HINTS")
            .reply()
            .expect("WM_NORMAL_HINTS reply")
            .expect("WM_NORMAL_HINTS must exist");
        assert_eq!(hints.min_size, Some((300, 5)));
        assert_eq!(hints.max_size, Some((300, 40)));

        // Hidden bottom geometry: y += height - hidden_height.
        update_panel_geometry(&x11, panel.window, &p, true).expect("hidden geometry");
        update_struts(&x11, panel.window, &p, StrutPolicy::FollowSize, true)
            .expect("hidden struts");
        x11.sync().expect("sync");
        let hidden = (p.x as i16, (p.y + 40 - 5) as i16, 300, 5);
        assert_eq!(wait_for_geometry(&x11, panel.window, hidden), hidden);
        assert_eq!(
            x11.get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut,
                AtomEnum::CARDINAL.into()
            )
            .expect("hidden _NET_WM_STRUT")[3],
            (5 + i32::from(x11.screen_height) - monitor.y - monitor.height) as u32
        );
        cleanup(&x11, panel);
    }

    #[test]
    fn hidden_right_panel_offsets_x_by_width_minus_hidden_width() {
        let _guard = test_lock();
        let Some(x11) = test_display_required() else {
            return;
        };
        let monitor = get_monitors(&x11).expect("monitors")[0].clone();
        let p = PanelPlacement {
            x: monitor.x + monitor.width - 40,
            y: monitor.y + 100,
            width: 40,
            height: 400,
            margin_x: 0,
            margin_y: 0,
            hidden_width: 5,
            hidden_height: 400,
            position: PanelPosition::RIGHT | PanelPosition::CENTER,
            horizontal: false,
            autohide: true,
            pivot_struts: false,
            monitor: 0,
        };
        let mut spec = test_spec(&x11, &p, &monitor, "tint2-panel-right");
        spec.autohide = true;
        spec.snapshot = true;
        let panel = create_panel_window(&x11, &spec).expect("create panel");
        x11.sync().expect("sync");
        assert_eq!(map_state(&x11, panel.window), MapState::UNMAPPED);
        assert_eq!(
            geometry(&x11, panel.window),
            (p.x as i16, p.y as i16, 40, 400)
        );

        update_panel_geometry(&x11, panel.window, &p, true).expect("hidden geometry");
        update_struts(&x11, panel.window, &p, StrutPolicy::FollowSize, true)
            .expect("hidden struts");
        x11.sync().expect("sync");
        let hidden = ((p.x + 40 - 5) as i16, p.y as i16, 5, 400);
        assert_eq!(wait_for_geometry(&x11, panel.window, hidden), hidden);
        let expected_right = (5 + i32::from(x11.screen_width) - monitor.x - monitor.width) as u32;
        let struts = x11
            .get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut,
                AtomEnum::CARDINAL.into(),
            )
            .expect("_NET_WM_STRUT");
        assert_eq!(struts[1], expected_right);
        // RIGHT_Y1/Y2 stay at the visible panel's y span.
        let partial = x11
            .get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut_partial,
                AtomEnum::CARDINAL.into(),
            )
            .expect("_NET_WM_STRUT_PARTIAL");
        assert_eq!(partial[6], p.y as u32);
        assert_eq!(partial[7], (p.y + 400 - 1) as u32);

        cleanup(&x11, panel);
    }

    #[test]
    fn strut_none_deletes_both_properties() {
        let _guard = test_lock();
        let Some(x11) = test_display_required() else {
            return;
        };
        let monitor = get_monitors(&x11).expect("monitors")[0].clone();
        let p = PanelPlacement {
            x: monitor.x,
            y: monitor.y + monitor.height - 30,
            width: 320,
            height: 30,
            margin_x: 0,
            margin_y: 0,
            hidden_width: 320,
            hidden_height: 5,
            position: PanelPosition::BOTTOM | PanelPosition::LEFT,
            horizontal: true,
            autohide: false,
            pivot_struts: false,
            monitor: 0,
        };
        let mut spec = test_spec(&x11, &p, &monitor, "tint2-panel-nostrut");
        spec.strut_policy = StrutPolicy::None;
        let panel = create_panel_window(&x11, &spec).expect("create panel");
        x11.sync().expect("sync");
        assert!(
            x11.get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut,
                AtomEnum::CARDINAL.into()
            )
            .expect("_NET_WM_STRUT")
            .is_empty()
        );
        assert!(
            x11.get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut_partial,
                AtomEnum::CARDINAL.into()
            )
            .expect("_NET_WM_STRUT_PARTIAL")
            .is_empty()
        );

        // Writing and then choosing None deletes both again.
        update_struts(&x11, panel.window, &p, StrutPolicy::FollowSize, false)
            .expect("write struts");
        x11.sync().expect("sync");
        assert_eq!(
            x11.get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut_partial,
                AtomEnum::CARDINAL.into()
            )
            .expect("_NET_WM_STRUT_PARTIAL")
            .len(),
            12
        );
        update_struts(&x11, panel.window, &p, StrutPolicy::None, false).expect("delete struts");
        x11.sync().expect("sync");
        assert!(
            x11.get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut,
                AtomEnum::CARDINAL.into()
            )
            .expect("_NET_WM_STRUT")
            .is_empty()
        );
        assert!(
            x11.get_property_u32(
                panel.window,
                x11.atoms.net_wm_strut_partial,
                AtomEnum::CARDINAL.into()
            )
            .expect("_NET_WM_STRUT_PARTIAL")
            .is_empty()
        );

        cleanup(&x11, panel);
    }
}
