//! Window property readers and EWMH message senders, ported from
//! `tint2/src/util/window.c`, `taskbar/task.c` and the equivalent Xlib
//! helpers (`XGetWMName`, `XGetClassHint`, `XGetTransientForHint`,
//! `XTranslateCoordinates`, `XGetGeometry`).
//!
//! Every getter treats a missing property or a failed X request like C's
//! `server_get_property`/`get_property32` does: as an absent value. Senders
//! propagate connection errors.

use tint2_core::geometry::Rect;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, Window};

use crate::conn::{X11, X11Error};
use crate::desktops::{Desktops, Viewport, clamp_desktop};
use crate::monitors::Monitor;

/// `_NET_WM_DESKTOP` value that puts a window on every desktop.
pub const ALL_DESKTOPS: u32 = u32::MAX;

/// One `_NET_WM_ICON` record: a width, a height and `width * height` ARGB
/// pixels in the server's native order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconRecord {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

/// Decodes the `(width, height, pixels...)` records of `_NET_WM_ICON`.
///
/// A truncated final record, a zero dimension or a length overflow stops the
/// walk and is ignored, matching the plan's safe handling of malformed icon
/// properties; complete records before it are kept.
pub fn decode_net_wm_icon(data: &[u32]) -> Vec<IconRecord> {
    let mut icons = Vec::new();
    let mut position = 0usize;
    // C's loop condition is `pos + 2 < num`, not `<=`: a header needs at
    // least one value after it to be considered at all.
    while position + 2 < data.len() {
        let width = data[position];
        let height = data[position + 1];
        let start = position + 2;
        let Some(pixel_count) = (width as usize).checked_mul(height as usize) else {
            break;
        };
        let Some(end) = start.checked_add(pixel_count) else {
            break;
        };
        if width == 0 || height == 0 || end > data.len() {
            break;
        }
        icons.push(IconRecord {
            width,
            height,
            pixels: data[start..end].to_vec(),
        });
        position = end;
    }
    icons
}

/// Picks the icon to draw at `width` pixels wide, mirroring C
/// `get_best_icon`: the last record with an exact width match, otherwise the
/// widest record (the last one on a width tie).
///
/// C fills its `icon_data[]`/`width[]` arrays by walking the records backwards,
/// then scans them forwards, so ties resolve to the record latest in the input.
pub fn best_icon(icons: &[IconRecord], width: u32) -> Option<&IconRecord> {
    if let Some(exact) = icons.iter().rfind(|icon| icon.width == width) {
        return Some(exact);
    }
    let mut widest: Option<&IconRecord> = None;
    for icon in icons {
        if widest.is_none_or(|current| icon.width >= current.width) {
            widest = Some(icon);
        }
    }
    widest
}

/// Reads and decodes `_NET_WM_ICON`; an absent or malformed property yields
/// an empty list.
pub fn get_window_icons(x11: &X11, win: Window) -> Vec<IconRecord> {
    x11.get_property_u32(win, x11.atoms.net_wm_icon, AtomEnum::CARDINAL.into())
        .map(|data| decode_net_wm_icon(&data))
        .unwrap_or_default()
}

/// Decodes an X text property value to a string.
///
/// The value is a NUL-terminated byte string as far as C's `strlen` is
/// concerned. Valid UTF-8 is used as is; anything else is interpreted as
/// ISO-8859-1, matching `Xutf8TextPropertyToTextList`'s handling of the
/// `STRING` encoding closely enough for the systray name filter. Compound
/// text is not decoded. Empty values return `None`.
fn decode_x_text(bytes: &[u8]) -> Option<String> {
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    if end == 0 {
        return None;
    }
    let text = match std::str::from_utf8(&bytes[..end]) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes[..end].iter().map(|&byte| char::from(byte)).collect(),
    };
    (!text.is_empty()).then_some(text)
}

/// `task_update_title`: `_NET_WM_VISIBLE_NAME`, then `_NET_WM_NAME`, then
/// `WM_NAME`. Empty values are skipped; an absent title is `None` and the
/// task layer applies `"Untitled"`.
pub fn get_window_title(x11: &X11, win: Window) -> Option<String> {
    let candidates = [
        (x11.atoms.net_wm_visible_name, x11.atoms.utf8_string),
        (x11.atoms.net_wm_name, x11.atoms.utf8_string),
        (x11.atoms.wm_name, AtomEnum::STRING.into()),
    ];
    for (atom, ty) in candidates {
        if let Ok(bytes) = x11.get_property_bytes(win, atom, ty)
            && let Some(title) = decode_x_text(&bytes)
        {
            return Some(title);
        }
    }
    None
}

/// `WM_CLASS` `res_class`, exactly as `XGetClassHint` and `add_task` use it.
///
/// An existing but empty `res_class` stays `""` because C `strdup`s the empty
/// string; only a missing, wrongly typed or unparsable `WM_CLASS` falls back
/// to `"Untitled"`.
pub fn get_window_application(x11: &X11, win: Window) -> String {
    let Ok(bytes) = x11.get_property_bytes(win, x11.atoms.wm_class, AtomEnum::STRING.into()) else {
        return "Untitled".to_string();
    };
    // WM_CLASS is `res_name\0res_class\0`; the class field may be empty.
    let mut fields = bytes.split(|&byte| byte == 0);
    let _res_name = fields.next();
    let Some(class) = fields.next() else {
        return "Untitled".to_string();
    };
    decode_x_text(class).unwrap_or_default()
}

/// `XGetWMName` semantics for the systray name filter: read `WM_NAME`
/// (whatever its type) and return its text. C returns `""` when absent and
/// callers that need that spelling can use `unwrap_or_default()`.
pub fn get_window_name(x11: &X11, win: Window) -> Option<String> {
    x11.get_property_bytes(win, x11.atoms.wm_name, AtomEnum::NONE.into())
        .ok()
        .and_then(|bytes| decode_x_text(&bytes))
}

/// `get_window_coordinates`: translate the window origin to the root, then
/// add the window's border width to both dimensions.
///
/// C adds `bw` to the height too (`*h = wh + bw`), not the border height; that
/// quirk is preserved. Missing/destroyed windows return `None` where C would
/// leave its output arguments uninitialized.
pub fn get_window_coordinates(x11: &X11, win: Window) -> Option<Rect> {
    let translated = x11
        .conn
        .translate_coordinates(win, x11.root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    let geometry = x11.conn.get_geometry(win).ok()?.reply().ok()?;
    let border = i32::from(geometry.border_width);
    Some(Rect {
        x: i32::from(translated.dst_x),
        y: i32::from(translated.dst_y),
        width: i32::from(geometry.width) + border,
        height: i32::from(geometry.height) + border,
    })
}

/// C `get_interval_overlap`: the distance from the later interval start to
/// the first interval's end, or `0` when they do not touch.
///
/// Like C, this is not clamped to the later interval's end for nested
/// intervals; callers rely on the same values tint2 always has.
pub fn interval_overlap(a1: i32, a2: i32, b1: i32, b2: i32) -> i32 {
    // C swaps the intervals when the first starts later, then keeps only
    // `a2` (the later high edge) and `b1` (the later low edge).
    let (high1, low2) = if a1 <= b1 { (a2, b1) } else { (b2, a1) };
    if low2 <= high1 { high1 - low2 } else { 0 }
}

/// `get_window_monitor`: the monitor sharing the largest area with `rect`.
/// Ties keep the first monitor (`area > best_area` in C); an empty monitor
/// list returns 0.
pub fn monitor_for_rect(rect: &Rect, monitors: &[Monitor]) -> usize {
    let mut best_match = 0usize;
    let mut best_area = -1i64;
    for (index, monitor) in monitors.iter().enumerate() {
        let common_x = interval_overlap(
            rect.x,
            rect.x + rect.width,
            monitor.x,
            monitor.x + monitor.width,
        );
        let common_y = interval_overlap(
            rect.y,
            rect.y + rect.height,
            monitor.y,
            monitor.y + monitor.height,
        );
        let area = i64::from(common_x) * i64::from(common_y);
        if area > best_area {
            best_area = area;
            best_match = index;
        }
    }
    best_match
}

/// `get_window_monitor` for a live window. A window whose geometry cannot be
/// queried falls back to monitor 0.
pub fn get_window_monitor(x11: &X11, win: Window, monitors: &[Monitor]) -> usize {
    let Some(rect) = get_window_coordinates(x11, win) else {
        return 0;
    };
    monitor_for_rect(&rect, monitors)
}

fn window_state_atoms(x11: &X11, win: Window) -> Vec<Atom> {
    x11.get_property_atoms(win, x11.atoms.net_wm_state)
        .unwrap_or_default()
}

/// `window_is_urgent`: `_NET_WM_STATE_DEMANDS_ATTENTION` is present.
pub fn window_is_urgent(x11: &X11, win: Window) -> bool {
    window_state_atoms(x11, win).contains(&x11.atoms.net_wm_state_demands_attention)
}

/// `window_is_iconified`: C checks `_NET_WM_STATE_HIDDEN`, not `WM_STATE`
/// (`WM_STATE` is not reliable for shaded or multi-desktop windows).
pub fn window_is_iconified(x11: &X11, win: Window) -> bool {
    window_state_atoms(x11, win).contains(&x11.atoms.net_wm_state_hidden)
}

/// `window_is_skip_taskbar`: `_NET_WM_STATE_SKIP_TASKBAR` is present.
pub fn window_is_skip_taskbar(x11: &X11, win: Window) -> bool {
    window_state_atoms(x11, win).contains(&x11.atoms.net_wm_state_skip_taskbar)
}

/// `window_is_hidden`'s type filter: DOCK, DESKTOP, TOOLBAR, MENU and SPLASH
/// windows never get a task button. DIALOG and NORMAL are not excluded.
pub fn window_type_is_excluded(x11: &X11, win: Window) -> bool {
    let types = x11
        .get_property_atoms(win, x11.atoms.net_wm_window_type)
        .unwrap_or_default();
    types.iter().any(|atom| {
        *atom == x11.atoms.net_wm_window_type_dock
            || *atom == x11.atoms.net_wm_window_type_desktop
            || *atom == x11.atoms.net_wm_window_type_toolbar
            || *atom == x11.atoms.net_wm_window_type_menu
            || *atom == x11.atoms.net_wm_window_type_splash
    })
}

/// Plan-compatible alias for [`window_type_is_excluded`].
pub fn get_window_type_is_excluded(x11: &X11, win: Window) -> bool {
    window_type_is_excluded(x11, win)
}

/// `get_active_window`: `_NET_ACTIVE_WINDOW` on the root, `None` when C would
/// return window 0.
pub fn get_active_window(x11: &X11) -> Option<Window> {
    x11.get_property_u32(
        x11.root,
        x11.atoms.net_active_window,
        AtomEnum::WINDOW.into(),
    )
    .ok()
    .and_then(|values| values.first().copied())
    .filter(|&win| win != 0)
}

/// `XGetTransientForHint`: the first `WM_TRANSIENT_FOR` window, if the
/// property has the `WINDOW` type. A zero value is treated as absent.
fn transient_for(x11: &X11, win: Window) -> Option<Window> {
    if win == 0 {
        return None;
    }
    x11.get_property_u32(win, x11.atoms.wm_transient_for, AtomEnum::WINDOW.into())
        .ok()
        .and_then(|values| match values.as_slice() {
            // XGetTransientForHint requires exactly one WINDOW value.
            [parent] => Some(*parent),
            _ => None,
        })
        .filter(|&parent| parent != 0)
}

/// Walks `WM_TRANSIENT_FOR` ancestors and reports whether `has_task` accepts
/// any of them. The starting window itself is not tested, matching C's
/// `while (XGetTransientForHint(..., &window))` loop.
///
/// Unlike C, a transient cycle is detected and stops the walk instead of
/// looping forever.
pub fn window_has_transient_ancestor_with_task(
    x11: &X11,
    win: Window,
    has_task: impl Fn(Window) -> bool,
) -> bool {
    let mut window = win;
    let mut visited = Vec::new();
    while let Some(parent) = transient_for(x11, window) {
        if visited.contains(&parent) {
            break;
        }
        if has_task(parent) {
            return true;
        }
        visited.push(parent);
        window = parent;
    }
    false
}

/// `window_is_hidden`: skip-taskbar state, transient children whose ancestor
/// already has a task, DOCK/DESKTOP/TOOLBAR/MENU/SPLASH types, and tint2's
/// own panels are excluded.
///
/// C only walks the transient chain when `_NET_WM_STATE` has at least one
/// atom (the walk sits inside its atom loop); an empty state list therefore
/// does not exclude a transient child. That quirk is preserved.
pub fn window_is_hidden(
    x11: &X11,
    win: Window,
    panels: &[Window],
    has_task: impl Fn(Window) -> bool,
) -> bool {
    let states = window_state_atoms(x11, win);
    if states.contains(&x11.atoms.net_wm_state_skip_taskbar) {
        return true;
    }
    if !states.is_empty() && window_has_transient_ancestor_with_task(x11, win, &has_task) {
        return true;
    }
    if window_type_is_excluded(x11, win) {
        return true;
    }
    panels.contains(&win)
}

/// C's viewport selection loop in `get_window_desktop`: the first containing
/// viewport wins, but a later viewport whose right or bottom edge is still
/// past the point replaces it. C's `match_right`/`match_bottom` flags are
/// never assigned, so their negations are always true; the tie preference
/// toward the right/bottom viewport comes from that quirk.
pub fn desktop_for_point(viewports: &[Viewport], x: i32, y: i32) -> usize {
    let mut best_match = None;
    let match_right = false;
    let match_bottom = false;
    for (index, viewport) in viewports.iter().enumerate() {
        if x >= viewport.x
            && x <= viewport.x + viewport.width
            && y >= viewport.y
            && y <= viewport.y + viewport.height
        {
            let current_right = x < viewport.x + viewport.width;
            let current_bottom = y < viewport.y + viewport.height;
            if best_match.is_none()
                || (!match_right && current_right)
                || (!match_bottom && current_bottom)
            {
                best_match = Some(index);
            }
        }
    }
    best_match.unwrap_or(0)
}

/// Adds the current viewport origin to a window position and wraps negative
/// coordinates once around the desktop geometry, exactly like C.
pub fn wrap_negative_position(
    mut x: i32,
    mut y: i32,
    screen_width: i32,
    screen_height: i32,
) -> (i32, i32) {
    if x < 0 {
        x += screen_width;
    }
    if y < 0 {
        y += screen_height;
    }
    (x, y)
}

/// `get_window_desktop`: `_NET_WM_DESKTOP` with `ALL_DESKTOPS` preserved,
/// otherwise the stored desktop clamped to the desktop count, or computed
/// from the window's absolute position in viewport mode.
pub fn get_window_desktop(x11: &X11, win: Window, desktops: &Desktops) -> u32 {
    let requested = x11
        .get_property_u32(win, x11.atoms.net_wm_desktop, AtomEnum::CARDINAL.into())
        .ok()
        .and_then(|values| values.first().copied())
        .unwrap_or(0);
    if requested == ALL_DESKTOPS {
        return ALL_DESKTOPS;
    }
    let Some(viewports) = desktops.viewports.as_deref() else {
        return clamp_desktop(requested, desktops.count) as u32;
    };

    let current = desktops.current.min(viewports.len().saturating_sub(1));
    let viewport = viewports[current];
    let rect = get_window_coordinates(x11, win).unwrap_or_default();
    let mut x = rect.x + viewport.x;
    let mut y = rect.y + viewport.y;
    if x < 0 || y < 0 {
        let geometry = x11
            .get_property_u32(
                x11.root,
                x11.atoms.net_desktop_geometry,
                AtomEnum::CARDINAL.into(),
            )
            .unwrap_or_default();
        let (Some(width), Some(height)) = (geometry.first(), geometry.get(1)) else {
            return 0;
        };
        (x, y) = wrap_negative_position(x, y, *width as i32, *height as i32);
    }
    desktop_for_point(viewports, x, y) as u32
}

/// `activate_window`: `_NET_ACTIVE_WINDOW` with `(2, CurrentTime, 0)`.
pub fn activate_window(x11: &X11, win: Window) -> Result<(), X11Error> {
    x11.send_client_message(win, x11.atoms.net_active_window, [2, 0, 0, 0, 0])
}

/// `close_window`: `_NET_CLOSE_WINDOW` with `(0, 2, 0)`.
pub fn close_window(x11: &X11, win: Window) -> Result<(), X11Error> {
    x11.send_client_message(win, x11.atoms.net_close_window, [0, 2, 0, 0, 0])
}

/// `change_window_desktop`: `_NET_WM_DESKTOP` with `(desktop, 2, 0)`.
pub fn change_window_desktop(x11: &X11, win: Window, desktop: u32) -> Result<(), X11Error> {
    x11.send_client_message(win, x11.atoms.net_wm_desktop, [desktop, 2, 0, 0, 0])
}

/// Plan-required explicit EWMH add/remove request.
///
/// Sends `_NET_WM_STATE` data `[if add { 1 } else { 0 }, atom, 0, 2, 0]`:
/// action add/remove and pager source indication 2. C has no equivalent
/// helper; tint2's own actions must use [`toggle_window_state`] so they
/// match C's toggle messages exactly.
pub fn set_window_state(x11: &X11, win: Window, atom: Atom, add: bool) -> Result<(), X11Error> {
    let action = if add { 1 } else { 0 };
    x11.send_client_message(win, x11.atoms.net_wm_state, [action, atom, 0, 2, 0])
}

/// C `toggle_window_shade`/`toggle_window_maximized`: send `_NET_WM_STATE`
/// with data `[2, atom, 0, 0, 0]`. The action is EWMH's toggle (2), exactly
/// what C's `send_event32(win, _NET_WM_STATE, 2, atom, 0)` produces.
///
/// This is the C-exact call for tint2 actions. Use [`set_window_state`] only
/// when a caller explicitly needs the plan's add/remove form.
///
/// Maximizing stays C-exact: call this twice with `_NET_WM_STATE_MAXIMIZED_VERT`
/// then `_NET_WM_STATE_MAXIMIZED_HORZ`, exactly like `toggle_window_maximized`.
pub fn toggle_window_state(x11: &X11, win: Window, atom: Atom) -> Result<(), X11Error> {
    x11.send_client_message(win, x11.atoms.net_wm_state, [2, atom, 0, 0, 0])
}

/// `XIconifyWindow`: `WM_CHANGE_STATE` with `IconicState` (3).
pub fn iconify_window(x11: &X11, win: Window) -> Result<(), X11Error> {
    x11.send_client_message(win, x11.atoms.wm_change_state, [3, 0, 0, 0, 0])
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use x11rb::connection::Connection as _;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, CreateWindowAux,
        EventMask, WindowClass,
    };

    use super::*;
    use crate::desktops::read_desktops;
    use crate::monitors::get_monitors;
    use crate::test_support::test_display_required;

    fn create_test_window(x11: &X11) -> Window {
        create_test_window_at(x11, 0, 0, 1, 1, 0)
    }

    fn create_test_window_at(
        x11: &X11,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        border_width: u16,
    ) -> Window {
        let window = x11.conn.generate_id().expect("generate a window id");
        let aux = CreateWindowAux::new().override_redirect(1);
        x11.conn
            .create_window(
                0,
                window,
                x11.root,
                x,
                y,
                width,
                height,
                border_width,
                WindowClass::INPUT_OUTPUT,
                0,
                &aux,
            )
            .expect("create a test window");
        window
    }

    #[test]
    fn decodes_multiple_icons_and_ignores_truncated_records() {
        let data = [
            2, 2, 0xffff0000, 0xff00ff00, 0xff0000ff, 0xffffffff, 2, 2, 1,
        ];
        let out = decode_net_wm_icon(&data);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].width, out[0].height), (2, 2));
        assert_eq!(out[0].pixels.len(), 4);
        assert_eq!(
            out[0].pixels,
            vec![0xffff0000, 0xff00ff00, 0xff0000ff, 0xffffffff]
        );
    }

    #[test]
    fn decoder_keeps_complete_records_before_a_truncated_one() {
        let data = [1u32, 1, 0xffff_ffff, 3, 3, 1, 2];
        let icons = decode_net_wm_icon(&data);
        assert_eq!(icons.len(), 1);
        assert_eq!((icons[0].width, icons[0].height), (1, 1));

        // Zero dimensions are invalid and stop the walk like C.
        assert!(decode_net_wm_icon(&[0, 1, 7]).is_empty());
        assert!(decode_net_wm_icon(&[1, 0, 7]).is_empty());
        // A header with no payload is not a record.
        assert!(decode_net_wm_icon(&[1, 1]).is_empty());
        assert!(decode_net_wm_icon(&[]).is_empty());
    }

    #[test]
    fn best_icon_prefers_exact_width_then_widest() {
        let icons = vec![
            IconRecord {
                width: 16,
                height: 16,
                pixels: vec![],
            },
            IconRecord {
                width: 48,
                height: 48,
                pixels: vec![],
            },
            IconRecord {
                width: 32,
                height: 32,
                pixels: vec![],
            },
        ];
        assert_eq!(best_icon(&icons, 48).unwrap().width, 48);
        // C falls back to the widest record, not the closest one.
        assert_eq!(best_icon(&icons, 24).unwrap().width, 48);
        assert_eq!(best_icon(&icons, 64).unwrap().width, 48);
    }

    #[test]
    fn best_icon_prefers_last_exact_and_last_widest_on_ties() {
        let icons = vec![
            IconRecord {
                width: 32,
                height: 10,
                pixels: vec![],
            },
            IconRecord {
                width: 48,
                height: 20,
                pixels: vec![],
            },
            IconRecord {
                width: 32,
                height: 11,
                pixels: vec![],
            },
            IconRecord {
                width: 48,
                height: 21,
                pixels: vec![],
            },
        ];
        assert_eq!(best_icon(&icons, 32).unwrap().height, 11);
        assert_eq!(best_icon(&icons, 24).unwrap().height, 21);
    }

    #[test]
    fn best_icon_uses_widest_when_every_icon_is_narrower() {
        let icons = vec![
            IconRecord {
                width: 16,
                height: 16,
                pixels: vec![],
            },
            IconRecord {
                width: 24,
                height: 24,
                pixels: vec![],
            },
        ];
        assert_eq!(best_icon(&icons, 64).unwrap().width, 24);
        assert!(best_icon(&[], 64).is_none());
    }

    #[test]
    fn interval_overlap_matches_c() {
        assert_eq!(interval_overlap(0, 10, 5, 15), 5);
        assert_eq!(interval_overlap(5, 15, 0, 10), 5);
        assert_eq!(interval_overlap(0, 5, 6, 10), 0);
        assert_eq!(interval_overlap(0, 5, 5, 10), 0);
        assert_eq!(interval_overlap(10, 20, 0, 10), 0);
        // C measures from the later start to the first interval's end even
        // when the second interval ends earlier; it does not clamp to `min`.
        assert_eq!(interval_overlap(-10, 10, -5, 5), 15);
        assert_eq!(interval_overlap(-5, 5, -10, 10), 15);
    }

    #[test]
    fn monitor_for_rect_picks_the_largest_overlap_and_defaults_to_zero() {
        let monitors = vec![
            Monitor::new(0, 0, 100, 100, false),
            Monitor::new(100, 0, 200, 100, false),
        ];
        // Equal 20x40 overlap: the first monitor wins (`area > best_area`).
        assert_eq!(
            monitor_for_rect(
                &Rect {
                    x: 80,
                    y: 0,
                    width: 40,
                    height: 40,
                },
                &monitors,
            ),
            0
        );
        assert_eq!(
            monitor_for_rect(
                &Rect {
                    x: 110,
                    y: 0,
                    width: 10,
                    height: 40,
                },
                &monitors,
            ),
            1
        );
        assert_eq!(
            monitor_for_rect(
                &Rect {
                    x: -100,
                    y: -100,
                    width: 10,
                    height: 10,
                },
                &monitors,
            ),
            0
        );
        assert_eq!(monitor_for_rect(&Rect::default(), &[]), 0);
    }

    #[test]
    fn desktop_for_point_prefers_the_right_and_bottom_viewport_on_ties() {
        let horizontal = vec![
            Viewport {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            Viewport {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ];
        assert_eq!(desktop_for_point(&horizontal, 900, 500), 0);
        assert_eq!(desktop_for_point(&horizontal, 1920, 500), 1);
        assert_eq!(desktop_for_point(&horizontal, 3839, 500), 1);
        assert_eq!(desktop_for_point(&horizontal, 5000, 500), 0);

        let vertical = vec![
            Viewport {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
            Viewport {
                x: 0,
                y: 100,
                width: 100,
                height: 100,
            },
        ];
        assert_eq!(desktop_for_point(&vertical, 50, 50), 0);
        assert_eq!(desktop_for_point(&vertical, 50, 100), 1);
        assert_eq!(desktop_for_point(&[], 50, 50), 0);
    }

    #[test]
    fn wrap_negative_position_adds_screen_size_once() {
        assert_eq!(wrap_negative_position(-10, -20, 1920, 1080), (1910, 1060));
        assert_eq!(wrap_negative_position(10, 20, 1920, 1080), (10, 20));
        assert_eq!(
            wrap_negative_position(-2000, -2000, 1920, 1080),
            (-80, -920)
        );
    }

    #[test]
    fn title_application_state_and_icon_helpers_read_properties() {
        let Some(x11) = test_display_required() else {
            return;
        };
        let window = create_test_window(&x11);

        // WM_NAME alone is the last title fallback and the systray name.
        x11.set_property_bytes(
            window,
            x11.atoms.wm_name,
            AtomEnum::STRING.into(),
            b"wm-name",
        )
        .expect("set WM_NAME");
        assert_eq!(get_window_title(&x11, window).as_deref(), Some("wm-name"));
        assert_eq!(get_window_name(&x11, window).as_deref(), Some("wm-name"));

        // _NET_WM_NAME takes precedence over WM_NAME.
        x11.set_property_bytes(
            window,
            x11.atoms.net_wm_name,
            x11.atoms.utf8_string,
            b"net-name",
        )
        .expect("set _NET_WM_NAME");
        assert_eq!(get_window_title(&x11, window).as_deref(), Some("net-name"));

        // _NET_WM_VISIBLE_NAME is first and an empty value falls through.
        x11.set_property_bytes(
            window,
            x11.atoms.net_wm_visible_name,
            x11.atoms.utf8_string,
            b"visible-name",
        )
        .expect("set _NET_WM_VISIBLE_NAME");
        assert_eq!(
            get_window_title(&x11, window).as_deref(),
            Some("visible-name")
        );
        x11.set_property_bytes(
            window,
            x11.atoms.net_wm_visible_name,
            x11.atoms.utf8_string,
            b"",
        )
        .expect("empty _NET_WM_VISIBLE_NAME");
        assert_eq!(get_window_title(&x11, window).as_deref(), Some("net-name"));

        x11.delete_property(window, x11.atoms.net_wm_visible_name)
            .expect("delete _NET_WM_VISIBLE_NAME");
        x11.delete_property(window, x11.atoms.net_wm_name)
            .expect("delete _NET_WM_NAME");
        assert_eq!(get_window_title(&x11, window).as_deref(), Some("wm-name"));
        x11.set_property_bytes(window, x11.atoms.wm_name, AtomEnum::STRING.into(), b"")
            .expect("empty WM_NAME");
        assert_eq!(get_window_title(&x11, window), None);
        assert_eq!(get_window_name(&x11, window), None);

        // WM_CLASS res_class, never res_name.
        x11.set_property_bytes(
            window,
            x11.atoms.wm_class,
            AtomEnum::STRING.into(),
            b"instance\0Class\0",
        )
        .expect("set WM_CLASS");
        assert_eq!(get_window_application(&x11, window), "Class");

        // C strdups an existing empty res_class instead of substituting
        // "Untitled".
        x11.set_property_bytes(
            window,
            x11.atoms.wm_class,
            AtomEnum::STRING.into(),
            b"instance\0\0",
        )
        .expect("set empty WM_CLASS res_class");
        assert_eq!(get_window_application(&x11, window), "");

        // A WM_CLASS without the NUL-separated res_class is unparsable.
        x11.set_property_bytes(
            window,
            x11.atoms.wm_class,
            AtomEnum::STRING.into(),
            b"instance",
        )
        .expect("set malformed WM_CLASS");
        assert_eq!(get_window_application(&x11, window), "Untitled");

        x11.delete_property(window, x11.atoms.wm_class)
            .expect("delete WM_CLASS");
        assert_eq!(get_window_application(&x11, window), "Untitled");

        // State atoms.
        x11.set_property_u32(
            window,
            x11.atoms.net_wm_state,
            AtomEnum::ATOM.into(),
            &[
                x11.atoms.net_wm_state_hidden,
                x11.atoms.net_wm_state_demands_attention,
            ],
        )
        .expect("set _NET_WM_STATE");
        assert!(window_is_iconified(&x11, window));
        assert!(window_is_urgent(&x11, window));
        assert!(!window_is_skip_taskbar(&x11, window));

        x11.set_property_u32(
            window,
            x11.atoms.net_wm_state,
            AtomEnum::ATOM.into(),
            &[x11.atoms.net_wm_state_skip_taskbar],
        )
        .expect("set skip taskbar");
        assert!(window_is_skip_taskbar(&x11, window));
        assert!(!window_is_iconified(&x11, window));
        x11.delete_property(window, x11.atoms.net_wm_state)
            .expect("delete _NET_WM_STATE");

        // Window type filter.
        x11.set_property_u32(
            window,
            x11.atoms.net_wm_window_type,
            AtomEnum::ATOM.into(),
            &[x11.atoms.net_wm_window_type_dock],
        )
        .expect("set window type");
        assert!(window_type_is_excluded(&x11, window));
        assert!(get_window_type_is_excluded(&x11, window));
        x11.set_property_u32(
            window,
            x11.atoms.net_wm_window_type,
            AtomEnum::ATOM.into(),
            &[x11.atoms.net_wm_window_type_normal],
        )
        .expect("set normal window type");
        assert!(!window_type_is_excluded(&x11, window));

        // _NET_WM_ICON decoding from a real property.
        let icon_data = [1u32, 1, 0xffff_0000, 2, 1, 0xff00_ff00, 0xff00_00ff];
        x11.set_property_u32(
            window,
            x11.atoms.net_wm_icon,
            AtomEnum::CARDINAL.into(),
            &icon_data,
        )
        .expect("set _NET_WM_ICON");
        let icons = get_window_icons(&x11, window);
        assert_eq!(icons.len(), 2);
        assert_eq!((icons[0].width, icons[0].height), (1, 1));
        assert_eq!(icons[0].pixels, vec![0xffff_0000]);
        assert_eq!((icons[1].width, icons[1].height), (2, 1));

        x11.conn
            .destroy_window(window)
            .expect("destroy test window");
        x11.sync().expect("flush test window destruction");
    }

    #[test]
    fn transient_ancestors_and_window_is_hidden_match_c() {
        let Some(x11) = test_display_required() else {
            return;
        };
        let parent = create_test_window(&x11);
        let child = create_test_window(&x11);
        let grandchild = create_test_window(&x11);
        x11.set_property_u32(
            child,
            x11.atoms.wm_transient_for,
            AtomEnum::WINDOW.into(),
            &[parent],
        )
        .expect("child transient for parent");
        x11.set_property_u32(
            grandchild,
            x11.atoms.wm_transient_for,
            AtomEnum::WINDOW.into(),
            &[child],
        )
        .expect("grandchild transient for child");

        assert!(window_has_transient_ancestor_with_task(
            &x11,
            grandchild,
            |window| window == parent
        ));
        assert!(window_has_transient_ancestor_with_task(
            &x11,
            child,
            |window| window == parent
        ));
        assert!(!window_has_transient_ancestor_with_task(
            &x11,
            grandchild,
            |_| false
        ));

        // C only walks transients when _NET_WM_STATE is non-empty.
        assert!(!window_is_hidden(&x11, grandchild, &[], |window| {
            window == parent
        }));
        x11.set_property_u32(
            grandchild,
            x11.atoms.net_wm_state,
            AtomEnum::ATOM.into(),
            &[x11.atoms.net_wm_state_demands_attention],
        )
        .expect("set non-skip state");
        assert!(window_is_hidden(&x11, grandchild, &[], |window| {
            window == parent
        }));
        assert!(!window_is_hidden(&x11, grandchild, &[], |_| false));
        assert!(window_is_hidden(&x11, grandchild, &[grandchild], |_| {
            false
        }));

        x11.set_property_u32(
            grandchild,
            x11.atoms.net_wm_window_type,
            AtomEnum::ATOM.into(),
            &[x11.atoms.net_wm_window_type_dock],
        )
        .expect("set dock type");
        assert!(window_is_hidden(&x11, grandchild, &[], |_| false));

        // A transient cycle must stop instead of hanging.
        x11.set_property_u32(
            parent,
            x11.atoms.wm_transient_for,
            AtomEnum::WINDOW.into(),
            &[child],
        )
        .expect("parent transient for child (cycle)");
        assert!(!window_has_transient_ancestor_with_task(
            &x11,
            grandchild,
            |_| false
        ));

        for window in [parent, child, grandchild] {
            x11.conn
                .destroy_window(window)
                .expect("destroy transient test window");
        }
        x11.sync().expect("flush transient test windows");
    }

    #[test]
    fn coordinates_include_the_border_and_monitor_uses_overlap() {
        let Some(x11) = test_display_required() else {
            return;
        };
        let window = create_test_window_at(&x11, 17, 23, 40, 30, 3);
        // XTranslateCoordinates maps (0, 0) from inside the border, so the
        // origin is x/y plus the 3-pixel border. C then adds the border width
        // to the width and height as well.
        assert_eq!(
            get_window_coordinates(&x11, window),
            Some(Rect {
                x: 20,
                y: 26,
                width: 43,
                height: 33,
            })
        );

        // The first monitor only overlaps 0 area for this rectangle; the
        // second contains it.
        let monitors = vec![
            Monitor::new(0, 0, 10, 10, false),
            Monitor::new(10, 10, 200, 200, false),
        ];
        assert_eq!(get_window_monitor(&x11, window, &monitors), 1);

        x11.conn
            .destroy_window(window)
            .expect("destroy geometry window");
        x11.sync().expect("flush geometry window");
    }

    #[test]
    fn window_desktop_preserves_all_desktops_and_clamps_plain_desktops() {
        let Some(x11) = test_display_required() else {
            return;
        };
        let window = create_test_window_at(&x11, 10, 10, 10, 10, 0);
        let viewports = vec![
            Viewport {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            Viewport {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ];
        let viewport_desktops = Desktops {
            count: 2,
            current: 1,
            names: vec!["1".to_string(), "2".to_string()],
            viewports: Some(viewports),
        };
        // The window origin is relative to viewport 1, making x = 1930.
        assert_eq!(get_window_desktop(&x11, window, &viewport_desktops), 1);

        x11.set_property_u32(
            window,
            x11.atoms.net_wm_desktop,
            AtomEnum::CARDINAL.into(),
            &[ALL_DESKTOPS],
        )
        .expect("set all desktops");
        assert_eq!(
            get_window_desktop(&x11, window, &viewport_desktops),
            ALL_DESKTOPS
        );

        let plain_desktops = Desktops {
            count: 2,
            current: 0,
            names: vec!["1".to_string(), "2".to_string()],
            viewports: None,
        };
        x11.set_property_u32(
            window,
            x11.atoms.net_wm_desktop,
            AtomEnum::CARDINAL.into(),
            &[9],
        )
        .expect("set out-of-range desktop");
        assert_eq!(get_window_desktop(&x11, window, &plain_desktops), 1);

        x11.set_property_u32(
            window,
            x11.atoms.net_wm_desktop,
            AtomEnum::CARDINAL.into(),
            &[0],
        )
        .expect("set desktop zero");
        assert_eq!(get_window_desktop(&x11, window, &plain_desktops), 0);

        x11.conn
            .destroy_window(window)
            .expect("destroy desktop window");
        x11.sync().expect("flush desktop window");
    }

    fn expect_client_message(
        x11: &X11,
        atom: Atom,
        window: Window,
        timeout: Duration,
    ) -> Option<ClientMessageEvent> {
        // Senders only queue the request, like C's `send_event32`; flush here
        // so the event reaches the server before polling.
        x11.flush().expect("flush pending ClientMessage");
        let deadline = Instant::now() + timeout;
        loop {
            while let Some(event) = x11.conn.poll_for_event().expect("poll X events") {
                if let Event::ClientMessage(message) = event
                    && message.type_ == atom
                    && message.window == window
                {
                    return Some(message);
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn expect_data(x11: &X11, atom: Atom, window: Window, expected: [u32; 5]) {
        let message = expect_client_message(x11, atom, window, Duration::from_secs(2))
            .unwrap_or_else(|| panic!("no ClientMessage atom {atom} for window 0x{window:x}"));
        assert_eq!(message.format, 32);
        assert_eq!(message.data.as_data32(), expected);
    }

    fn client_message_target(x11: &X11) -> Window {
        let target = create_test_window(x11);
        x11.conn
            .change_window_attributes(
                x11.root,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY),
            )
            .expect("select SubstructureNotify on the root");
        x11.flush().expect("flush root event selection");
        target
    }

    #[test]
    fn ewmh_senders_match_c() {
        let Some(x11) = test_display_required() else {
            return;
        };
        let target = client_message_target(&x11);

        activate_window(&x11, target).expect("activate window");
        expect_data(&x11, x11.atoms.net_active_window, target, [2, 0, 0, 0, 0]);

        close_window(&x11, target).expect("close window");
        expect_data(&x11, x11.atoms.net_close_window, target, [0, 2, 0, 0, 0]);

        change_window_desktop(&x11, target, 7).expect("change window desktop");
        expect_data(&x11, x11.atoms.net_wm_desktop, target, [7, 2, 0, 0, 0]);

        toggle_window_state(&x11, target, x11.atoms.net_wm_state_shaded)
            .expect("toggle shaded state");
        expect_data(
            &x11,
            x11.atoms.net_wm_state,
            target,
            [2, x11.atoms.net_wm_state_shaded, 0, 0, 0],
        );

        // C toggle_window_maximized sends VERT then HORZ as two toggles.
        toggle_window_state(&x11, target, x11.atoms.net_wm_state_maximized_vert)
            .expect("toggle maximized vertical");
        expect_data(
            &x11,
            x11.atoms.net_wm_state,
            target,
            [2, x11.atoms.net_wm_state_maximized_vert, 0, 0, 0],
        );
        toggle_window_state(&x11, target, x11.atoms.net_wm_state_maximized_horz)
            .expect("toggle maximized horizontal");
        expect_data(
            &x11,
            x11.atoms.net_wm_state,
            target,
            [2, x11.atoms.net_wm_state_maximized_horz, 0, 0, 0],
        );

        iconify_window(&x11, target).expect("iconify window");
        expect_data(&x11, x11.atoms.wm_change_state, target, [3, 0, 0, 0, 0]);

        x11.conn
            .destroy_window(target)
            .expect("destroy message target");
        x11.sync().expect("flush message target");
    }

    #[test]
    fn set_window_state_uses_explicit_add_remove_shape() {
        let Some(x11) = test_display_required() else {
            return;
        };
        let target = client_message_target(&x11);

        set_window_state(&x11, target, x11.atoms.net_wm_state_shaded, true)
            .expect("add window state");
        expect_data(
            &x11,
            x11.atoms.net_wm_state,
            target,
            [1, x11.atoms.net_wm_state_shaded, 0, 2, 0],
        );

        set_window_state(&x11, target, x11.atoms.net_wm_state_shaded, false)
            .expect("remove window state");
        expect_data(
            &x11,
            x11.atoms.net_wm_state,
            target,
            [0, x11.atoms.net_wm_state_shaded, 0, 2, 0],
        );

        x11.conn
            .destroy_window(target)
            .expect("destroy message target");
        x11.sync().expect("flush message target");
    }

    fn test_x_display() -> String {
        std::env::var("TINT2_TEST_DISPLAY")
            .or_else(|_| std::env::var("DISPLAY"))
            .expect("a display was already accepted by test_display_required")
    }

    fn find_window_by_title(
        x11: &X11,
        parent: Window,
        title: &str,
        depth: usize,
    ) -> Option<Window> {
        if depth > 5 {
            return None;
        }
        let tree = x11.conn.query_tree(parent).ok()?.reply().ok()?;
        for child in tree.children {
            // Openbox frames can echo the title; require the client's
            // WM_CLASS so the frame is skipped.
            let matches = get_window_title(x11, child).as_deref() == Some(title)
                && get_window_application(x11, child) != "Untitled";
            if matches {
                return Some(child);
            }
            if let Some(found) = find_window_by_title(x11, child, title, depth + 1) {
                return Some(found);
            }
        }
        None
    }

    fn wait_for_window(x11: &X11, title: &str, timeout: Duration) -> Option<Window> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(window) = find_window_by_title(x11, x11.root, title, 0) {
                return Some(window);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    struct ChildGuard(Option<std::process::Child>);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[test]
    fn xmessage_window_reports_title_class_geometry_monitor_and_desktop() {
        let Some(x11) = test_display_required() else {
            return;
        };
        let display = test_x_display();
        let title = format!("tint2-rust-xmessage-{}", std::process::id());
        let child = match std::process::Command::new("xmessage")
            .env("DISPLAY", &display)
            .args([
                "-name",
                title.as_str(),
                "-title",
                title.as_str(),
                "-geometry",
                "200x80+10+10",
                "-timeout",
                "20",
                "fixture",
            ])
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                eprintln!("skipping xmessage integration test: cannot run xmessage: {error}");
                return;
            }
        };
        let _guard = ChildGuard(Some(child));

        let Some(window) = wait_for_window(&x11, &title, Duration::from_secs(5)) else {
            panic!("xmessage window {title:?} did not appear on {display}");
        };

        assert_eq!(
            get_window_title(&x11, window).as_deref(),
            Some(title.as_str())
        );
        assert_eq!(
            get_window_name(&x11, window).as_deref(),
            Some(title.as_str())
        );
        assert!(
            get_window_application(&x11, window).eq_ignore_ascii_case("xmessage"),
            "unexpected WM_CLASS res_class: {}",
            get_window_application(&x11, window)
        );

        // Cross-check the helper against the raw protocol requests.
        let rect = get_window_coordinates(&x11, window).expect("xmessage coordinates");
        let translated = x11
            .conn
            .translate_coordinates(window, x11.root, 0, 0)
            .expect("translate xmessage")
            .reply()
            .expect("translate reply");
        let geometry = x11
            .conn
            .get_geometry(window)
            .expect("xmessage geometry")
            .reply()
            .expect("geometry reply");
        assert_eq!(rect.x, i32::from(translated.dst_x));
        assert_eq!(rect.y, i32::from(translated.dst_y));
        assert_eq!(
            rect.width,
            i32::from(geometry.width) + i32::from(geometry.border_width)
        );
        assert_eq!(
            rect.height,
            i32::from(geometry.height) + i32::from(geometry.border_width)
        );
        assert!(rect.width > 0 && rect.height > 0);

        let monitors = get_monitors(&x11).expect("monitors on the test display");
        assert_eq!(get_window_monitor(&x11, window, &monitors), 0);

        let desktops = read_desktops(&x11);
        assert!(desktops.count >= 1);
        // The Xephyr lab's Openbox starts on desktop 0.
        assert_eq!(get_window_desktop(&x11, window, &desktops), 0);

        assert!(!window_is_urgent(&x11, window));
        assert!(!window_is_iconified(&x11, window));
        assert!(!window_is_skip_taskbar(&x11, window));
        assert!(!window_type_is_excluded(&x11, window));
        assert!(!window_has_transient_ancestor_with_task(
            &x11,
            window,
            |_| false
        ));
        assert!(!window_is_hidden(&x11, window, &[], |_| false));

        // xmessage publishes its built-in icon as _NET_WM_ICON.
        let icons = get_window_icons(&x11, window);
        assert!(!icons.is_empty(), "xmessage did not publish _NET_WM_ICON");
        for icon in &icons {
            assert_eq!(
                icon.pixels.len(),
                (icon.width as usize) * (icon.height as usize)
            );
        }
    }
}
