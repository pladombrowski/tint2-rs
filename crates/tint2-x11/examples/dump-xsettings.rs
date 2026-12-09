//! Dumps the current XSETTINGS manager and its settings.
//!
//! Run it in the Xephyr lab (it refuses display `:0`):
//!
//! ```text
//! DISPLAY=:99 cargo run -q -p tint2-x11 --example dump-xsettings
//! ```

use tint2_x11::xsettings::{SettingValue, XSettingsClient};
use tint2_x11::{X11, is_live_display};

fn main() {
    if let Err(error) = run() {
        eprintln!("dump-xsettings: {error}");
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
    let client = XSettingsClient::attach(&x11);
    match client.owner() {
        Some(owner) => println!("owner: 0x{owner:x}"),
        None => {
            println!("owner: none (tint2 uses defaults)");
            return Ok(());
        }
    }
    println!("settings: {}", client.settings().len());
    for (name, value) in client.settings().entries() {
        let value = match value {
            SettingValue::Int(value) => value.to_string(),
            SettingValue::String(value) => format!("{value:?}"),
            SettingValue::Color(color) => format!(
                "#{:04x}{:04x}{:04x}{:04x}",
                color.red, color.green, color.blue, color.alpha
            ),
        };
        println!("  {name} = {value}");
    }
    Ok(())
}
