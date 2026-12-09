//! Proves the surface and device keep-alives: after the only external
//! `Rc<X11>` is dropped, the original surface, a surface derived with
//! `create_similar` and the shared cairo XCB device must all still work.
//!
//! The keep-alive is attached to both the surface and its shared device.
//! Derived surfaces reference the device, so they inherit the keep-alive even
//! after the original surface is destroyed. cairo may cache the XCB device, so
//! `X11` can legitimately stay alive until the device is finished/destroyed or
//! the process exits; this example therefore does not require the strong count
//! to reach zero, only that every handle remains usable.
//!
//! Run it in the Xephyr lab, never on `:0`:
//!
//! ```text
//! DISPLAY=:99 cargo run -q -p tint2-x11 --example keepalive-surface
//! ```

use std::rc::{Rc, Weak};

use tint2_x11::{X11, X11Error, cairo_surface_for_pixmap, create_colormap, is_live_display};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::ConnectionExt as _;

fn main() {
    if let Err(error) = run() {
        eprintln!("keepalive-surface: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), X11Error> {
    let display = std::env::var("DISPLAY").unwrap_or_default();
    if display.is_empty() || is_live_display(&display) {
        eprintln!(
            "keepalive-surface: refusing display '{display}'; run this in the Xephyr lab (for example DISPLAY=:99)"
        );
        std::process::exit(1);
    }

    let x11 = Rc::new(X11::connect()?);
    let visual = x11.argb_visual.ok_or(X11Error::NoArgbVisual)?;
    let colormap = create_colormap(&x11, Some(&visual))?;
    let pixmap = x11.conn.generate_id()?;
    x11.conn.create_pixmap(32, pixmap, x11.root, 16, 16)?;

    let surface = cairo_surface_for_pixmap(&x11, pixmap, 32, 16, 16)?;
    let keepalive: Weak<X11> = Rc::downgrade(&x11);
    drop(x11);

    // Both the surface and the shared device hold a strong reference, so the
    // caller's drop must have left at least one (in practice two).
    assert!(
        keepalive.strong_count() >= 1,
        "surface/device keep-alives must keep X11 alive"
    );
    println!(
        "keepalive-surface: caller dropped its Rc<X11>; strong_count={}",
        keepalive.strong_count()
    );

    // Original surface: draw, flush, status and map back to an image (a
    // GetImage round trip through the XCB connection).
    surface.flush();
    surface.status()?;
    {
        let context = cairo::Context::new(&surface)?;
        context.set_source_rgba(0.25, 0.5, 0.75, 1.0);
        context.paint()?;
    }
    surface.flush();
    surface.status()?;
    {
        let image = surface.map_to_image(None)?;
        assert_eq!((image.width(), image.height()), (16, 16));
    }

    // The shared device is reachable from the surface and must be usable.
    let device = surface.device().ok_or(X11Error::NoCairoDevice)?;
    device.flush();
    device.status()?;

    // A derived surface holds a reference to the same device, so it stays
    // valid even if the original surface is gone.
    let similar = surface.create_similar(cairo::Content::Color, 8, 8)?;
    similar.status()?;
    {
        let context = cairo::Context::new(&similar)?;
        context.set_source_rgba(1.0, 0.5, 0.0, 1.0);
        context.paint()?;
    }
    similar.flush();
    similar.status()?;
    {
        let image = similar.map_to_image(None)?;
        assert_eq!((image.width(), image.height()), (8, 8));
    }
    println!("keepalive-surface: similar surface drew, flushed and mapped after the Rc<X11> drop");

    // The derived surface plus the device keep X11 alive after the original
    // surface is destroyed.
    drop(surface);
    assert!(
        keepalive.strong_count() >= 1,
        "derived surface/device must keep X11 alive after the original surface is gone"
    );
    similar.flush();
    similar.status()?;
    {
        let image = similar.map_to_image(None)?;
        assert_eq!((image.width(), image.height()), (8, 8));
    }
    device.flush();
    device.status()?;
    println!(
        "keepalive-surface: similar surface and device still usable after the original surface was destroyed; strong_count={}",
        keepalive.strong_count()
    );

    // Do not call device.finish(): cairo owns the device lifetime, may cache it
    // together with the XCB connection and releases our Rc when it finishes the
    // device. Dropping the handles here is enough; any cached reference is
    // released by cairo at process exit.
    drop(similar);
    drop(device);
    println!(
        "keepalive-surface: done; pixmap {pixmap:#x} colormap {colormap:#x} close with the connection; \
         strong_count={} (a cached device may retain X11 until process exit)",
        keepalive.strong_count()
    );
    Ok(())
}
