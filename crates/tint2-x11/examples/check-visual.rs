//! Smoke test for the ARGB visual + cairo XCB surface path.
//!
//! Creates a 16x16 depth-32 pixmap, wraps it in a cairo surface (no drawing),
//! then frees both. Run it inside the Xephyr lab:
//!
//! ```text
//! DISPLAY=:99 cargo run -q -p tint2-x11 --example check-visual
//! ```

use std::rc::Rc;

use tint2_x11::{X11, X11Error, cairo_surface_for_pixmap, create_colormap, is_live_display};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::ConnectionExt as _;

fn main() {
    if let Err(error) = run() {
        eprintln!("check-visual: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), X11Error> {
    let display = std::env::var("DISPLAY").unwrap_or_default();
    if display.is_empty() || is_live_display(&display) {
        eprintln!(
            "check-visual: refusing display '{display}'; run this in the Xephyr lab (for example DISPLAY=:99)"
        );
        std::process::exit(1);
    }

    let x11 = Rc::new(X11::connect()?);
    let visual = x11.argb_visual.ok_or(X11Error::NoArgbVisual)?;
    let default_colormap = create_colormap(&x11, None)?;
    let argb_colormap = create_colormap(&x11, Some(&visual))?;
    let fd = x11.fd();
    assert!(fd >= 0, "AsRawFd returned {fd}");

    let pixmap = x11.conn.generate_id()?;
    x11.conn.create_pixmap(32, pixmap, x11.root, 16, 16)?;
    let surface = cairo_surface_for_pixmap(&x11, pixmap, 32, 16, 16)?;
    surface.status()?;

    println!(
        "ARGB visual 0x{:x}, depth 32, fd {}, 16x16 cairo surface type {:?}, colormaps default=0x{:x} argb=0x{:x}",
        visual.id,
        fd,
        surface.type_(),
        default_colormap,
        argb_colormap
    );

    drop(surface);
    x11.conn.free_pixmap(pixmap)?;
    x11.conn.free_colormap(argb_colormap)?;
    x11.sync()?;
    Ok(())
}
