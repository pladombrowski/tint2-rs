//! The interned atom table, ported field-for-field from
//! `tint2/src/util/server.c::server_init_atoms`.
//!
//! Each field name is the atom name lowercased with the leading underscore
//! removed; the remaining underscores become separators. Examples:
//!
//! | Field | Atom |
//! |---|---|
//! | `xrootpmap_id` | `_XROOTPMAP_ID` |
//! | `xrootmap_id` | `_XROOTMAP_ID` |
//! | `net_wm_name` | `_NET_WM_NAME` |
//! | `wm_state` | `WM_STATE` |
//! | `motif_wm_hints` | `_MOTIF_WM_HINTS` |
//! | `swm_vroot` | `__SWM_VROOT` |
//! | `xsettings_screen` | `_XSETTINGS_S<screen>` |
//! | `net_system_tray_screen` | `_NET_SYSTEM_TRAY_S<screen>` |
//! | `net_wm_cm_s0` | `_NET_WM_CM_S0` |
//! | `tint2_refresh_execp` | `_TINT2_REFRESH_EXECP` |
//!
//! Task 6 also interns three atoms C reaches through Xlib and therefore never
//! puts in its table: `WM_CLASS` (task application), `WM_TRANSIENT_FOR`
//! (transient chain) and `WM_CHANGE_STATE` (iconify request). The first two
//! are Xlib predefined atoms; `WM_CHANGE_STATE` is interned by `XIconifyWindow`
//! on first use. They are interned with `only_if_exists = false` like the
//! rest, so their values match Xlib's.
//!
//! Every atom is interned with `only_if_exists = false`, as C does, except
//! `_NET_WM_PID`, which uses `true`.
//!
//! To request "any property type" in the property helpers use
//! `x11rb::protocol::xproto::AtomEnum::NONE.into()`: in x11rb 0.14 `Atom` is a
//! `u32` alias, so `Atom::NONE` does not exist.

use x11rb::protocol::xproto::{Atom, intern_atom};
use x11rb::xcb_ffi::XCBConnection;

use crate::conn::X11Error;

/// All atoms tint2 needs, interned once per connection.
#[derive(Clone, Copy, Debug)]
pub struct Atoms {
    pub xrootpmap_id: Atom,
    pub xrootmap_id: Atom,
    pub net_current_desktop: Atom,
    pub net_number_of_desktops: Atom,
    pub net_desktop_names: Atom,
    pub net_desktop_geometry: Atom,
    pub net_desktop_viewport: Atom,
    pub net_workarea: Atom,
    pub net_active_window: Atom,
    pub net_wm_window_type: Atom,
    pub net_wm_state_skip_pager: Atom,
    pub net_wm_state_skip_taskbar: Atom,
    pub net_wm_state_sticky: Atom,
    pub net_wm_state_demands_attention: Atom,
    pub net_wm_window_type_dock: Atom,
    pub net_wm_window_type_desktop: Atom,
    pub net_wm_window_type_toolbar: Atom,
    pub net_wm_window_type_menu: Atom,
    pub net_wm_window_type_splash: Atom,
    pub net_wm_window_type_dialog: Atom,
    pub net_wm_window_type_normal: Atom,
    pub net_wm_desktop: Atom,
    pub wm_state: Atom,
    pub net_wm_state: Atom,
    pub net_wm_state_maximized_vert: Atom,
    pub net_wm_state_maximized_horz: Atom,
    pub net_wm_state_shaded: Atom,
    pub net_wm_state_hidden: Atom,
    pub net_wm_state_below: Atom,
    pub net_wm_state_above: Atom,
    pub net_wm_state_modal: Atom,
    pub net_client_list: Atom,
    pub net_wm_visible_name: Atom,
    pub net_wm_name: Atom,
    pub net_wm_strut: Atom,
    pub net_wm_icon: Atom,
    pub net_wm_icon_geometry: Atom,
    pub net_wm_icon_name: Atom,
    pub net_close_window: Atom,
    pub utf8_string: Atom,
    pub net_supporting_wm_check: Atom,
    pub net_wm_cm_s0: Atom,
    pub net_wm_strut_partial: Atom,
    pub wm_name: Atom,
    pub swm_vroot: Atom,
    pub motif_wm_hints: Atom,
    pub wm_hints: Atom,
    pub xsettings_screen: Atom,
    pub xsettings_settings: Atom,
    pub net_system_tray_screen: Atom,
    pub net_system_tray_opcode: Atom,
    pub manager: Atom,
    pub net_system_tray_message_data: Atom,
    pub net_system_tray_orientation: Atom,
    pub net_system_tray_icon_size: Atom,
    pub net_system_tray_padding: Atom,
    pub xembed: Atom,
    pub xembed_info: Atom,
    pub net_wm_pid: Atom,
    pub xdnd_aware: Atom,
    pub xdnd_enter: Atom,
    pub xdnd_position: Atom,
    pub xdnd_status: Atom,
    pub xdnd_drop: Atom,
    pub xdnd_leave: Atom,
    pub xdnd_selection: Atom,
    pub xdnd_type_list: Atom,
    pub xdnd_action_copy: Atom,
    pub xdnd_finished: Atom,
    pub targets: Atom,
    pub tint2_refresh_execp: Atom,
    /// Task 38: `_NET_STARTUP_INFO` (libsn message chunks).
    pub net_startup_info: Atom,
    /// Task 38: `_NET_STARTUP_INFO_BEGIN` (first libsn message chunk).
    pub net_startup_info_begin: Atom,
    /// Task 38: `_NET_STARTUP_ID` (window -> launch id).
    pub net_startup_id: Atom,
    /// Task 6 extra: `WM_CLASS` (Xlib predefined atom).
    pub wm_class: Atom,
    /// Task 6 extra: `WM_CHANGE_STATE` (Xlib predefined atom).
    pub wm_change_state: Atom,
    /// Task 6 extra: `WM_TRANSIENT_FOR` (Xlib predefined atom).
    pub wm_transient_for: Atom,
}

fn intern(conn: &XCBConnection, name: &str, only_if_exists: bool) -> Result<Atom, X11Error> {
    Ok(intern_atom(conn, only_if_exists, name.as_bytes())?
        .reply()?
        .atom)
}

impl Atoms {
    /// Interns the complete tint2 table for `screen`.
    pub fn new(conn: &XCBConnection, screen: usize) -> Result<Self, X11Error> {
        Ok(Self {
            xrootpmap_id: intern(conn, "_XROOTPMAP_ID", false)?,
            xrootmap_id: intern(conn, "_XROOTMAP_ID", false)?,
            net_current_desktop: intern(conn, "_NET_CURRENT_DESKTOP", false)?,
            net_number_of_desktops: intern(conn, "_NET_NUMBER_OF_DESKTOPS", false)?,
            net_desktop_names: intern(conn, "_NET_DESKTOP_NAMES", false)?,
            net_desktop_geometry: intern(conn, "_NET_DESKTOP_GEOMETRY", false)?,
            net_desktop_viewport: intern(conn, "_NET_DESKTOP_VIEWPORT", false)?,
            net_workarea: intern(conn, "_NET_WORKAREA", false)?,
            net_active_window: intern(conn, "_NET_ACTIVE_WINDOW", false)?,
            net_wm_window_type: intern(conn, "_NET_WM_WINDOW_TYPE", false)?,
            net_wm_state_skip_pager: intern(conn, "_NET_WM_STATE_SKIP_PAGER", false)?,
            net_wm_state_skip_taskbar: intern(conn, "_NET_WM_STATE_SKIP_TASKBAR", false)?,
            net_wm_state_sticky: intern(conn, "_NET_WM_STATE_STICKY", false)?,
            net_wm_state_demands_attention: intern(conn, "_NET_WM_STATE_DEMANDS_ATTENTION", false)?,
            net_wm_window_type_dock: intern(conn, "_NET_WM_WINDOW_TYPE_DOCK", false)?,
            net_wm_window_type_desktop: intern(conn, "_NET_WM_WINDOW_TYPE_DESKTOP", false)?,
            net_wm_window_type_toolbar: intern(conn, "_NET_WM_WINDOW_TYPE_TOOLBAR", false)?,
            net_wm_window_type_menu: intern(conn, "_NET_WM_WINDOW_TYPE_MENU", false)?,
            net_wm_window_type_splash: intern(conn, "_NET_WM_WINDOW_TYPE_SPLASH", false)?,
            net_wm_window_type_dialog: intern(conn, "_NET_WM_WINDOW_TYPE_DIALOG", false)?,
            net_wm_window_type_normal: intern(conn, "_NET_WM_WINDOW_TYPE_NORMAL", false)?,
            net_wm_desktop: intern(conn, "_NET_WM_DESKTOP", false)?,
            wm_state: intern(conn, "WM_STATE", false)?,
            net_wm_state: intern(conn, "_NET_WM_STATE", false)?,
            net_wm_state_maximized_vert: intern(conn, "_NET_WM_STATE_MAXIMIZED_VERT", false)?,
            net_wm_state_maximized_horz: intern(conn, "_NET_WM_STATE_MAXIMIZED_HORZ", false)?,
            net_wm_state_shaded: intern(conn, "_NET_WM_STATE_SHADED", false)?,
            net_wm_state_hidden: intern(conn, "_NET_WM_STATE_HIDDEN", false)?,
            net_wm_state_below: intern(conn, "_NET_WM_STATE_BELOW", false)?,
            net_wm_state_above: intern(conn, "_NET_WM_STATE_ABOVE", false)?,
            net_wm_state_modal: intern(conn, "_NET_WM_STATE_MODAL", false)?,
            net_client_list: intern(conn, "_NET_CLIENT_LIST", false)?,
            net_wm_visible_name: intern(conn, "_NET_WM_VISIBLE_NAME", false)?,
            net_wm_name: intern(conn, "_NET_WM_NAME", false)?,
            net_wm_strut: intern(conn, "_NET_WM_STRUT", false)?,
            net_wm_icon: intern(conn, "_NET_WM_ICON", false)?,
            net_wm_icon_geometry: intern(conn, "_NET_WM_ICON_GEOMETRY", false)?,
            net_wm_icon_name: intern(conn, "_NET_WM_ICON_NAME", false)?,
            net_close_window: intern(conn, "_NET_CLOSE_WINDOW", false)?,
            utf8_string: intern(conn, "UTF8_STRING", false)?,
            net_supporting_wm_check: intern(conn, "_NET_SUPPORTING_WM_CHECK", false)?,
            net_wm_cm_s0: intern(conn, "_NET_WM_CM_S0", false)?,
            net_wm_strut_partial: intern(conn, "_NET_WM_STRUT_PARTIAL", false)?,
            wm_name: intern(conn, "WM_NAME", false)?,
            swm_vroot: intern(conn, "__SWM_VROOT", false)?,
            motif_wm_hints: intern(conn, "_MOTIF_WM_HINTS", false)?,
            wm_hints: intern(conn, "WM_HINTS", false)?,
            xsettings_screen: intern(conn, &format!("_XSETTINGS_S{screen}"), false)?,
            xsettings_settings: intern(conn, "_XSETTINGS_SETTINGS", false)?,
            net_system_tray_screen: intern(conn, &format!("_NET_SYSTEM_TRAY_S{screen}"), false)?,
            net_system_tray_opcode: intern(conn, "_NET_SYSTEM_TRAY_OPCODE", false)?,
            manager: intern(conn, "MANAGER", false)?,
            net_system_tray_message_data: intern(conn, "_NET_SYSTEM_TRAY_MESSAGE_DATA", false)?,
            net_system_tray_orientation: intern(conn, "_NET_SYSTEM_TRAY_ORIENTATION", false)?,
            net_system_tray_icon_size: intern(conn, "_NET_SYSTEM_TRAY_ICON_SIZE", false)?,
            net_system_tray_padding: intern(conn, "_NET_SYSTEM_TRAY_PADDING", false)?,
            xembed: intern(conn, "_XEMBED", false)?,
            xembed_info: intern(conn, "_XEMBED_INFO", false)?,
            net_wm_pid: intern(conn, "_NET_WM_PID", true)?,
            xdnd_aware: intern(conn, "XdndAware", false)?,
            xdnd_enter: intern(conn, "XdndEnter", false)?,
            xdnd_position: intern(conn, "XdndPosition", false)?,
            xdnd_status: intern(conn, "XdndStatus", false)?,
            xdnd_drop: intern(conn, "XdndDrop", false)?,
            xdnd_leave: intern(conn, "XdndLeave", false)?,
            xdnd_selection: intern(conn, "XdndSelection", false)?,
            xdnd_type_list: intern(conn, "XdndTypeList", false)?,
            xdnd_action_copy: intern(conn, "XdndActionCopy", false)?,
            xdnd_finished: intern(conn, "XdndFinished", false)?,
            targets: intern(conn, "TARGETS", false)?,
            tint2_refresh_execp: intern(conn, "_TINT2_REFRESH_EXECP", false)?,
            net_startup_info: intern(conn, "_NET_STARTUP_INFO", false)?,
            net_startup_info_begin: intern(conn, "_NET_STARTUP_INFO_BEGIN", false)?,
            net_startup_id: intern(conn, "_NET_STARTUP_ID", false)?,
            wm_class: intern(conn, "WM_CLASS", false)?,
            wm_change_state: intern(conn, "WM_CHANGE_STATE", false)?,
            wm_transient_for: intern(conn, "WM_TRANSIENT_FOR", false)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::X11;
    use crate::test_support::test_display_required;
    use x11rb::protocol::xproto::get_atom_name;

    fn atom_name(x11: &X11, atom: Atom) -> String {
        let reply = get_atom_name(&x11.conn, atom)
            .expect("send GetAtomName")
            .reply()
            .expect("GetAtomName reply");
        String::from_utf8_lossy(&reply.name).into_owned()
    }

    #[test]
    fn representative_atoms_resolve_and_screen_atoms_match() {
        let Some(x11) = test_display_required() else {
            return;
        };

        let expected = [
            (x11.atoms.xrootpmap_id, "_XROOTPMAP_ID"),
            (x11.atoms.xrootmap_id, "_XROOTMAP_ID"),
            (x11.atoms.net_current_desktop, "_NET_CURRENT_DESKTOP"),
            (x11.atoms.net_wm_name, "_NET_WM_NAME"),
            (
                x11.atoms.net_supporting_wm_check,
                "_NET_SUPPORTING_WM_CHECK",
            ),
            (x11.atoms.net_wm_cm_s0, "_NET_WM_CM_S0"),
            (x11.atoms.wm_state, "WM_STATE"),
            (x11.atoms.wm_name, "WM_NAME"),
            (x11.atoms.motif_wm_hints, "_MOTIF_WM_HINTS"),
            (x11.atoms.utf8_string, "UTF8_STRING"),
            (x11.atoms.swm_vroot, "__SWM_VROOT"),
            (x11.atoms.manager, "MANAGER"),
            (x11.atoms.xdnd_aware, "XdndAware"),
            (x11.atoms.xdnd_finished, "XdndFinished"),
            (x11.atoms.targets, "TARGETS"),
            (x11.atoms.tint2_refresh_execp, "_TINT2_REFRESH_EXECP"),
            (x11.atoms.net_startup_info, "_NET_STARTUP_INFO"),
            (x11.atoms.net_startup_info_begin, "_NET_STARTUP_INFO_BEGIN"),
            (x11.atoms.net_startup_id, "_NET_STARTUP_ID"),
            (x11.atoms.wm_class, "WM_CLASS"),
            (x11.atoms.wm_change_state, "WM_CHANGE_STATE"),
            (x11.atoms.wm_transient_for, "WM_TRANSIENT_FOR"),
        ];
        for (atom, name) in expected {
            assert_ne!(atom, 0, "{name} did not resolve");
            assert_eq!(atom_name(&x11, atom), name);
        }

        let screen = x11.screen_num;
        assert_eq!(
            atom_name(&x11, x11.atoms.xsettings_screen),
            format!("_XSETTINGS_S{screen}")
        );
        assert_eq!(
            atom_name(&x11, x11.atoms.net_system_tray_screen),
            format!("_NET_SYSTEM_TRAY_S{screen}")
        );
    }
}
