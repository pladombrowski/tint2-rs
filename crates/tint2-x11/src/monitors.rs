//! Monitor enumeration and normalization, ported from
//! `tint2/src/util/server.c::get_monitors` and `compute_dpi`.

use x11rb::errors::{ConnectionError, ReplyError};
use x11rb::protocol::{randr, xinerama};

use crate::conn::{X11, X11Error};

/// One physical monitor, in root-window coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub dpi: i32,
    pub primary: bool,
    pub names: Vec<String>,
}

impl Monitor {
    /// Creates a monitor with the tint2 default DPI of 96 and no names.
    pub fn new(x: i32, y: i32, width: i32, height: i32, primary: bool) -> Self {
        Self {
            x,
            y,
            width,
            height,
            dpi: 96,
            primary,
            names: Vec::new(),
        }
    }
}

/// Removes monitors contained in another monitor, then sorts by `(x, y)`.
///
/// C sorts by the (non-transitive) inclusion relation and then scans for
/// monitors contained in an earlier one. This implementation is
/// order-independent and reaches the same result for the nested or duplicate
/// rectangles RandR and Xinerama produce, keeping the outer monitor's primary
/// flag, DPI and names.
pub fn normalize_monitors(input: Vec<Monitor>) -> Vec<Monitor> {
    let mut kept: Vec<Monitor> = Vec::with_capacity(input.len());
    for monitor in input {
        if kept.iter().any(|outer| contains(outer, &monitor)) {
            continue;
        }
        kept.retain(|inner| !contains(&monitor, inner));
        kept.push(monitor);
    }
    kept.sort_by_key(|monitor| (monitor.x, monitor.y));
    kept
}

fn contains(outer: &Monitor, inner: &Monitor) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.width <= outer.x + outer.width
        && inner.y + inner.height <= outer.y + outer.height
}

/// `max(width / mm_width, height / mm_height) * 25.4`, truncated.
///
/// Matches C's `compute_dpi`: returns 0 when either physical dimension is
/// unusable, leaving the caller's monitor default of 96 in place.
pub fn compute_dpi(width: i32, height: i32, mm_width: i32, mm_height: i32) -> i32 {
    if mm_width <= 0 || mm_height <= 0 {
        return 0;
    }
    let dpi_x = (f64::from(width) / f64::from(mm_width) * 25.4).trunc() as i32;
    let dpi_y = (f64::from(height) / f64::from(mm_height) * 25.4).trunc() as i32;
    dpi_x.max(dpi_y)
}

/// RandR `GetScreenResourcesCurrent`.
///
/// Returns `None` when RandR is unavailable or the server rejects the request,
/// so `get_monitors` can use its Xinerama fallback. Connection failures still
/// propagate.
fn randr_screen_resources(
    x11: &X11,
) -> Result<Option<randr::GetScreenResourcesCurrentReply>, X11Error> {
    match randr::get_screen_resources_current(&x11.conn, x11.root) {
        Ok(cookie) => match cookie.reply() {
            Ok(reply) => Ok(Some(reply)),
            Err(ReplyError::X11Error(_)) => Ok(None),
            Err(ReplyError::ConnectionError(error)) => Err(error.into()),
        },
        Err(ConnectionError::UnsupportedExtension) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// RandR `GetOutputPrimary`.
///
/// `Ok(Some(output))` is a successful reply; `output == 0` means no primary is
/// configured. `Ok(None)` means RandR is unavailable or the request failed, so
/// `get_monitors` falls back to Xinerama rectangles.
fn randr_primary_output(x11: &X11) -> Result<Option<randr::Output>, X11Error> {
    match randr::get_output_primary(&x11.conn, x11.root) {
        Ok(cookie) => match cookie.reply() {
            Ok(reply) => Ok(Some(reply.output)),
            Err(ReplyError::X11Error(_)) => Ok(None),
            Err(ReplyError::ConnectionError(error)) => Err(error.into()),
        },
        Err(ConnectionError::UnsupportedExtension) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// RandR `GetCrtcInfo`; a stale/disabled CRTC is skipped, not fatal.
fn randr_crtc_info(
    x11: &X11,
    crtc: randr::Crtc,
    config_timestamp: u32,
) -> Result<Option<randr::GetCrtcInfoReply>, X11Error> {
    match randr::get_crtc_info(&x11.conn, crtc, config_timestamp) {
        Ok(cookie) => match cookie.reply() {
            Ok(reply) => Ok(Some(reply)),
            Err(ReplyError::X11Error(_)) => Ok(None),
            Err(ReplyError::ConnectionError(error)) => Err(error.into()),
        },
        Err(ConnectionError::UnsupportedExtension) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// RandR `GetOutputInfo`; a stale output is skipped, not fatal.
fn randr_output_info(
    x11: &X11,
    output: randr::Output,
    config_timestamp: u32,
) -> Result<Option<randr::GetOutputInfoReply>, X11Error> {
    match randr::get_output_info(&x11.conn, output, config_timestamp) {
        Ok(cookie) => match cookie.reply() {
            Ok(reply) => Ok(Some(reply)),
            Err(ReplyError::X11Error(_)) => Ok(None),
            Err(ReplyError::ConnectionError(error)) => Err(error.into()),
        },
        Err(ConnectionError::UnsupportedExtension) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Enumerates monitors like C: RandR CRTCs when Xinerama is active and RandR
/// has at least as many CRTCs as Xinerama screens, Xinerama rectangles when
/// RandR is unavailable or reports fewer CRTCs, and one whole-screen monitor as
/// the final fallback.
///
/// RandR screen-resource/primary-query failures fall back to Xinerama instead
/// of aborting; individual stale CRTC/output queries are skipped.
pub fn get_monitors(x11: &X11) -> Result<Vec<Monitor>, X11Error> {
    let xinerama_active = match xinerama::is_active(&x11.conn) {
        Ok(cookie) => cookie.reply()?.state != 0,
        Err(ConnectionError::UnsupportedExtension) => false,
        Err(error) => return Err(error.into()),
    };

    if xinerama_active {
        let screens = xinerama::query_screens(&x11.conn)?.reply()?.screen_info;
        let mut monitors = Vec::new();

        match randr_screen_resources(x11)? {
            Some(resources) => {
                if let Some(primary_output) = randr_primary_output(x11)? {
                    if resources.crtcs.len() >= screens.len() {
                        for crtc in &resources.crtcs {
                            let Some(crtc_info) =
                                randr_crtc_info(x11, *crtc, resources.config_timestamp)?
                            else {
                                continue;
                            };
                            if crtc_info.width == 0 || crtc_info.height == 0 {
                                continue;
                            }

                            let mut monitor = Monitor::new(
                                i32::from(crtc_info.x),
                                i32::from(crtc_info.y),
                                i32::from(crtc_info.width),
                                i32::from(crtc_info.height),
                                false,
                            );
                            let mut dpi_set = false;
                            for output in &crtc_info.outputs {
                                // C assigns (rather than ORs) this flag for
                                // every output of the CRTC; with the usual
                                // one-output-per-CRTC layout this is exactly
                                // "this output is the RandR primary". Assign it
                                // before the output query so a failed query
                                // does not lose it.
                                monitor.primary = *output == primary_output;
                                let Some(output_info) =
                                    randr_output_info(x11, *output, resources.config_timestamp)?
                                else {
                                    continue;
                                };
                                monitor.names.push(output_name(&output_info.name));
                                if !dpi_set && output_info.mm_width > 0 && output_info.mm_height > 0
                                {
                                    let dpi = compute_dpi(
                                        i32::from(crtc_info.width),
                                        i32::from(crtc_info.height),
                                        i32::try_from(output_info.mm_width).unwrap_or(i32::MAX),
                                        i32::try_from(output_info.mm_height).unwrap_or(i32::MAX),
                                    );
                                    if dpi != 0 {
                                        monitor.dpi = dpi;
                                        dpi_set = true;
                                    }
                                }
                            }
                            monitors.push(monitor);
                        }
                    } else {
                        monitors = xinerama_monitors(&screens);
                    }
                } else {
                    monitors = xinerama_monitors(&screens);
                }
            }
            None => monitors = xinerama_monitors(&screens),
        }

        let monitors = normalize_monitors(monitors);
        if !monitors.is_empty() {
            return Ok(monitors);
        }
    }

    Ok(vec![Monitor::new(
        0,
        0,
        i32::from(x11.screen_width),
        i32::from(x11.screen_height),
        false,
    )])
}

fn xinerama_monitors(screens: &[xinerama::ScreenInfo]) -> Vec<Monitor> {
    screens
        .iter()
        .map(|screen| {
            Monitor::new(
                i32::from(screen.x_org),
                i32::from(screen.y_org),
                i32::from(screen.width),
                i32::from(screen.height),
                false,
            )
        })
        .collect()
}

fn output_name(name: &[u8]) -> String {
    let end = name
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(name.len());
    String::from_utf8_lossy(&name[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_display_required;

    #[test]
    fn contained_monitors_are_removed_and_order_is_stable() {
        let input = vec![
            Monitor::new(1920, 0, 1920, 1080, false), // right
            Monitor::new(0, 0, 1920, 1080, true),     // left primary
            Monitor::new(0, 0, 960, 540, false),      // contained in left
        ];
        let out = normalize_monitors(input);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].x, out[0].width), (0, 1920));
        assert_eq!((out[1].x, out[1].width), (1920, 1920));
        assert!(out[0].primary);
        assert!(!out[1].primary);
    }

    #[test]
    fn normalizing_keeps_the_outer_monitors_primary_flag_names_and_dpi() {
        let mut outer = Monitor::new(0, 0, 3440, 1440, true);
        outer.names.push("DP-4".to_string());
        outer.dpi = 109;
        let mut inner = Monitor::new(10, 10, 800, 600, false);
        inner.names.push("nested".to_string());
        inner.dpi = 200;

        let out = normalize_monitors(vec![inner, outer.clone()]);
        assert_eq!(out, vec![outer]);
    }

    #[test]
    fn normalize_sorts_by_x_then_y() {
        let input = vec![
            Monitor::new(1920, 0, 1920, 1080, false),
            Monitor::new(0, 1080, 1920, 1080, false),
            Monitor::new(0, 0, 1920, 1080, true),
        ];
        let out = normalize_monitors(input);
        let positions: Vec<(i32, i32)> = out.iter().map(|monitor| (monitor.x, monitor.y)).collect();
        assert_eq!(positions, vec![(0, 0), (0, 1080), (1920, 0)]);
    }

    #[test]
    fn duplicate_monitors_are_deduplicated() {
        let monitor = Monitor::new(0, 0, 1920, 1080, true);
        let out = normalize_monitors(vec![monitor.clone(), monitor.clone()]);
        assert_eq!(out, vec![monitor]);
    }

    #[test]
    fn compute_dpi_matches_the_live_xrandr_geometry() {
        // xrandr --listactivemonitors: 3440/800x1440/340 and 1920/598x1080/336.
        assert_eq!(compute_dpi(3440, 1440, 800, 340), 109);
        assert_eq!(compute_dpi(1920, 1080, 598, 336), 81);
    }

    #[test]
    fn compute_dpi_uses_the_larger_axis_and_truncates() {
        assert_eq!(compute_dpi(1920, 1080, 508, 300), 96);
        assert_eq!(compute_dpi(1000, 1000, 254, 508), 100);
    }

    #[test]
    fn compute_dpi_returns_zero_for_invalid_physical_size() {
        assert_eq!(compute_dpi(1920, 1080, 0, 0), 0);
        assert_eq!(compute_dpi(1920, 1080, 508, 0), 0);
        assert_eq!(compute_dpi(0, 0, 508, 285), 0);
    }

    #[test]
    fn monitor_new_defaults_to_96_dpi() {
        let monitor = Monitor::new(0, 0, 1920, 1080, false);
        assert_eq!(monitor.dpi, 96);
        assert!(!monitor.primary);
        assert!(monitor.names.is_empty());
    }

    #[test]
    fn randr_screen_resources_failure_falls_back_to_xinerama() {
        let Some(mut x11) = test_display_required() else {
            return;
        };
        // A BadWindow makes GetScreenResourcesCurrent fail with an X11 error,
        // which must fall back to Xinerama rectangles instead of propagating.
        x11.root = u32::MAX;
        let monitors = get_monitors(&x11).expect("get_monitors with failing RandR");

        assert_eq!(monitors.len(), 1);
        assert_eq!(monitors[0].x, 0);
        assert_eq!(monitors[0].y, 0);
        assert_eq!(monitors[0].width, i32::from(x11.screen_width));
        assert_eq!(monitors[0].height, i32::from(x11.screen_height));
        assert_eq!(monitors[0].dpi, 96);
        assert!(!monitors[0].primary);
        assert!(monitors[0].names.is_empty());
    }

    #[test]
    fn output_names_stop_at_the_first_nul() {
        assert_eq!(output_name(b"DP-4\0"), "DP-4");
        assert_eq!(output_name(b"eDP-1\0\0"), "eDP-1");
        assert_eq!(output_name(b"HDMI-A-0"), "HDMI-A-0");
        assert_eq!(output_name(b""), "");
    }
}
