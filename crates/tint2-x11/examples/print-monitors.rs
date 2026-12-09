//! Prints the monitors tint2 would use. Intended for the Xephyr lab and for
//! read-only comparison against the live C panel.

use tint2_x11::{X11, get_monitors};

fn main() {
    if let Err(error) = run() {
        eprintln!("print-monitors: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), tint2_x11::X11Error> {
    let x11 = X11::connect()?;
    let monitors = get_monitors(&x11)?;
    println!("Monitors: {}", monitors.len());
    for (index, monitor) in monitors.iter().enumerate() {
        println!(
            "{index}: x={} y={} w={} h={} dpi={} primary={} names={:?}",
            monitor.x,
            monitor.y,
            monitor.width,
            monitor.height,
            monitor.dpi,
            monitor.primary,
            monitor.names
        );
    }
    Ok(())
}
