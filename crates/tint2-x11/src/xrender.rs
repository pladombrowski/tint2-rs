//! XRender, Composite and Damage helpers used by the system tray.
//!
//! tint2 renders composited tray icons itself: the embed parent is redirected
//! manually, icon pixels are copied into a 32-bit pixmap with `PictOpSrc`, and
//! the result is read back and drawn into the panel pixmap. These wrappers keep
//! the generated x11rb request plumbing in `tint2-x11`; the pixel conversion
//! and heuristic mask live in `tint2-render::xrender`.

use x11rb::connection::Connection as _;
use x11rb::errors::ConnectionError;
use x11rb::protocol::composite::{self, Redirect};
use x11rb::protocol::damage::{self, Damage, ReportLevel};
use x11rb::protocol::render::{self, CreatePictureAux, PictOp, PictType, Pictformat};
use x11rb::protocol::xproto::{
    ConnectionExt as _, Drawable, ImageFormat, Pixmap, Rectangle, Window,
};

use crate::conn::{X11, X11Error};

/// Picture formats needed to capture depth-32 and depth-24 icons.
#[derive(Clone, Copy, Debug)]
pub struct RenderFormats {
    /// Standard `ARGB32` picture format (alpha in the high byte).
    pub argb32: Pictformat,
    /// Standard `RGB24` picture format.
    pub rgb24: Pictformat,
}

/// Failure while capturing one icon.
#[derive(Debug)]
pub enum CaptureError {
    /// The icon window disappeared while it was being read.
    WindowGone,
    /// A transient X error (BadWindow/BadDrawable/BadMatch) that may clear on
    /// the next damage tick; compositing must stay enabled.
    Transient(X11Error),
    /// The capture setup itself failed (pixmap/picture/format); C disables
    /// compositing and restarts the tray manager.
    Setup(X11Error),
    /// C logs `Strange tray icon found with depth: N` and keeps compositing.
    UnsupportedDepth(u8),
    /// The RENDER extension or one of its formats is unusable.
    Unsupported,
}

/// X error kind behind a `tint2-x11` error, when the server sent one.
fn error_kind(error: &X11Error) -> Option<x11rb::protocol::ErrorKind> {
    match error {
        X11Error::Reply(x11rb::errors::ReplyError::X11Error(error)) => Some(error.error_kind),
        _ => None,
    }
}

/// Source pictures may race a destroyed icon: BadWindow/BadDrawable means the
/// window is gone, BadMatch is transient until the icon repaints/reappears.
fn source_picture_error(error: X11Error) -> CaptureError {
    match error_kind(&error) {
        Some(x11rb::protocol::ErrorKind::Window) | Some(x11rb::protocol::ErrorKind::Drawable) => {
            CaptureError::WindowGone
        }
        Some(x11rb::protocol::ErrorKind::Match) => CaptureError::Transient(error),
        _ => CaptureError::Setup(error),
    }
}

/// Composite/GetImage errors: a dead window is gone, other drawable errors are
/// retried on the next damage tick.
fn drawable_error(error: X11Error) -> CaptureError {
    match error_kind(&error) {
        Some(x11rb::protocol::ErrorKind::Window) => CaptureError::WindowGone,
        Some(x11rb::protocol::ErrorKind::Drawable) | Some(x11rb::protocol::ErrorKind::Match) => {
            CaptureError::Transient(error)
        }
        _ => CaptureError::Setup(error),
    }
}

/// Resolves the standard ARGB32/RGB24 formats, or `None` without RENDER.
pub fn query_formats(x11: &X11) -> Result<Option<RenderFormats>, X11Error> {
    let reply = match render::query_pict_formats(&x11.conn) {
        Ok(cookie) => cookie.reply()?,
        Err(ConnectionError::UnsupportedExtension) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let find = |depth: u8, alpha: bool| {
        reply
            .formats
            .iter()
            .find(|format| {
                let direct = &format.direct;
                format.type_ == PictType::DIRECT
                    && format.depth == depth
                    && direct.red_shift == 16
                    && direct.red_mask == 0x00ff
                    && direct.green_shift == 8
                    && direct.green_mask == 0x00ff
                    && direct.blue_shift == 0
                    && direct.blue_mask == 0x00ff
                    && direct.alpha_shift == if alpha { 24 } else { 0 }
                    && direct.alpha_mask == if alpha { 0x00ff } else { 0 }
            })
            .map(|format| format.id)
    };
    match (find(32, true), find(24, false)) {
        (Some(argb32), Some(rgb24)) => Ok(Some(RenderFormats { argb32, rgb24 })),
        _ => Ok(None),
    }
}

/// Queries the DAMAGE extension and registers its event codes with x11rb.
///
/// x11rb needs the extension information to decode `DamageNotify`; returning
/// `false` lets the caller disable composited rendering.
pub fn register_damage(x11: &X11) -> Result<bool, X11Error> {
    match damage::query_version(&x11.conn, 1, 1) {
        Ok(cookie) => {
            cookie.reply()?;
            Ok(true)
        }
        Err(ConnectionError::UnsupportedExtension) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Queries the Composite extension needed to redirect embed parents.
pub fn register_composite(x11: &X11) -> Result<bool, X11Error> {
    match composite::query_version(&x11.conn, 0, 4) {
        Ok(cookie) => {
            cookie.reply()?;
            Ok(true)
        }
        Err(ConnectionError::UnsupportedExtension) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Creates a pixmap with a freshly generated id.
pub fn create_pixmap(
    x11: &X11,
    depth: u8,
    drawable: Drawable,
    width: u16,
    height: u16,
) -> Result<Pixmap, X11Error> {
    let pixmap = x11.conn.generate_id().map_err(X11Error::from)?;
    x11.conn
        .create_pixmap(depth, pixmap, drawable, width, height)?
        .check()?;
    Ok(pixmap)
}

/// Creates a picture for `drawable` with `format`.
pub fn create_picture(
    x11: &X11,
    drawable: Drawable,
    format: Pictformat,
) -> Result<render::Picture, X11Error> {
    let picture = x11.conn.generate_id().map_err(X11Error::from)?;
    render::create_picture(
        &x11.conn,
        picture,
        drawable,
        format,
        &CreatePictureAux::new(),
    )?
    .check()?;
    Ok(picture)
}

/// Fills one rectangle with a solid ARGB color, used by the tray tests.
#[allow(clippy::too_many_arguments)]
pub fn fill_rectangle(
    x11: &X11,
    drawable: Drawable,
    format: Pictformat,
    color: [u16; 4],
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> Result<(), X11Error> {
    let picture = create_picture(x11, drawable, format)?;
    let result = render::fill_rectangles(
        &x11.conn,
        PictOp::SRC,
        picture,
        render::Color {
            red: color[0],
            green: color[1],
            blue: color[2],
            alpha: color[3],
        },
        &[Rectangle {
            x,
            y,
            width,
            height,
        }],
    )
    .map_err(X11Error::from)
    .and_then(|cookie| cookie.check().map_err(X11Error::from));
    let _ = render::free_picture(&x11.conn, picture);
    result
}

/// Redirects `window` to off-screen storage while tint2 renders it.
pub fn redirect_window(x11: &X11, window: Window) -> Result<(), X11Error> {
    composite::redirect_window(&x11.conn, window, Redirect::MANUAL)?.check()?;
    Ok(())
}

/// Undoes [`redirect_window`]; errors for already-destroyed windows are ignored.
pub fn unredirect_window(x11: &X11, window: Window) {
    let _ = composite::unredirect_window(&x11.conn, window, Redirect::MANUAL);
}

/// Creates a raw-rectangle damage object for `drawable`.
pub fn create_damage(x11: &X11, drawable: Drawable) -> Result<Damage, X11Error> {
    let damage = x11.conn.generate_id().map_err(X11Error::from)?;
    damage::create(&x11.conn, damage, drawable, ReportLevel::RAW_RECTANGLES)?.check()?;
    Ok(damage)
}

/// Destroys a damage object, ignoring already-destroyed drawables.
pub fn destroy_damage(x11: &X11, damage: Damage) {
    if damage != 0 {
        let _ = damage::destroy(&x11.conn, damage);
    }
}

/// Subtracts all accumulated damage after a successful capture.
pub fn subtract_damage(x11: &X11, damage: Damage) {
    if damage != 0 {
        let _ = damage::subtract(&x11.conn, damage, 0u32, 0u32);
    }
}

/// Raw `GetImage` pixels for one captured icon.
#[derive(Clone, Debug)]
pub struct CapturedIcon {
    pub width: u16,
    pub height: u16,
    /// Native-endian `0xAARRGGBB` words, four bytes per pixel.
    pub data: Vec<u8>,
}

/// Captures the icon pixels as native-endian ARGB words.
///
/// A 32-bit icon is read through `ARGB32`; a 24-bit icon is read through
/// `RGB24` and still becomes opaque RGBA (the caller applies the heuristic
/// mask). The icon window is used as the source, like C, because Imlib2 could
/// not read it directly and C composites it into a 32-bit pixmap first.
pub fn capture_icon(
    x11: &X11,
    icon: Window,
    width: u16,
    height: u16,
    depth: u8,
    formats: &RenderFormats,
) -> Result<CapturedIcon, CaptureError> {
    let source_format = match depth {
        32 => formats.argb32,
        24 => formats.rgb24,
        other => return Err(CaptureError::UnsupportedDepth(other)),
    };
    if width == 0 || height == 0 {
        return Err(CaptureError::WindowGone);
    }

    let pixmap = create_pixmap(x11, 32, x11.root, width, height).map_err(CaptureError::Setup)?;
    let mut source = None;
    let mut destination = None;
    let result = (|| -> Result<CapturedIcon, CaptureError> {
        source = Some(create_picture(x11, icon, source_format).map_err(source_picture_error)?);
        destination =
            Some(create_picture(x11, pixmap, formats.argb32).map_err(CaptureError::Setup)?);
        render::composite(
            &x11.conn,
            PictOp::SRC,
            source.expect("created above"),
            0u32,
            destination.expect("created above"),
            0,
            0,
            0,
            0,
            0,
            0,
            width,
            height,
        )
        .map_err(|error| CaptureError::Setup(error.into()))?
        .check()
        .map_err(|error| drawable_error(error.into()))?;
        let image = x11
            .conn
            .get_image(ImageFormat::Z_PIXMAP, pixmap, 0, 0, width, height, !0)
            .map_err(|error| CaptureError::Setup(error.into()))?
            .reply()
            .map_err(|error| drawable_error(error.into()))?;
        let needed = usize::from(width)
            .checked_mul(usize::from(height))
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or(CaptureError::Unsupported)?;
        if image.data.len() < needed {
            return Err(CaptureError::Unsupported);
        }
        Ok(CapturedIcon {
            width,
            height,
            data: image.data[..needed].to_vec(),
        })
    })();

    if let Some(picture) = destination {
        let _ = render::free_picture(&x11.conn, picture);
    }
    if let Some(picture) = source {
        let _ = render::free_picture(&x11.conn, picture);
    }
    let _ = x11.conn.free_pixmap(pixmap);
    result
}

/// Reads one pixel from a drawable, for smoke/test assertions.
pub fn read_pixel(
    x11: &X11,
    drawable: Drawable,
    x: i16,
    y: i16,
) -> Result<Option<[u8; 4]>, X11Error> {
    let image = x11
        .conn
        .get_image(ImageFormat::Z_PIXMAP, drawable, x, y, 1, 1, !0)?
        .reply()?;
    Ok(image
        .data
        .get(..4)
        .map(|pixel| [pixel[0], pixel[1], pixel[2], pixel[3]]))
}
