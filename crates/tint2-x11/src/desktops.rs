//! EWMH desktops and viewports, ported from
//! `tint2/src/util/server.c::server_get_number_of_desktops`,
//! `get_desktop_names`, `get_current_desktop` and `change_desktop`.

use x11rb::protocol::xproto::AtomEnum;

use crate::conn::{X11, X11Error};

/// One virtual desktop rectangle when the window manager uses viewports
/// instead of independent desktops (`_NET_DESKTOP_VIEWPORT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewport {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// The EWMH desktop state tint2 caches at startup and on property changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desktops {
    pub count: usize,
    pub current: usize,
    /// Exactly [`Desktops::count`] entries; entries missing from
    /// `_NET_DESKTOP_NAMES` are the same `"1".."N"` fallbacks C's
    /// `taskbarname_init_panel` uses.
    pub names: Vec<String>,
    /// Present only when the WM exposed more than one viewport. In that mode
    /// C ignores `_NET_NUMBER_OF_DESKTOPS` and `_NET_DESKTOP_NAMES`.
    pub viewports: Option<Vec<Viewport>>,
}

/// Reads the desktop state once. Property errors and missing properties are
/// treated like C's `server_get_property` returning `NULL`.
///
/// C's `get_desktops` retries for up to 15 seconds at startup; this one-shot
/// reader leaves that policy to the caller.
pub fn read_desktops(x11: &X11) -> Desktops {
    let reported = x11
        .get_property_u32(
            x11.root,
            x11.atoms.net_number_of_desktops,
            AtomEnum::CARDINAL.into(),
        )
        .ok()
        .and_then(|values| values.first().copied())
        .unwrap_or(0);

    // C stores the CARDINAL in an `int`; values above `INT_MAX` become
    // negative and fall through to viewport detection.
    let mut count = match i32::try_from(reported) {
        Ok(value) if value > 1 => value as usize,
        _ => 0,
    };
    let mut viewports = None;
    if count == 0 {
        match derive_viewports(x11) {
            Some(derived) => {
                count = derived.len();
                viewports = Some(derived);
            }
            None => count = 1,
        }
    }

    let names = desktop_names(count, viewports.is_some(), &read_desktop_names(x11));
    let current = if viewports.is_some() {
        read_viewport_current(x11, count)
    } else {
        let value = x11
            .get_property_u32(
                x11.root,
                x11.atoms.net_current_desktop,
                AtomEnum::CARDINAL.into(),
            )
            .ok()
            .and_then(|values| values.first().copied())
            .unwrap_or(0);
        clamp_desktop(value, count)
    };

    Desktops {
        count,
        current,
        names,
        viewports,
    }
}

/// Asks the window manager to switch to `desktop`.
///
/// Sends `_NET_CURRENT_DESKTOP` normally, or `_NET_DESKTOP_VIEWPORT` with the
/// cached viewport origin when viewport mode is active, exactly like
/// `change_desktop`. Out-of-range indices are clamped instead of performing
/// C's unchecked `server.viewports[desktop]` read.
pub fn change_desktop(x11: &X11, desktop: usize) -> Result<(), X11Error> {
    let desktops = read_desktops(x11);
    if let Some(viewports) = desktops.viewports.as_deref() {
        let index = desktop.min(viewports.len().saturating_sub(1));
        let viewport = viewports[index];
        x11.send_client_message(
            x11.root,
            x11.atoms.net_desktop_viewport,
            [viewport.x as u32, viewport.y as u32, 0, 0, 0],
        )
    } else {
        x11.send_client_message(
            x11.root,
            x11.atoms.net_current_desktop,
            [desktop as u32, 0, 0, 0, 0],
        )
    }
}

fn read_desktop_names(x11: &X11) -> Vec<u8> {
    x11.get_property_bytes(x11.root, x11.atoms.net_desktop_names, x11.atoms.utf8_string)
        .unwrap_or_default()
}

fn derive_viewports(x11: &X11) -> Option<Vec<Viewport>> {
    let work_area = x11
        .get_property_u32(x11.root, x11.atoms.net_workarea, AtomEnum::CARDINAL.into())
        .ok()?;
    let [left, top, right, bottom] = [
        *work_area.first()?,
        *work_area.get(1)?,
        *work_area.get(2)?,
        *work_area.get(3)?,
    ];
    // C computes `work_area[0] + work_area[2]` and `[1] + [3]`.
    let work_area_width = (i64::from(left) + i64::from(right)) as i32;
    let work_area_height = (i64::from(top) + i64::from(bottom)) as i32;

    let geometry = x11
        .get_property_u32(
            x11.root,
            x11.atoms.net_desktop_geometry,
            AtomEnum::CARDINAL.into(),
        )
        .ok()?;
    let screen_width = *geometry.first()? as i32;
    let screen_height = *geometry.get(1)? as i32;

    let viewports = compute_viewports(
        screen_width,
        screen_height,
        work_area_width,
        work_area_height,
    );
    (viewports.len() > 1).then_some(viewports)
}

/// Pure port of the viewport construction loop in
/// `server_get_number_of_desktops`.
///
/// Returns an empty vector when the work area is unusable (C would divide by
/// zero) or when the derived count would be absurd. A single rectangle is
/// still returned; [`read_desktops`] treats fewer than two viewports as plain
/// desktop mode, like C.
pub(crate) fn compute_viewports(
    screen_width: i32,
    screen_height: i32,
    work_area_width: i32,
    work_area_height: i32,
) -> Vec<Viewport> {
    if work_area_width <= 0 || work_area_height <= 0 {
        return Vec::new();
    }
    let columns = (screen_width / work_area_width).max(1);
    let rows = (screen_height / work_area_height).max(1);
    // A malformed root property must not allocate gigabytes.
    if i64::from(columns) * i64::from(rows) > 4096 {
        return Vec::new();
    }

    let mut viewports = Vec::with_capacity(columns as usize * rows as usize);
    for row in 0..rows {
        for column in 0..columns {
            viewports.push(Viewport {
                x: column * work_area_width,
                y: row * work_area_height,
                width: work_area_width,
                height: work_area_height,
            });
        }
    }
    viewports
}

/// Pure port of C's viewport-mode `get_current_desktop` arithmetic.
pub(crate) fn compute_current_desktop(
    count: usize,
    screen_width: i32,
    work_area_width: i32,
    work_area_height: i32,
    viewport_x: i32,
    viewport_y: i32,
) -> usize {
    if count == 0 || work_area_width <= 0 || work_area_height <= 0 {
        return 0;
    }
    let columns = screen_width / work_area_width;
    let result = (viewport_y / work_area_height) * columns + viewport_x / work_area_width;
    let maximum = i32::try_from(count - 1).unwrap_or(i32::MAX);
    result.clamp(0, maximum) as usize
}

/// C's `MAX(0, MIN(num_desktops - 1, value))` after storing the CARDINAL in
/// an `int`.
pub(crate) fn clamp_desktop(value: u32, count: usize) -> usize {
    let value = value as i32;
    let maximum = i32::try_from(count.saturating_sub(1)).unwrap_or(i32::MAX);
    value.min(maximum).max(0) as usize
}

fn read_viewport_current(x11: &X11, count: usize) -> usize {
    let work_area = x11
        .get_property_u32(x11.root, x11.atoms.net_workarea, AtomEnum::CARDINAL.into())
        .unwrap_or_default();
    if work_area.len() < 4 {
        return 0;
    }
    let work_area_width = (i64::from(work_area[0]) + i64::from(work_area[2])) as i32;
    let work_area_height = (i64::from(work_area[1]) + i64::from(work_area[3])) as i32;
    if work_area_width <= 0 || work_area_height <= 0 {
        return 0;
    }

    let viewport = x11
        .get_property_u32(
            x11.root,
            x11.atoms.net_desktop_viewport,
            AtomEnum::CARDINAL.into(),
        )
        .unwrap_or_default();
    if viewport.len() < 2 {
        return 0;
    }

    let geometry = x11
        .get_property_u32(
            x11.root,
            x11.atoms.net_desktop_geometry,
            AtomEnum::CARDINAL.into(),
        )
        .unwrap_or_default();
    let Some(screen_width) = geometry.first() else {
        return 0;
    };

    compute_current_desktop(
        count,
        *screen_width as i32,
        work_area_width,
        work_area_height,
        viewport[0] as i32,
        viewport[1] as i32,
    )
}

/// Splits `_NET_DESKTOP_NAMES` exactly like C's `get_desktop_names`: the first
/// string, then a string after every NUL except one in the final byte.
pub(crate) fn split_desktop_names(data: &[u8]) -> Vec<String> {
    if data.is_empty() {
        return Vec::new();
    }
    let mut names = vec![text_until_nul(data)];
    for index in 0..data.len().saturating_sub(1) {
        if data[index] == 0 {
            names.push(text_until_nul(&data[index + 1..]));
        }
    }
    names
}

fn text_until_nul(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Builds the `count` desktop labels, using numeric fallbacks for missing
/// names and ignoring names entirely in viewport mode, like C.
pub(crate) fn desktop_names(count: usize, viewport_mode: bool, data: &[u8]) -> Vec<String> {
    let mut names = if viewport_mode {
        Vec::new()
    } else {
        split_desktop_names(data)
    };
    names.truncate(count);
    for index in names.len()..count {
        names.push((index + 1).to_string());
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_display_required;

    #[test]
    fn viewports_use_rows_then_columns_and_work_area_size() {
        let viewports = compute_viewports(3840, 2160, 1920, 1080);
        assert_eq!(
            viewports,
            vec![
                Viewport {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080
                },
                Viewport {
                    x: 1920,
                    y: 0,
                    width: 1920,
                    height: 1080
                },
                Viewport {
                    x: 0,
                    y: 1080,
                    width: 1920,
                    height: 1080
                },
                Viewport {
                    x: 1920,
                    y: 1080,
                    width: 1920,
                    height: 1080
                },
            ]
        );
    }

    #[test]
    fn viewports_match_c_integer_division_and_max_one() {
        // C integer division gives one column, so the helper still produces
        // one rectangle; read_desktops treats one as plain desktop mode.
        assert_eq!(compute_viewports(2000, 1080, 1024, 1080).len(), 1);
        // Work area larger than the screen: both MAX(..., 1) are one.
        assert_eq!(compute_viewports(1000, 800, 1920, 1080).len(), 1);
        // A width of exactly twice the work area is two columns.
        assert_eq!(compute_viewports(3840, 1080, 1920, 1080).len(), 2);
    }

    #[test]
    fn unusable_work_area_produces_no_viewports() {
        assert!(compute_viewports(3840, 1080, 0, 1080).is_empty());
        assert!(compute_viewports(3840, 1080, 1920, -1).is_empty());
    }

    #[test]
    fn current_desktop_uses_viewport_math_and_clamps() {
        // Two columns, second viewport.
        assert_eq!(compute_current_desktop(2, 3840, 1920, 1080, 1920, 0), 1);
        // Two columns, second row: 1 * 2 + 0.
        assert_eq!(compute_current_desktop(4, 3840, 1920, 1080, 0, 1080), 2);
        // Values past the last viewport clamp to the last desktop.
        assert_eq!(compute_current_desktop(4, 3840, 1920, 1080, 9999, 9999), 3);
        // Negative origins clamp to zero, as C's MAX(0, ...).
        assert_eq!(compute_current_desktop(4, 3840, 1920, 1080, -50, -50), 0);
        // Missing or zero work area in C's guard returns zero.
        assert_eq!(compute_current_desktop(4, 3840, 0, 1080, 1920, 0), 0);
        assert_eq!(compute_current_desktop(0, 3840, 1920, 1080, 0, 0), 0);
    }

    #[test]
    fn current_desktop_plain_mode_clamps_like_c_int() {
        assert_eq!(clamp_desktop(0, 4), 0);
        assert_eq!(clamp_desktop(3, 4), 3);
        assert_eq!(clamp_desktop(99, 4), 3);
        // C stores 0xffffffff in an int, which is negative, then clamps to 0.
        assert_eq!(clamp_desktop(u32::MAX, 4), 0);
    }

    #[test]
    fn desktop_names_split_on_nul_like_c() {
        assert_eq!(
            split_desktop_names(b"one\0two\0"),
            vec!["one".to_string(), "two".to_string()]
        );
        assert_eq!(
            split_desktop_names(b"one\0two"),
            vec!["one".to_string(), "two".to_string()]
        );
        // A NUL before the final byte yields an empty name after it.
        assert_eq!(
            split_desktop_names(b"one\0two\0\0"),
            vec!["one".to_string(), "two".to_string(), String::new()]
        );
        assert!(split_desktop_names(b"").is_empty());
    }

    #[test]
    fn missing_desktop_names_fall_back_to_index_plus_one() {
        assert_eq!(
            desktop_names(3, false, b"alpha\0"),
            vec!["alpha".to_string(), "2".to_string(), "3".to_string()]
        );
        assert_eq!(
            desktop_names(3, false, b""),
            vec!["1".to_string(), "2".to_string(), "3".to_string()]
        );
        // Extra names are ignored beyond the desktop count.
        assert_eq!(
            desktop_names(2, false, b"a\0b\0c\0"),
            vec!["a".to_string(), "b".to_string()]
        );
        // Viewport mode always uses numeric names, even if names exist.
        assert_eq!(
            desktop_names(3, true, b"ignored\0"),
            vec!["1".to_string(), "2".to_string(), "3".to_string()]
        );
    }

    #[test]
    fn read_desktops_returns_a_self_consistent_snapshot() {
        let Some(x11) = test_display_required() else {
            return;
        };
        let desktops = read_desktops(&x11);

        assert!(desktops.count >= 1);
        assert!(desktops.current < desktops.count);
        assert_eq!(desktops.names.len(), desktops.count);
        if let Some(viewports) = &desktops.viewports {
            assert!(viewports.len() > 1);
            assert_eq!(viewports.len(), desktops.count);
            assert!(viewports.iter().all(|viewport| viewport.width > 0));
        }
        for (index, name) in desktops.names.iter().enumerate() {
            assert!(!name.is_empty(), "desktop {index} has an empty name");
        }
    }

    #[test]
    fn change_desktop_sends_a_client_message_without_panicking() {
        let Some(x11) = test_display_required() else {
            return;
        };
        // The current desktop is a valid target on every lab WM; this only
        // verifies the sender path (the message shape is covered by
        // window::tests::ewmh_senders_match_c).
        let desktops = read_desktops(&x11);
        change_desktop(&x11, desktops.current).expect("change_desktop sends the EWMH message");
        x11.sync().expect("change desktop message flushed");
    }
}
