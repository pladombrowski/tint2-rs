//! Verifies that `X11::send_client_message` matches C `send_event32`:
//! `event.window` is the target window, while delivery goes to the root window
//! with `SubstructureRedirect | SubstructureNotify`.
//!
//! Refuses display `:0`. Run it in the Xephyr lab:
//!
//! ```text
//! DISPLAY=:99 cargo run -q -p tint2-x11 --example check-client-message
//! ```

use std::time::{Duration, Instant};

use tint2_x11::{X11, is_live_display};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask, WindowClass,
};

fn main() {
    if let Err(error) = run() {
        eprintln!("check-client-message: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let display = std::env::var("DISPLAY").unwrap_or_default();
    if display.is_empty() || is_live_display(&display) {
        return Err(format!(
            "refusing display '{display}'; run this in the Xephyr lab (for example DISPLAY=:99)"
        )
        .into());
    }

    let x11 = X11::connect()?;
    let target = x11.conn.generate_id()?;
    let create = CreateWindowAux::new()
        .override_redirect(1)
        .event_mask(EventMask::NO_EVENT);
    x11.conn.create_window(
        0,
        target,
        x11.root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &create,
    )?;

    // Receive the client message the C panel would send to the root window.
    let select = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
    x11.conn.change_window_attributes(x11.root, &select)?;
    x11.flush()?;

    let data = [1u32, 0, 0, 0, 0];
    x11.send_client_message(target, x11.atoms.net_active_window, data)?;
    x11.flush()?;

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut received = false;
    while Instant::now() < deadline {
        if let Some(Event::ClientMessage(event)) = x11.conn.poll_for_event()? {
            if event.type_ != x11.atoms.net_active_window {
                continue;
            }
            if event.format != 32 {
                return Err(format!("format={}, expected 32", event.format).into());
            }
            if event.window != target {
                return Err(format!(
                    "event.window=0x{:x}, expected target 0x{target:x}",
                    event.window
                )
                .into());
            }
            if event.data.as_data32()[0] != 1 {
                return Err(format!("data[0]={}, expected 1", event.data.as_data32()[0]).into());
            }
            println!(
                "ClientMessage: atom=_NET_ACTIVE_WINDOW destination=root event.window=0x{target:x} data0=1"
            );
            received = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    x11.conn.destroy_window(target)?;
    x11.sync()?;

    if !received {
        return Err(format!("timed out waiting for the ClientMessage on {display}").into());
    }
    Ok(())
}
