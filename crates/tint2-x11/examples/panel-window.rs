//! Creates one panel window for Xephyr/`xprop` inspection and keeps it alive.
//!
//! It refuses the live display. Run it in the Xephyr lab:
//!
//! ```text
//! DISPLAY=:99 cargo run -q -p tint2-x11 --example panel-window -- bottom
//! DISPLAY=:99 cargo run -q -p tint2-x11 --example panel-window -- top
//! ```

use std::time::Duration;

use tint2_x11::{
    Layer, PanelPlacement, PanelPosition, PanelWindowSpec, StrutPolicy, X11, create_colormap,
    create_panel_window, get_monitors, is_live_display, update_panel_geometry, update_struts,
};
use x11rb::protocol::xproto::EventMask;

#[derive(Clone, Copy)]
enum Preset {
    Bottom,
    Top,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("panel-window: {error}");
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

    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let preset = match arguments.first().map(String::as_str) {
        Some("bottom") => Preset::Bottom,
        Some("top") => Preset::Top,
        _ => {
            return Err("usage: panel-window <bottom|top> [--hidden] [--snapshot]".into());
        }
    };
    let hidden = arguments.iter().any(|argument| argument == "--hidden");
    let snapshot = arguments.iter().any(|argument| argument == "--snapshot");

    let x11 = X11::connect()?;
    let monitor = get_monitors(&x11)?
        .into_iter()
        .next()
        .ok_or("no monitors reported by the server")?;

    let (mut placement, layer, dock, strut_policy, name) = match preset {
        Preset::Bottom => (
            PanelPlacement {
                x: monitor.x + (monitor.width - 600) / 2,
                y: monitor.y + monitor.height - 40,
                width: 600,
                height: 40,
                margin_x: 0,
                margin_y: 0,
                hidden_width: 600,
                hidden_height: 5,
                position: PanelPosition::BOTTOM | PanelPosition::CENTER,
                horizontal: true,
                autohide: false,
                pivot_struts: false,
                monitor: 0,
            },
            Layer::Top,
            false,
            StrutPolicy::FollowSize,
            "tint2",
        ),
        Preset::Top => (
            PanelPlacement {
                x: monitor.x + (monitor.width - 800) / 2,
                y: monitor.y,
                width: 800,
                height: 30,
                margin_x: 0,
                margin_y: 0,
                hidden_width: 800,
                hidden_height: 5,
                position: PanelPosition::TOP | PanelPosition::CENTER,
                horizontal: true,
                autohide: false,
                pivot_struts: false,
                monitor: 0,
            },
            Layer::Normal,
            true,
            StrutPolicy::Minimum,
            "tint2",
        ),
    };
    placement.autohide = hidden;

    let event_mask = EventMask::EXPOSURE
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::BUTTON_MOTION
        | EventMask::PROPERTY_CHANGE
        | EventMask::POINTER_MOTION
        | EventMask::LEAVE_WINDOW
        | EventMask::ENTER_WINDOW;
    let spec = PanelWindowSpec {
        placement: &placement,
        monitor: &monitor,
        name,
        layer,
        dock,
        strut_policy,
        autohide: hidden,
        snapshot,
        depth: x11.screen_depth,
        visual: x11.default_visual,
        colormap: create_colormap(&x11, None)?,
        event_mask: event_mask.into(),
    };
    let panel = create_panel_window(&x11, &spec)?;
    x11.sync()?;

    if hidden && !snapshot {
        update_panel_geometry(&x11, panel.window, &placement, true)?;
        update_struts(&x11, panel.window, &placement, strut_policy, true)?;
        x11.sync()?;
    }

    println!("window: 0x{:x}", panel.window);
    if let Some(pixmap) = panel.temp_pixmap {
        println!("temp_pixmap: 0x{pixmap:x}");
    }
    println!(
        "placement: {}+{}+{}x{} hidden={}x{}",
        placement.x,
        placement.y,
        placement.width,
        placement.height,
        placement.hidden_width,
        placement.hidden_height
    );
    println!("layer: {layer:?} dock: {dock} strut: {strut_policy:?} hidden: {hidden}");
    println!(
        "sleeping for 300s; xprop/xwininfo this window, then kill PID {}",
        std::process::id()
    );
    std::thread::sleep(Duration::from_secs(300));
    Ok(())
}
