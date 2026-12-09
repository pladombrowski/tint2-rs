//! X11 plumbing for the tint2 rewrite: connection, atoms, visuals and monitors.
//!
//! All X resources live on a single [`x11rb::xcb_ffi::XCBConnection`] so the
//! generated protocol API and cairo's XCB backend share one connection and one
//! event queue (plan §3.3).

pub mod atoms;
pub mod conn;
pub mod desktops;
pub mod image;
pub mod monitors;
pub mod panel;
pub mod tray;
pub mod visual;
pub mod window;
pub mod xrender;
pub mod xsettings;

pub use atoms::Atoms;
pub use conn::{X11, X11Error};
pub use desktops::{Desktops, Viewport, change_desktop, read_desktops};
pub use image::{decode_zpixmap, read_rgba_region};
pub use monitors::{Monitor, compute_dpi, get_monitors, normalize_monitors};
pub use panel::{
    Layer, PanelPlacement, PanelPosition, PanelWindow, PanelWindowSpec, StrutPolicy,
    compute_struts, create_panel_window, set_panel_layer, set_panel_properties,
    update_panel_geometry, update_struts, update_struts_with_monitor,
};
pub use tray::{
    CURRENT_TIME, ParentBackground, TrayAtoms, TrayRequest, clear_area, create_icon_parent,
    create_selection_window, deselect_events, get_net_wm_pid, map_raised, map_window, move_resize,
    own_selection, parse_request, reparent_window, select_icon_events, selection_owner,
    send_client_message, send_embedded_notify, send_manager, set_cardinal, set_tray_properties,
    unmap_window, withdraw_window,
};
pub use visual::{VisualInfo, cairo_surface_for_pixmap, create_colormap, find_argb_visual};
pub use window::{
    ALL_DESKTOPS, IconRecord, activate_window, best_icon, change_window_desktop, close_window,
    decode_net_wm_icon, get_active_window, get_window_application, get_window_coordinates,
    get_window_desktop, get_window_icons, get_window_monitor, get_window_name, get_window_title,
    get_window_type_is_excluded, iconify_window, monitor_for_rect, set_window_state,
    toggle_window_state, window_has_transient_ancestor_with_task, window_is_hidden,
    window_is_iconified, window_is_skip_taskbar, window_is_urgent, window_type_is_excluded,
};
pub use xrender::{
    CaptureError, CapturedIcon, RenderFormats, capture_icon, create_damage, create_picture,
    create_pixmap, destroy_damage, fill_rectangle, query_formats, read_pixel, redirect_window,
    register_composite, register_damage, subtract_damage, unredirect_window,
};
pub use xsettings::{
    FONT_SETTING, ICON_THEME_SETTING, SettingValue, XSettings, XSettingsChange, XSettingsClient,
    XSettingsColor, XSettingsError,
};

/// True when `display` names X display 0 in any common form: `:0`, `:0.0`,
/// `:00`, `unix:0`, `localhost:0`, `[::1]:0`, `hostname:0`, or a bare host
/// name (Xlib defaults the display number to 0 when it is omitted).
///
/// Display numbers with leading zeros that are not zero, such as `:01`, are
/// *not* live: `:01` is display 1, not display 0.
///
/// Used by the X11-gated tests and by the crate's examples to refuse the live
/// desktop. It only parses the name; it never opens a connection.
pub fn is_live_display(display: &str) -> bool {
    if display.is_empty() {
        return false;
    }
    let Some((_, suffix)) = display.rsplit_once(':') else {
        // Xlib treats a display name without ':' as display 0 on that host.
        return true;
    };
    if suffix.is_empty() {
        // "host:" also means display 0.
        return true;
    }
    let number = suffix.split('.').next().unwrap_or("");
    number.parse::<u32>().is_ok_and(|number| number == 0)
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Shared gating for unit tests that need an X server. Tests must never
    //! connect to the live display `:0`.

    use crate::conn::X11;
    use crate::is_live_display;

    /// Picks a display for X11 tests without ever touching the live desktop.
    ///
    /// `TINT2_TEST_DISPLAY` (for example `:99`) wins; otherwise `$DISPLAY` is
    /// used only when it is not display `:0`. The lab must be running for the
    /// test to execute; otherwise it skips with a message instead of failing
    /// unrelated `cargo test` runs.
    pub(crate) fn test_display() -> Option<String> {
        let display = match std::env::var("TINT2_TEST_DISPLAY")
            .ok()
            .or_else(|| std::env::var("DISPLAY").ok())
        {
            Some(display) => display,
            None => {
                eprintln!(
                    "skipping X11 test: no display configured; \
                     set TINT2_TEST_DISPLAY=:99 (or DISPLAY=:99) with the lab running"
                );
                return None;
            }
        };
        if display.is_empty() {
            eprintln!("skipping X11 test: display name is empty");
            return None;
        }
        if is_live_display(&display) {
            eprintln!(
                "skipping X11 test: refusing to connect to live display {display}; \
                 set TINT2_TEST_DISPLAY=:99 (or DISPLAY=:99) with the lab running"
            );
            return None;
        }
        Some(display)
    }

    /// Returns a connection for X11 tests, or `None` when the test must skip.
    ///
    /// `TINT2_TEST_DISPLAY` is mandatory when set: an invalid display name, a
    /// live display or a failed connection panics with a clear message, so an
    /// explicitly requested lab can never make tests pass by skipping. Without
    /// it, the behaviour of [`test_display`] is kept and an unreachable display
    /// skips the test.
    pub(crate) fn test_display_required() -> Option<X11> {
        let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
        let display = if explicit {
            match std::env::var("TINT2_TEST_DISPLAY") {
                Ok(display) => display,
                Err(error) => panic!("TINT2_TEST_DISPLAY is not valid UTF-8: {error}"),
            }
        } else {
            test_display()?
        };

        assert!(
            !display.is_empty(),
            "TINT2_TEST_DISPLAY is set but empty; point it at the Xephyr lab (for example :99)"
        );
        assert!(
            !is_live_display(&display),
            "refusing to connect to live display {display}; \
             TINT2_TEST_DISPLAY must name the Xephyr lab (for example :99)"
        );

        match X11::connect_to(Some(&display)) {
            Ok(x11) => Some(x11),
            Err(error) if explicit => panic!(
                "TINT2_TEST_DISPLAY={display} is set but the connection failed: {error}; \
                 start the Xephyr lab or unset TINT2_TEST_DISPLAY"
            ),
            Err(error) => {
                eprintln!("skipping X11 test on {display}: cannot connect: {error}");
                None
            }
        }
    }

    #[test]
    fn live_display_detection_rejects_display_zero() {
        for display in [
            ":0",
            ":0.0",
            ":00",
            "unix:0",
            "localhost:0",
            "[::1]:0",
            "hostname:0",
            "localhost:0.0",
            "localhost:",
            "localhost",
        ] {
            assert!(
                is_live_display(display),
                "{display} must be treated as live"
            );
        }
        for display in [":1", ":01", ":99", ":0x", "unix:99", "localhost:1", ""] {
            assert!(!is_live_display(display), "{display} must not be live");
        }
    }
}
