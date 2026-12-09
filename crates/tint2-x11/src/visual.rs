//! Visual selection, colormaps and cairo XCB surfaces, ported from
//! `tint2/src/util/server.c::server_init_visual`.

use std::os::raw::c_void;
use std::rc::Rc;

use x11rb::connection::Connection as _;
use x11rb::errors::ConnectionError;
use x11rb::protocol::render::{self, PictType};
use x11rb::protocol::xproto::{
    Colormap, ColormapAlloc, ConnectionExt as _, Pixmap, Screen, VisualClass, Visualtype,
};
use x11rb::xcb_ffi::XCBConnection;

use crate::conn::{X11, X11Error};

/// Keep-alive attached to every cairo surface built by
/// [`cairo_surface_for_pixmap`] and to that surface's shared cairo XCB device.
///
/// The surface and any surface derived from it (`create_similar`, snapshots,
/// groups) may outlive the caller's `Rc<X11>`, but they must never outlive the
/// connection and visual mirrors cairo points at. Attaching the same strong
/// reference to both the surface and the device means:
///
/// * the surface keeps `X11` alive on its own, and
/// * derived surfaces keep the device alive, so the device's copy of the
///   reference keeps `X11` alive after the original surface is destroyed.
///
/// cairo may cache the XCB device for as long as the connection is referenced,
/// so `X11` can legitimately stay alive until cairo finishes/destroys the
/// device (often at process exit).
static SURFACE_KEEPALIVE: cairo::UserDataKey<X11> = cairo::UserDataKey::new();

/// The subset of `Visualtype` needed by tint2 and cairo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisualInfo {
    pub id: u32,
    pub depth: u8,
    /// `VisualClass` as its wire value (4 = TrueColor).
    pub class: u8,
    pub bits_per_rgb: u8,
    pub colormap_entries: u16,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
}

impl VisualInfo {
    /// Converts a server-reported visual, filling `depth` separately because the
    /// X11 wire format carries depth on the enclosing `Depth` record, not the
    /// visual itself.
    fn from_visualtype(visual: &Visualtype, depth: u8) -> Self {
        Self {
            id: visual.visual_id,
            depth,
            class: u8::from(visual.class),
            bits_per_rgb: visual.bits_per_rgb_value,
            colormap_entries: visual.colormap_entries,
            red_mask: visual.red_mask,
            green_mask: visual.green_mask,
            blue_mask: visual.blue_mask,
        }
    }
}

/// `#[repr(C)]` mirror of `xcb_visualtype_t`, as required by
/// `cairo_xcb_surface_create`.
///
/// The pointers kept in [`X11`] stay valid for the whole connection lifetime,
/// because cairo may consult the visual again when it creates similar surfaces.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub(crate) struct XcbVisualTypeFfi {
    visual_id: u32,
    class: u8,
    bits_per_rgb_value: u8,
    colormap_entries: u16,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
    pad0: [u8; 4],
}

impl XcbVisualTypeFfi {
    pub(crate) fn from_visual_info(visual: &VisualInfo) -> Self {
        Self {
            visual_id: visual.id,
            class: visual.class,
            bits_per_rgb_value: visual.bits_per_rgb,
            colormap_entries: visual.colormap_entries,
            red_mask: visual.red_mask,
            green_mask: visual.green_mask,
            blue_mask: visual.blue_mask,
            pad0: [0; 4],
        }
    }

    pub(crate) fn as_cairo(&self) -> cairo::XCBVisualType {
        // SAFETY: `self` is a `#[repr(C)]` layout-compatible mirror of
        // `xcb_visualtype_t`; the returned wrapper is borrowed (`from_raw_none`)
        // and `self` is owned by `X11`. Every surface built from this visual
        // holds an `Rc<X11>` keep-alive, so `X11` outlives the surface.
        unsafe {
            cairo::XCBVisualType::from_raw_none(
                self as *const Self as *mut c_void as *mut cairo::ffi::xcb_visualtype_t,
            )
        }
    }
}

/// Finds a depth-32 TrueColor visual with an alpha channel, like
/// `XRenderFindVisualFormat` + `PictTypeDirect && direct.alphaMask` in C.
pub fn find_argb_visual(x11: &X11) -> Result<Option<VisualInfo>, X11Error> {
    find_argb_visual_on(&x11.conn, x11.screen_num)
}

/// Resolves the screen's default visual (`DefaultVisual`/`DefaultDepth` in C).
pub(crate) fn default_visual_info(screen: &Screen) -> Option<VisualInfo> {
    let depth = screen
        .allowed_depths
        .iter()
        .find(|depth| depth.depth == screen.root_depth)?;
    let visual = depth
        .visuals
        .iter()
        .find(|visual| visual.visual_id == screen.root_visual)?;
    Some(VisualInfo::from_visualtype(visual, screen.root_depth))
}

pub(crate) fn find_argb_visual_on(
    conn: &XCBConnection,
    screen_num: usize,
) -> Result<Option<VisualInfo>, X11Error> {
    let screen = conn
        .setup()
        .roots
        .get(screen_num)
        .ok_or(X11Error::InvalidScreen)?;
    let Some(depth) = screen.allowed_depths.iter().find(|depth| depth.depth == 32) else {
        return Ok(None);
    };

    let formats = match render::query_pict_formats(conn) {
        Ok(cookie) => cookie.reply()?,
        // Without the RENDER extension there are no picture formats, so the
        // caller must fall back to fake transparency instead of failing.
        Err(ConnectionError::UnsupportedExtension) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Some(pict_screen) = formats.screens.get(screen_num) else {
        return Ok(None);
    };

    for visual in &depth.visuals {
        if visual.class != VisualClass::TRUE_COLOR {
            continue;
        }
        let pict_visual = pict_screen
            .depths
            .iter()
            .filter(|pict_depth| pict_depth.depth == 32)
            .flat_map(|pict_depth| &pict_depth.visuals)
            .find(|pict_visual| pict_visual.visual == visual.visual_id);
        let Some(pict_visual) = pict_visual else {
            continue;
        };
        let Some(format) = formats
            .formats
            .iter()
            .find(|format| format.id == pict_visual.format)
        else {
            continue;
        };
        if format.type_ == PictType::DIRECT && format.direct.alpha_mask != 0 {
            return Ok(Some(VisualInfo::from_visualtype(visual, 32)));
        }
    }

    Ok(None)
}

/// Returns the screen's default colormap for `None`, or allocates an
/// `AllocNone` colormap for the given visual.
///
/// Ownership: with `None` the returned colormap is the screen's default and
/// belongs to the server connection; never free it. With `Some(visual)` the
/// colormap is newly allocated and owned by the caller, who must free it with
/// `free_colormap` when it is no longer used by any window or surface.
pub fn create_colormap(x11: &X11, visual: Option<&VisualInfo>) -> Result<Colormap, X11Error> {
    match visual {
        None => {
            let screen = x11
                .conn
                .setup()
                .roots
                .get(x11.screen_num)
                .ok_or(X11Error::InvalidScreen)?;
            Ok(screen.default_colormap)
        }
        Some(visual) => {
            let colormap = x11.conn.generate_id()?;
            x11.conn
                .create_colormap(ColormapAlloc::NONE, colormap, x11.root, visual.id)?;
            Ok(colormap)
        }
    }
}

/// Builds a cairo surface for `pixmap`, using the ARGB visual for 32-bit
/// drawables and the screen's default visual otherwise.
///
/// The returned surface and its cairo XCB device own strong `Rc<X11>`
/// references (attached as cairo user data), so they may outlive the caller's
/// `Rc<X11>`: the connection and the stored `xcb_visualtype_t` mirrors stay
/// alive until cairo releases the surface and the device. Surfaces derived from
/// this one (`create_similar`, snapshots, groups) share the device and
/// therefore inherit the keep-alive. cairo may cache the shared device, so
/// `X11` can legitimately remain alive until the device is finished or the
/// process exits.
///
/// Never pass a 32-bit drawable an ARGB visual that the server did not report,
/// and never pass a 24-bit drawable the ARGB visual: cairo and the server would
/// disagree about the pixel layout.
pub fn cairo_surface_for_pixmap(
    x11: &Rc<X11>,
    pixmap: Pixmap,
    depth: u8,
    width: u16,
    height: u16,
) -> Result<cairo::Surface, X11Error> {
    let ffi = if depth == 32 {
        x11.argb_visual_ffi
            .as_deref()
            .ok_or(X11Error::NoArgbVisual)?
    } else {
        &x11.default_visual_ffi
    };
    let expected_depth = if depth == 32 {
        x11.argb_visual
            .as_ref()
            .ok_or(X11Error::NoArgbVisual)?
            .depth
    } else {
        x11.default_visual.depth
    };
    if depth != expected_depth {
        return Err(X11Error::DepthMismatch {
            requested: depth,
            visual: expected_depth,
        });
    }

    let visual = ffi.as_cairo();
    let drawable = cairo::XCBDrawable(pixmap);
    let xcb_surface = cairo::XCBSurface::create(
        &x11.cairo_conn,
        &drawable,
        &visual,
        i32::from(width),
        i32::from(height),
    )?;
    let surface = (*xcb_surface).clone();
    // Attach the keep-alive to the surface we return. cairo destroys user data
    // when the last reference to the surface is released, after the backend has
    // finished, so `X11` (and its XCB connection) outlives every cairo use.
    surface.set_user_data(&SURFACE_KEEPALIVE, Rc::clone(x11))?;
    // Also attach it to the shared device: cairo gives derived surfaces a
    // reference to this device, so they keep `X11` alive even after the
    // original surface is gone. The device may outlive the surface and can be
    // cached by cairo until it is finished/destroyed.
    let device = surface.device().ok_or(X11Error::NoCairoDevice)?;
    device.set_user_data(&SURFACE_KEEPALIVE, Rc::clone(x11))?;
    Ok(surface)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn xcb_visual_type_layout_matches_xcb() {
        // xcb_visualtype_t is 24 bytes: 4 + 1 + 1 + 2 + 4 + 4 + 4 + 4.
        assert_eq!(size_of::<XcbVisualTypeFfi>(), 24);
        assert_eq!(offset_of!(XcbVisualTypeFfi, visual_id), 0);
        assert_eq!(offset_of!(XcbVisualTypeFfi, class), 4);
        assert_eq!(offset_of!(XcbVisualTypeFfi, bits_per_rgb_value), 5);
        assert_eq!(offset_of!(XcbVisualTypeFfi, colormap_entries), 6);
        assert_eq!(offset_of!(XcbVisualTypeFfi, red_mask), 8);
        assert_eq!(offset_of!(XcbVisualTypeFfi, green_mask), 12);
        assert_eq!(offset_of!(XcbVisualTypeFfi, blue_mask), 16);
        assert_eq!(offset_of!(XcbVisualTypeFfi, pad0), 20);
    }

    #[test]
    fn visual_info_round_trips_into_ffi() {
        let info = VisualInfo {
            id: 0x23,
            depth: 32,
            class: 4,
            bits_per_rgb: 8,
            colormap_entries: 256,
            red_mask: 0x00ff_0000,
            green_mask: 0x0000_ff00,
            blue_mask: 0x0000_00ff,
        };
        let ffi = XcbVisualTypeFfi::from_visual_info(&info);
        assert_eq!(ffi.visual_id, info.id);
        assert_eq!(ffi.class, info.class);
        assert_eq!(ffi.bits_per_rgb_value, info.bits_per_rgb);
        assert_eq!(ffi.colormap_entries, info.colormap_entries);
        assert_eq!(ffi.red_mask, info.red_mask);
        assert_eq!(ffi.green_mask, info.green_mask);
        assert_eq!(ffi.blue_mask, info.blue_mask);
    }
}
