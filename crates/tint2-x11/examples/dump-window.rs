//! Dumps the tint2 window properties for one window id.
//!
//! Run it in the Xephyr lab (it refuses display `:0`):
//!
//! ```text
//! DISPLAY=:99 cargo run -q -p tint2-x11 --example dump-window -- 0x200003
//! ```

use tint2_x11::{
    ALL_DESKTOPS, X11, get_monitors, get_window_application, get_window_coordinates,
    get_window_desktop, get_window_icons, get_window_monitor, get_window_name, get_window_title,
    is_live_display, read_desktops, window_is_hidden, window_is_iconified, window_is_skip_taskbar,
    window_is_urgent, window_type_is_excluded,
};

fn main() {
    if let Err(error) = run() {
        eprintln!("dump-window: {error}");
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
    let argument = std::env::args()
        .nth(1)
        .ok_or("usage: dump-window <window-id>")?;
    let window = parse_window(&argument)?;

    let x11 = X11::connect()?;
    let desktops = read_desktops(&x11);
    let monitors = get_monitors(&x11)?;

    println!("window: 0x{window:x}");
    println!(
        "title: {}",
        get_window_title(&x11, window).unwrap_or_else(|| "<none>".to_string())
    );
    println!("application: {}", get_window_application(&x11, window));
    println!(
        "name: {}",
        get_window_name(&x11, window).unwrap_or_else(|| "<none>".to_string())
    );
    let desktop = get_window_desktop(&x11, window, &desktops);
    if desktop == ALL_DESKTOPS {
        println!("desktop: all");
    } else {
        println!("desktop: {desktop}");
    }
    println!("monitor: {}", get_window_monitor(&x11, window, &monitors));
    println!("urgent: {}", window_is_urgent(&x11, window));
    println!("iconified: {}", window_is_iconified(&x11, window));
    println!("skip_taskbar: {}", window_is_skip_taskbar(&x11, window));
    println!("type_excluded: {}", window_type_is_excluded(&x11, window));
    println!("hidden: {}", window_is_hidden(&x11, window, &[], |_| false));
    match get_window_coordinates(&x11, window) {
        Some(rect) => println!(
            "coordinates: x={} y={} w={} h={}",
            rect.x, rect.y, rect.width, rect.height
        ),
        None => println!("coordinates: unavailable"),
    }
    let icons = get_window_icons(&x11, window);
    let sizes: Vec<String> = icons
        .iter()
        .map(|icon| format!("{}x{}", icon.width, icon.height))
        .collect();
    println!("icons: {} [{}]", icons.len(), sizes.join(", "));
    Ok(())
}

fn parse_window(argument: &str) -> Result<u32, Box<dyn std::error::Error>> {
    let parsed = if let Some(hex) = argument
        .strip_prefix("0x")
        .or_else(|| argument.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16)?
    } else {
        argument.parse::<u32>()?
    };
    if parsed == 0 {
        return Err("window id 0 is not a valid target".into());
    }
    Ok(parsed)
}
