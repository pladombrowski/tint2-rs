//! XEmbed system tray protocol helpers, ported from
//! `tint2/src/systray/systraybar.c` and the freedesktop system tray /
//! XEmbed specifications.
//!
//! This module is deliberately X11-only: it interns the tray atoms, creates
//! the selection and embed-parent windows, and sends the protocol messages.
//! The icon lifecycle and layout live in `tint2-app::runtime::systray`.

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, BackPixmap, ClientMessageEvent, Colormap, ConnectionExt as _, CreateWindowAux,
    EventMask, StackMode, UNMAP_NOTIFY_EVENT, UnmapNotifyEvent, Visualid, Window, WindowClass,
};

use crate::conn::{X11, X11Error};

/// `SYSTEM_TRAY_REQUEST_DOCK`, the only opcode tint2 handles.
pub const SYSTEM_TRAY_REQUEST_DOCK: u32 = 0;
/// `SYSTEM_TRAY_BEGIN_MESSAGE`: balloon messages are ignored.
pub const SYSTEM_TRAY_BEGIN_MESSAGE: u32 = 1;
/// `SYSTEM_TRAY_CANCEL_MESSAGE`: balloon messages are ignored.
pub const SYSTEM_TRAY_CANCEL_MESSAGE: u32 = 2;
/// `XEMBED_EMBEDDED_NOTIFY` opcode.
pub const XEMBED_EMBEDDED_NOTIFY: u32 = 0;
/// `CurrentTime` in the X11 protocol.
pub const CURRENT_TIME: u32 = 0;

/// Atoms used by the tray manager and the dock client.
#[derive(Clone, Copy, Debug)]
pub struct TrayAtoms {
    /// `_NET_SYSTEM_TRAY_S<screen>`; owning it makes us the tray manager.
    pub selection: Atom,
    /// `_NET_SYSTEM_TRAY_OPCODE`: client message type for dock requests.
    pub opcode: Atom,
    /// `_NET_SYSTEM_TRAY_MESSAGE_DATA`: balloon payload message.
    pub message_data: Atom,
    /// `_NET_SYSTEM_TRAY_ORIENTATION` (0 = horizontal).
    pub orientation: Atom,
    /// `_NET_SYSTEM_TRAY_ICON_SIZE`.
    pub icon_size: Atom,
    /// `_NET_SYSTEM_TRAY_PADDING`.
    pub padding: Atom,
    /// `_NET_SYSTEM_TRAY_VISUAL` (`VISUALID`).
    pub visual: Atom,
    /// `MANAGER`, sent to the root when the selection is acquired.
    pub manager: Atom,
    /// `_XEMBED` client message type.
    pub xembed: Atom,
    /// `_XEMBED_INFO`, read-only for tint2 (it never writes it).
    pub xembed_info: Atom,
}

impl TrayAtoms {
    /// Resolves every tray atom for `x11`'s current screen.
    ///
    /// The task-6 atom table already carries all but `_NET_SYSTEM_TRAY_VISUAL`,
    /// which C interns on demand; do the same here so the shared table stays
    /// exactly the C field list.
    pub fn new(x11: &X11) -> Result<Self, X11Error> {
        let visual = x11
            .conn
            .intern_atom(false, b"_NET_SYSTEM_TRAY_VISUAL")?
            .reply()?
            .atom;
        Ok(Self {
            selection: x11.atoms.net_system_tray_screen,
            opcode: x11.atoms.net_system_tray_opcode,
            message_data: x11.atoms.net_system_tray_message_data,
            orientation: x11.atoms.net_system_tray_orientation,
            icon_size: x11.atoms.net_system_tray_icon_size,
            padding: x11.atoms.net_system_tray_padding,
            visual,
            manager: x11.atoms.manager,
            xembed: x11.atoms.xembed,
            xembed_info: x11.atoms.xembed_info,
        })
    }
}

/// One parsed `_NET_SYSTEM_TRAY_OPCODE` request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayRequest {
    /// Opcode 0: dock `window`.
    Dock(Window),
    /// Opcode 1: begin a balloon message; ignored by tint2.
    BeginMessage,
    /// Opcode 2: cancel a balloon message; ignored by tint2.
    CancelMessage,
    /// Any other opcode.
    Unknown(u32),
}

/// Parses the opcode/argument fields of a system tray client message.
///
/// Per the specification `data[1]` is the opcode and `data[2]` is its
/// argument; the first word is the event timestamp and is ignored.
pub fn parse_request(data: [u32; 5]) -> TrayRequest {
    match data[1] {
        SYSTEM_TRAY_REQUEST_DOCK => TrayRequest::Dock(data[2]),
        SYSTEM_TRAY_BEGIN_MESSAGE => TrayRequest::BeginMessage,
        SYSTEM_TRAY_CANCEL_MESSAGE => TrayRequest::CancelMessage,
        opcode => TrayRequest::Unknown(opcode),
    }
}

/// Creates C's 1x1 selection-handle window as a root child.
pub fn create_selection_window(x11: &X11) -> Result<Window, X11Error> {
    let window = x11.conn.generate_id().map_err(X11Error::from)?;
    let aux = CreateWindowAux::new()
        .background_pixel(0)
        .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE);
    x11.conn
        .create_window(
            x11.screen_depth,
            window,
            x11.root,
            -1,
            -1,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11.default_visual.id,
            &aux,
        )?
        .check()?;
    Ok(window)
}

/// Destroys `window`, ignoring errors for windows that are already gone.
pub fn destroy_window(x11: &X11, window: Window) {
    if window != 0 {
        let _ = x11.conn.destroy_window(window);
    }
}

/// Makes `owner` the selection owner, with `CurrentTime` like C.
pub fn own_selection(x11: &X11, selection: Atom, owner: Window) -> Result<(), X11Error> {
    x11.conn
        .set_selection_owner(owner, selection, CURRENT_TIME)?;
    Ok(())
}

/// Returns the current owner of `selection`, or `None` when unowned.
pub fn selection_owner(x11: &X11, selection: Atom) -> Result<Option<Window>, X11Error> {
    let owner = x11.selection_owner(selection)?;
    Ok((owner != 0).then_some(owner))
}

/// Sets the three fixed tray properties (`ORIENTATION`, `PADDING`, `VISUAL`)
/// and the `ICON_SIZE` property when `icon_size > 0`.
pub fn set_tray_properties(
    x11: &X11,
    atoms: TrayAtoms,
    window: Window,
    icon_size: i32,
    visual: Visualid,
) -> Result<(), X11Error> {
    // v0.3 trayer specification: tint2 is always horizontal, even on a
    // vertical panel, like C.
    x11.set_property_u32(window, atoms.orientation, AtomEnum::CARDINAL.into(), &[0])?;
    x11.set_property_u32(window, atoms.padding, AtomEnum::CARDINAL.into(), &[0])?;
    x11.set_property_u32(window, atoms.visual, AtomEnum::VISUALID.into(), &[visual])?;
    if icon_size > 0 {
        x11.set_property_u32(
            window,
            atoms.icon_size,
            AtomEnum::CARDINAL.into(),
            &[icon_size as u32],
        )?;
    }
    Ok(())
}

/// Sends the `MANAGER` announcement to the root with `StructureNotifyMask`.
pub fn send_manager(x11: &X11, manager: Atom, selection: Atom, owner: Window) {
    let event = ClientMessageEvent::new(
        32,
        x11.root,
        manager,
        [CURRENT_TIME, selection, owner, 0, 0],
    );
    let _ = x11
        .conn
        .send_event(false, x11.root, EventMask::STRUCTURE_NOTIFY, event);
}

/// Sends a 32-bit client message to `window` with no propagation.
pub fn send_client_message(x11: &X11, window: Window, message_type: Atom, data: [u32; 5]) {
    let event = ClientMessageEvent::new(32, window, message_type, data);
    let _ = x11
        .conn
        .send_event(false, window, EventMask::NO_EVENT, event);
}

/// Sends `_XEMBED` embedded-notify to a freshly reparented icon.
pub fn send_embedded_notify(x11: &X11, xembed: Atom, icon: Window, parent: Window) {
    send_client_message(
        x11,
        icon,
        xembed,
        [CURRENT_TIME, XEMBED_EMBEDDED_NOTIFY, 0, parent, 0],
    );
}

/// `XWithdrawWindow`: unmaps the icon and sends the synthetic `UnmapNotify`
/// to the root with `SubstructureNotify|SubstructureRedirectMask`.
///
/// The window manager needs that synthetic event to clear its withdrawal
/// bookkeeping, exactly like Xlib's `XWithdrawWindow` (which C calls before
/// reparenting the tray icon).
pub fn withdraw_window(x11: &X11, window: Window) -> Result<(), X11Error> {
    x11.conn.unmap_window(window)?.check()?;
    let event = UnmapNotifyEvent {
        response_type: UNMAP_NOTIFY_EVENT,
        sequence: 0,
        event: x11.root,
        window,
        from_configure: false,
    };
    x11.conn.send_event(
        false,
        x11.root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        event,
    )?;
    x11.flush()?;
    Ok(())
}

/// Reparents `window` to `(x, y)` of `parent`.
pub fn reparent_window(
    x11: &X11,
    window: Window,
    parent: Window,
    x: i16,
    y: i16,
) -> Result<(), X11Error> {
    x11.conn.reparent_window(window, parent, x, y)?.check()?;
    Ok(())
}

/// Moves and resizes `window`, clamping to the X11 unsigned dimension field.
pub fn move_resize_checked(
    x11: &X11,
    window: Window,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<(), X11Error> {
    let width = width.clamp(1, i32::from(u16::MAX)) as u32;
    let height = height.clamp(1, i32::from(u16::MAX)) as u32;
    x11.conn
        .configure_window(
            window,
            &x11rb::protocol::xproto::ConfigureWindowAux::new()
                .x(x)
                .y(y)
                .width(width)
                .height(height),
        )?
        .check()?;
    Ok(())
}

/// [`move_resize_checked`] for callers that cannot fail the surrounding pass.
pub fn move_resize(x11: &X11, window: Window, x: i32, y: i32, width: i32, height: i32) {
    let _ = move_resize_checked(x11, window, x, y, width, height);
}

/// Maps `window` and raises it above its siblings.
pub fn map_raised(x11: &X11, window: Window) {
    let _ = x11.conn.map_window(window);
    let _ = x11.conn.configure_window(
        window,
        &x11rb::protocol::xproto::ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
    );
}

/// Maps `window` without changing stacking order.
pub fn map_window(x11: &X11, window: Window) {
    let _ = x11.conn.map_window(window);
}

/// Unmaps `window`.
pub fn unmap_window(x11: &X11, window: Window) {
    let _ = x11.conn.unmap_window(window);
}

/// `XClearArea(display, window, 0, 0, 0, 0, True)`.
///
/// Used by the non-composited tray path so a real child icon repaints its
/// background after the panel redraw or a visibility change.
pub fn clear_area(x11: &X11, window: Window) {
    let _ = x11.conn.clear_area(true, window, 0, 0, 0, 0);
}

/// Selects the event mask C uses on docked icons.
///
/// `ResizeRedirectMask` turns a client's own size requests into
/// `ResizeRequest` events; `runtime::systray` answers them with the guarded
/// resize loop timing (`3 immediate`, `10 x 50 ms`, then `5000 ms`).
pub fn select_icon_events(x11: &X11, window: Window) {
    let _ = x11.conn.change_window_attributes(
        window,
        &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().event_mask(
            EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE | EventMask::RESIZE_REDIRECT,
        ),
    );
}

/// Clears every event selected on `window`.
pub fn deselect_events(x11: &X11, window: Window) {
    let _ = x11.conn.change_window_attributes(
        window,
        &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
    );
}

/// How the embedding parent's background should be set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParentBackground {
    /// Let the panel background show through (`ParentRelative`).
    ParentRelative,
    /// Opaque black background and border, used with the icon's own visual.
    Black,
}

/// Creates the window that embeds one icon, as a child of the panel window.
#[allow(clippy::too_many_arguments)]
pub fn create_icon_parent(
    x11: &X11,
    panel: Window,
    depth: u8,
    visual: Visualid,
    colormap: Option<Colormap>,
    width: i32,
    height: i32,
    background: ParentBackground,
) -> Result<Window, X11Error> {
    let window = x11.conn.generate_id().map_err(X11Error::from)?;
    let mut aux = CreateWindowAux::new();
    match background {
        ParentBackground::ParentRelative => {
            aux = aux.background_pixmap(Some(BackPixmap::PARENT_RELATIVE.into()));
        }
        ParentBackground::Black => {
            aux = aux.background_pixel(0).border_pixel(0);
        }
    }
    if let Some(colormap) = colormap {
        aux = aux.colormap(colormap);
    }
    x11.conn
        .create_window(
            depth,
            window,
            panel,
            0,
            0,
            width.clamp(1, i32::from(u16::MAX)) as u16,
            height.clamp(1, i32::from(u16::MAX)) as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &aux,
        )?
        .check()?;
    Ok(window)
}

/// Sets a 32-bit cardinal property.
pub fn set_cardinal(x11: &X11, window: Window, atom: Atom, value: u32) -> Result<(), X11Error> {
    x11.set_property_u32(window, atom, AtomEnum::CARDINAL.into(), &[value])
}

/// Reads `_NET_WM_PID` as a full `u32` (C truncates to 16 bits; the plan
/// deliberately keeps the whole value).
pub fn get_net_wm_pid(x11: &X11, window: Window) -> Option<u32> {
    x11.get_property_u32(window, x11.atoms.net_wm_pid, AtomEnum::CARDINAL.into())
        .ok()
        .and_then(|values| values.first().copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tray_opcodes_and_ignores_timestamp_field() {
        assert_eq!(parse_request([0xdead, 0, 42, 0, 0]), TrayRequest::Dock(42));
        assert_eq!(
            parse_request([0, SYSTEM_TRAY_BEGIN_MESSAGE, 0, 0, 0]),
            TrayRequest::BeginMessage
        );
        assert_eq!(
            parse_request([0, SYSTEM_TRAY_CANCEL_MESSAGE, 0, 0, 0]),
            TrayRequest::CancelMessage
        );
        assert_eq!(parse_request([0, 7, 0, 0, 0]), TrayRequest::Unknown(7));
    }
}
