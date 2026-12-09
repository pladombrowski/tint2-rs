//! Runtime services that mutate panel object state.
//!
//! [`battery`] owns sysfs battery reading, C formatting, low/full/AC command
//! state, warning blink scheduling and rescan support.
//! [`clock`] owns the wall-clock tick scheduling used by the event loop.
//! [`execp`] owns executor processes, scheduling and shared output state;
//! [`execp_parse`] is its pure stdout/stderr/tooltip parser.
//! [`taskbar`] keeps the EWMH task model synchronized with X11, groups tasks
//! per panel/taskbar and publishes `_NET_WM_ICON_GEOMETRY`.
//! [`systray`] owns the tray selection, dock filtering and XEmbed lifecycle.

pub mod autohide;
pub mod battery;
pub mod clock;
pub mod dnd;
pub mod execp;
pub mod execp_parse;
pub mod screen;
pub mod startup;
pub mod systray;
pub mod taskbar;
pub mod thumbnail;
pub mod tooltip;
pub mod uevent;
pub mod urgency;
pub mod xdnd;
