//! The shared XCB connection and the tint2 property/message helpers.

use std::ffi::CString;
use std::os::fd::{AsRawFd, RawFd};

use x11rb::connection::Connection as _;
use x11rb::errors::{ConnectError, ConnectionError, ReplyError, ReplyOrIdError};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, Pixmap, PropMode, Window,
};
use x11rb::xcb_ffi::XCBConnection;

use crate::atoms::Atoms;
use crate::visual::{self, VisualInfo, XcbVisualTypeFfi};

/// A live connection to the X server plus the values tint2 resolves once at
/// startup: screen geometry, visuals, colormaps and atoms.
///
/// The cairo connection wrapper and the two `xcb_visualtype_t` mirrors are
/// private because cairo reads them while a surface or its shared device is
/// alive. Share `X11` as an `Rc<X11>`: [`crate::cairo_surface_for_pixmap`]
/// attaches one strong reference to each surface it creates and to that
/// surface's cairo XCB device, so surfaces and their derived surfaces may
/// outlive the caller's `Rc` without leaving cairo with dangling connection or
/// visual pointers.
pub struct X11 {
    pub conn: XCBConnection,
    pub screen_num: usize,
    pub root: Window,
    pub screen_width: u16,
    pub screen_height: u16,
    pub screen_depth: u8,
    pub default_visual: VisualInfo,
    pub argb_visual: Option<VisualInfo>,
    pub atoms: Atoms,
    pub(crate) cairo_conn: cairo::XCBConnection,
    pub(crate) default_visual_ffi: Box<XcbVisualTypeFfi>,
    pub(crate) argb_visual_ffi: Option<Box<XcbVisualTypeFfi>>,
}

impl X11 {
    /// Connects to the display in `$DISPLAY` and resolves screen, visuals and atoms.
    pub fn connect() -> Result<Self, X11Error> {
        Self::connect_to(None)
    }

    /// Connects to an explicit display name without consulting `$DISPLAY`.
    ///
    /// Public for integration tests that read `TINT2_TEST_DISPLAY`; callers
    /// must still refuse the live display themselves (`crate::is_live_display`).
    pub fn connect_to_display(display: &str) -> Result<Self, X11Error> {
        Self::connect_to(Some(display))
    }

    /// Connects to `display` (or `$DISPLAY` when `None`) and resolves screen,
    /// visuals and atoms. Used by the X11-gated tests so they can never fall
    /// back to the live display.
    pub(crate) fn connect_to(display: Option<&str>) -> Result<Self, X11Error> {
        let display = match display {
            Some(name) => Some(CString::new(name).map_err(|_| X11Error::InvalidDisplayName)?),
            None => None,
        };
        let (conn, screen_num) = XCBConnection::connect(display.as_deref())?;
        let screen = conn
            .setup()
            .roots
            .get(screen_num)
            .ok_or(X11Error::InvalidScreen)?;
        let root = screen.root;
        let screen_width = screen.width_in_pixels;
        let screen_height = screen.height_in_pixels;
        let screen_depth = screen.root_depth;
        let default_visual =
            visual::default_visual_info(screen).ok_or(X11Error::MissingDefaultVisual)?;
        let argb_visual = visual::find_argb_visual_on(&conn, screen_num)?;
        let atoms = Atoms::new(&conn, screen_num)?;

        // SAFETY: the raw pointer is owned by `conn`, which is stored alongside
        // the wrapper; `from_raw_none` borrows it rather than taking ownership.
        let cairo_conn = unsafe {
            cairo::XCBConnection::from_raw_none(
                conn.get_raw_xcb_connection() as *mut cairo::ffi::xcb_connection_t
            )
        };

        let default_visual_ffi = Box::new(XcbVisualTypeFfi::from_visual_info(&default_visual));
        let argb_visual_ffi = argb_visual
            .as_ref()
            .map(XcbVisualTypeFfi::from_visual_info)
            .map(Box::new);

        Ok(Self {
            conn,
            screen_num,
            root,
            screen_width,
            screen_height,
            screen_depth,
            default_visual,
            argb_visual,
            atoms,
            cairo_conn,
            default_visual_ffi,
            argb_visual_ffi,
        })
    }

    /// The XCB socket, suitable for `poll(2)`.
    ///
    /// The descriptor is owned by the connection and becomes invalid when
    /// `self` is dropped. Do not close it.
    pub fn fd(&self) -> RawFd {
        self.conn.as_raw_fd()
    }

    /// Flushes buffered requests to the server.
    pub fn flush(&self) -> Result<(), X11Error> {
        self.conn.flush()?;
        Ok(())
    }

    /// Flushes and performs a round-trip, so every request sent before this
    /// call has been processed by the server.
    pub fn sync(&self) -> Result<(), X11Error> {
        self.flush()?;
        self.conn.get_input_focus()?.reply()?;
        Ok(())
    }

    /// Sends a 32-bit `ClientMessage` exactly like C's `send_event32`.
    ///
    /// The event's `window` field is `win`, but the event is delivered to the
    /// root window with `SubstructureRedirect | SubstructureNotify` so the
    /// window manager and other EWMH clients receive it. This is the shape the
    /// C panel uses for `_NET_ACTIVE_WINDOW`, `_NET_CURRENT_DESKTOP` and tray
    /// messages.
    pub fn send_client_message(
        &self,
        win: Window,
        atom: Atom,
        data: [u32; 5],
    ) -> Result<(), X11Error> {
        let event = ClientMessageEvent::new(32, win, atom, data);
        self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )?;
        Ok(())
    }

    /// Reads a property exactly like C's `XGetWindowProperty(..., 0, 0x7fffffff, False, type, ...)`.
    ///
    /// A missing property, or one whose type does not match `ty`, yields a
    /// `format` of 0 and an empty value. Pass `AtomEnum::NONE.into()` as `ty`
    /// to accept any type.
    fn property_reply(
        &self,
        win: Window,
        atom: Atom,
        ty: Atom,
    ) -> Result<(u8, Atom, Vec<u8>), X11Error> {
        if win == 0 {
            return Ok((0, 0, Vec::new()));
        }
        let reply = self
            .conn
            .get_property(false, win, atom, ty, 0, 0x7fff_ffff)?
            .reply()?;
        Ok((reply.format, reply.type_, reply.value))
    }

    /// Reads a 32-bit property. Returns an empty vector when it is absent.
    pub fn get_property_u32(
        &self,
        win: Window,
        atom: Atom,
        ty: Atom,
    ) -> Result<Vec<u32>, X11Error> {
        let (format, _, value) = self.property_reply(win, atom, ty)?;
        match format {
            0 => Ok(Vec::new()),
            32 => Ok(decode_u32(&value)),
            got => Err(X11Error::UnexpectedFormat { expected: 32, got }),
        }
    }

    /// Reads a 32-bit property while distinguishing an absent property from a
    /// present but empty one.
    ///
    /// `Ok(None)` means the property is absent (or has a different type);
    /// `Ok(Some(vec![]))` means it exists with zero items. `Err` is a
    /// connection/format failure. Callers that must not lose state when a
    /// property disappears, such as `_NET_CLIENT_LIST`, use this instead of
    /// [`Self::get_property_u32`].
    pub fn get_property_u32_optional(
        &self,
        win: Window,
        atom: Atom,
        ty: Atom,
    ) -> Result<Option<Vec<u32>>, X11Error> {
        let (format, type_, value) = self.property_reply(win, atom, ty)?;
        if type_ == 0 || (ty != AtomEnum::NONE.into() && type_ != ty) {
            return Ok(None);
        }
        match format {
            0 | 32 => Ok(Some(decode_u32(&value))),
            got => Err(X11Error::UnexpectedFormat { expected: 32, got }),
        }
    }

    /// Reads an 8-bit property. Returns an empty vector when it is absent.
    pub fn get_property_bytes(
        &self,
        win: Window,
        atom: Atom,
        ty: Atom,
    ) -> Result<Vec<u8>, X11Error> {
        let (format, _, value) = self.property_reply(win, atom, ty)?;
        match format {
            0 => Ok(Vec::new()),
            8 => Ok(value),
            got => Err(X11Error::UnexpectedFormat { expected: 8, got }),
        }
    }

    /// Reads a list of atoms (`ATOM`/32). Returns an empty vector when absent.
    pub fn get_property_atoms(&self, win: Window, atom: Atom) -> Result<Vec<Atom>, X11Error> {
        self.get_property_u32(win, atom, AtomEnum::ATOM.into())
    }

    /// Replaces a 32-bit property.
    pub fn set_property_u32(
        &self,
        win: Window,
        atom: Atom,
        ty: Atom,
        values: &[u32],
    ) -> Result<(), X11Error> {
        let mut bytes = Vec::with_capacity(values.len() * 4);
        for value in values {
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
        self.conn.change_property(
            PropMode::REPLACE,
            win,
            atom,
            ty,
            32,
            u32::try_from(values.len()).map_err(|_| X11Error::PropertyTooLarge)?,
            &bytes,
        )?;
        Ok(())
    }

    /// Replaces an 8-bit property.
    pub fn set_property_bytes(
        &self,
        win: Window,
        atom: Atom,
        ty: Atom,
        values: &[u8],
    ) -> Result<(), X11Error> {
        self.conn.change_property(
            PropMode::REPLACE,
            win,
            atom,
            ty,
            8,
            u32::try_from(values.len()).map_err(|_| X11Error::PropertyTooLarge)?,
            values,
        )?;
        Ok(())
    }

    /// Deletes a property, ignoring the case where it does not exist.
    pub fn delete_property(&self, win: Window, atom: Atom) -> Result<(), X11Error> {
        self.conn.delete_property(win, atom)?;
        Ok(())
    }

    /// The root wallpaper pixmap, exactly like C `get_root_pixmap`.
    ///
    /// Reads `_XROOTPMAP_ID` first, then `_XROOTMAP_ID`, as type `PIXMAP`.
    /// Missing or unreadable properties yield `None`; a failed connection read
    /// is logged and treated like "no wallpaper" so a panel can still start
    /// with a black fake-transparency background.
    pub fn root_pixmap(&self) -> Option<Pixmap> {
        for atom in [self.atoms.xrootpmap_id, self.atoms.xrootmap_id] {
            match self.get_property_u32(self.root, atom, AtomEnum::PIXMAP.into()) {
                Ok(values) => {
                    if let Some(&pixmap) = values.first()
                        && pixmap != 0
                    {
                        return Some(pixmap);
                    }
                }
                Err(error) => {
                    tint2_core::tint2_log!("cannot read root pixmap property: {error}");
                }
            }
        }
        None
    }

    /// Returns the owner of `selection`, or 0 when it is unowned.
    ///
    /// Used for `_NET_WM_CM_S0` compositor detection in [`Self::real_transparency`].
    pub fn selection_owner(&self, selection: Atom) -> Result<Window, X11Error> {
        Ok(self.conn.get_selection_owner(selection)?.reply()?.owner)
    }

    /// True when an ARGB visual exists, a compositor owns `_NET_WM_CM_S0` and
    /// the caller did not request fake transparency, like C
    /// `server_init_visual`.
    pub fn compositor_owner(&self) -> Option<Window> {
        match self.selection_owner(self.atoms.net_wm_cm_s0) {
            Ok(owner) if owner != 0 => Some(owner),
            Ok(_) => None,
            Err(error) => {
                tint2_core::tint2_log!("cannot query the compositor selection: {error}");
                None
            }
        }
    }

    /// True when real transparency is possible: an ARGB visual is available
    /// and a compositor owns `_NET_WM_CM_S0`.
    pub fn real_transparency(&self) -> bool {
        self.argb_visual.is_some() && self.compositor_owner().is_some()
    }
}

fn decode_u32(value: &[u8]) -> Vec<u32> {
    value
        .chunks_exact(4)
        .map(|chunk| u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

/// Everything that can go wrong while setting up or using the X11 layer.
#[derive(Debug)]
pub enum X11Error {
    /// Could not open the display.
    Connect(ConnectError),
    /// The connection broke.
    Connection(ConnectionError),
    /// The server rejected a request, or its reply could not be parsed.
    Reply(ReplyError),
    /// The server ran out of resource IDs.
    IdsExhausted,
    /// A cairo call failed.
    Cairo(cairo::Error),
    /// The display exposes no screen matching the connection's screen number.
    InvalidScreen,
    /// An explicit display name contains a NUL byte.
    InvalidDisplayName,
    /// The screen has no default visual record for its root visual.
    MissingDefaultVisual,
    /// A 32-bit drawable was requested but no ARGB visual is available.
    NoArgbVisual,
    /// A cairo surface unexpectedly has no device to keep alive.
    NoCairoDevice,
    /// The requested drawable depth does not match the chosen visual.
    DepthMismatch { requested: u8, visual: u8 },
    /// A property was read with a helper for the wrong wire format.
    UnexpectedFormat { expected: u8, got: u8 },
    /// A property list is too long for the X11 request format field.
    PropertyTooLarge,
    /// `GetImage` returned data that cannot be decoded.
    ImageData(String),
}

impl std::fmt::Display for X11Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(error) => write!(f, "cannot connect to X11: {error}"),
            Self::Connection(error) => write!(f, "X11 connection error: {error}"),
            Self::Reply(error) => write!(f, "X11 request failed: {error}"),
            Self::IdsExhausted => f.write_str("X11 resource IDs exhausted"),
            Self::Cairo(error) => write!(f, "cairo error: {error}"),
            Self::InvalidScreen => f.write_str("X server reported no usable screen"),
            Self::InvalidDisplayName => f.write_str("display name contains a NUL byte"),
            Self::MissingDefaultVisual => {
                f.write_str("screen has no record for its default visual")
            }
            Self::NoArgbVisual => f.write_str("no 32-bit ARGB visual available"),
            Self::NoCairoDevice => f.write_str("cairo surface has no device"),
            Self::DepthMismatch { requested, visual } => {
                write!(
                    f,
                    "drawable depth {requested} does not match visual depth {visual}"
                )
            }
            Self::UnexpectedFormat { expected, got } => {
                write!(f, "property format {got}, expected {expected}")
            }
            Self::PropertyTooLarge => f.write_str("property value is too large for X11"),
            Self::ImageData(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for X11Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Connect(error) => Some(error),
            Self::Connection(error) => Some(error),
            Self::Reply(error) => Some(error),
            Self::Cairo(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ConnectError> for X11Error {
    fn from(error: ConnectError) -> Self {
        Self::Connect(error)
    }
}

impl From<ConnectionError> for X11Error {
    fn from(error: ConnectionError) -> Self {
        Self::Connection(error)
    }
}

impl From<ReplyError> for X11Error {
    fn from(error: ReplyError) -> Self {
        Self::Reply(error)
    }
}

impl From<ReplyOrIdError> for X11Error {
    fn from(error: ReplyOrIdError) -> Self {
        match error {
            ReplyOrIdError::IdsExhausted => Self::IdsExhausted,
            ReplyOrIdError::ConnectionError(error) => Self::Connection(error),
            ReplyOrIdError::X11Error(error) => Self::Reply(ReplyError::X11Error(error)),
        }
    }
}

impl From<cairo::Error> for X11Error {
    fn from(error: cairo::Error) -> Self {
        Self::Cairo(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_u32_chunks_in_native_order() {
        let mut bytes = Vec::new();
        for value in [0u32, 1, 0xdead_beef, u32::MAX] {
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
        assert_eq!(decode_u32(&bytes), vec![0, 1, 0xdead_beef, u32::MAX]);
        assert!(decode_u32(&[]).is_empty());
        // A trailing partial word is ignored rather than panicking.
        assert_eq!(decode_u32(&[1, 2, 3]), Vec::<u32>::new());
    }

    #[test]
    fn depth_mismatch_explains_the_mismatch() {
        let error = X11Error::DepthMismatch {
            requested: 32,
            visual: 24,
        };
        assert_eq!(
            error.to_string(),
            "drawable depth 32 does not match visual depth 24"
        );
    }
}
