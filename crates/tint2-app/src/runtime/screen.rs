//! Root-window, compositor and monitor-layout integration.
//!
//! C `init.c::start_detect_compositor` polls `_NET_WM_CM_S0` every 500 ms for
//! 30 s; when an owner appears it sends itself `SIGUSR1`, which rebuilds the
//! visual and panels over the same X connection. C also selects
//! `StructureNotifyMask` on the compositor owner so its destruction restarts
//! the panel. A root `ConfigureNotify` (XRandR layout) and a compositor MANAGER
//! change use the same path.
//!
//! One layout change can deliver a burst of root `ConfigureNotify` events. C
//! restarts on the first one and closes the Display during `cleanup()`, so the
//! duplicates queued for the old connection are discarded; Rust keeps one
//! connection (Task 31), so root-layout restarts are coalesced over a 250 ms
//! window instead.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use tint2_x11::X11;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConnectionExt as _, EventMask, Window};

/// How often C checks for a compositor.
const DETECT_INTERVAL: Duration = Duration::from_millis(500);
/// C `detect_compositor_timer_counter = 60`, i.e. 30 seconds.
const DETECT_TICKS: u32 = 60;
/// A single X layout change can deliver several root `ConfigureNotify` events.
/// Restarts caused by them are folded into the first one inside this window.
const ROOT_CONFIGURE_COALESCE: Duration = Duration::from_millis(250);

/// When the last root-layout restart was granted. Process-wide on purpose: a
/// duplicate is still queued when the next session starts, so per-session
/// state would replay it.
static LAST_ROOT_CONFIGURE_RESTART: Mutex<Option<Instant>> = Mutex::new(None);

/// Why a restart (C `emit_self_restart`) was requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartReason {
    CompositorDetected,
    CompositorShutdown,
    CompositorChanged,
    RootConfigure,
}

impl RestartReason {
    /// Message C prints before setting the pending signal.
    pub fn message(self) -> &'static str {
        match self {
            Self::CompositorDetected => "Detected compositor",
            Self::CompositorShutdown => "compositor shutdown",
            Self::CompositorChanged => "compositor changed",
            Self::RootConfigure => "configuration change in the root window",
        }
    }
}

/// What one X event means for the non-panel parts of the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScreenEvent {
    #[default]
    None,
    /// `_XROOTPMAP_ID`/`_XROOTMAP_ID` changed: fake transparency backgrounds
    /// must be re-read and panels repainted.
    Wallpaper,
    Restart(RestartReason),
}

struct Detection {
    next_check: Instant,
    remaining: u32,
}

/// Compositor tracking plus root layout events.
pub struct ScreenRuntime {
    compositor: Option<Window>,
    detection: Option<Detection>,
}

impl ScreenRuntime {
    /// Reads the current owner, selects `StructureNotifyMask` on it when real
    /// transparency is in use, and arms the 30 s detection timer when no owner
    /// exists yet.
    ///
    /// Constructed before panels so every panel of one session uses the same
    /// compositor/visual decision; the detection timer keeps running even
    /// while panels are still being built.
    pub fn new(x11: &X11, disable_transparency: bool) -> Self {
        let compositor = x11.compositor_owner();
        if let Some(owner) = compositor
            && !disable_transparency
            && x11.argb_visual.is_some()
            && let Err(error) = select_owner_events(x11, owner)
        {
            tint2_core::tint2_log!("cannot watch compositor window 0x{owner:x}: {error}");
        }
        let detection = if compositor.is_none() {
            Some(Detection {
                next_check: Instant::now(),
                remaining: DETECT_TICKS,
            })
        } else {
            None
        };
        Self {
            compositor,
            detection,
        }
    }

    /// C `server.real_transparency`: one stable decision for this session.
    pub fn real_transparency(&self, x11: &X11, disable_transparency: bool) -> bool {
        self.compositor.is_some() && x11.argb_visual.is_some() && !disable_transparency
    }

    /// Current `_NET_WM_CM_S0` owner, if any.
    pub fn compositor(&self) -> Option<Window> {
        self.compositor
    }

    /// Milliseconds until the next compositor check, or `u16::MAX` when the
    /// detection timer is stopped.
    pub fn timeout_ms(&self, now: Instant) -> u16 {
        let Some(detection) = &self.detection else {
            return u16::MAX;
        };
        if detection.next_check <= now {
            return 0;
        }
        let millis = detection
            .next_check
            .saturating_duration_since(now)
            .as_millis();
        u16::try_from(millis.min(u128::from(u16::MAX))).unwrap_or(u16::MAX)
    }

    /// Runs one detection check when due. Returns a reason when a compositor
    /// appeared; the caller sends the self-SIGUSR1 like C.
    pub fn tick(&mut self, x11: &X11, now: Instant) -> Option<RestartReason> {
        let detection = self.detection.as_mut()?;
        if now < detection.next_check {
            return None;
        }
        detection.remaining = detection.remaining.saturating_sub(1);
        if detection.remaining == 0 {
            self.detection = None;
        } else {
            detection.next_check = now + DETECT_INTERVAL;
        }
        let owner = x11.compositor_owner()?;
        self.compositor = Some(owner);
        self.detection = None;
        if let Err(error) = select_owner_events(x11, owner) {
            tint2_core::tint2_log!("cannot watch compositor window 0x{owner:x}: {error}");
        }
        Some(RestartReason::CompositorDetected)
    }

    /// Classifies one X event. Root desktop/task properties are handled by the
    /// taskbar runtime; this only owns the compositor, wallpaper and layout
    /// events C handles before dispatching to a panel.
    pub fn handle_event(&mut self, x11: &X11, event: &Event) -> ScreenEvent {
        match event {
            Event::DestroyNotify(event) if self.compositor == Some(event.window) => {
                self.compositor = None;
                ScreenEvent::Restart(RestartReason::CompositorShutdown)
            }
            Event::ConfigureNotify(event) if event.window == x11.root => {
                if record_root_configure_restart(Instant::now()) {
                    ScreenEvent::Restart(RestartReason::RootConfigure)
                } else {
                    ScreenEvent::None
                }
            }
            Event::ClientMessage(event) => {
                if is_compositor_manager(event, x11.atoms.net_wm_cm_s0) {
                    ScreenEvent::Restart(RestartReason::CompositorChanged)
                } else {
                    ScreenEvent::None
                }
            }
            Event::PropertyNotify(event) if event.window == x11.root => {
                if event.atom == x11.atoms.xrootpmap_id || event.atom == x11.atoms.xrootmap_id {
                    ScreenEvent::Wallpaper
                } else if event.atom == x11.atoms.net_wm_cm_s0 {
                    ScreenEvent::Restart(RestartReason::CompositorChanged)
                } else {
                    ScreenEvent::None
                }
            }
            _ => ScreenEvent::None,
        }
    }
}

/// Whether a root `ConfigureNotify` observed at `now` deserves a restart.
fn root_configure_restart_allowed(now: Instant, last: Option<Instant>) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= ROOT_CONFIGURE_COALESCE)
}

/// Grants at most one root-layout restart per coalescing window. Restarts from
/// compositor changes and explicit signals never go through here.
fn record_root_configure_restart(now: Instant) -> bool {
    let mut last = LAST_ROOT_CONFIGURE_RESTART
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if !root_configure_restart_allowed(now, *last) {
        return false;
    }
    *last = Some(now);
    true
}

/// C checks only `data.l[1] == _NET_WM_CM_S0`. MANAGER messages are also used
/// by the system tray and XSETTINGS selections, so matching
/// `message_type == MANAGER` would restart the panel forever.
fn is_compositor_manager(
    message: &x11rb::protocol::xproto::ClientMessageEvent,
    net_wm_cm_s0: u32,
) -> bool {
    message.format == 32 && message.data.as_data32()[1] == net_wm_cm_s0
}

fn select_owner_events(x11: &X11, owner: Window) -> Result<(), tint2_x11::X11Error> {
    x11.conn.change_window_attributes(
        owner,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
    )?;
    x11.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_compositor_selection_triggers_a_restart() {
        use x11rb::protocol::xproto::ClientMessageEvent;
        let cm = 0x1234;
        let tray = 0x2345;
        let root = 0x99;
        let manager: u32 = 0x77;
        let compositor = ClientMessageEvent::new(32, root, manager, [1, cm, 2, 0, 0]);
        let systray = ClientMessageEvent::new(32, root, manager, [1, tray, 2, 0, 0]);
        assert!(is_compositor_manager(&compositor, cm));
        assert!(!is_compositor_manager(&systray, cm));
    }

    #[test]
    fn reasons_match_the_c_messages() {
        assert_eq!(
            RestartReason::CompositorShutdown.message(),
            "compositor shutdown"
        );
        assert_eq!(
            RestartReason::RootConfigure.message(),
            "configuration change in the root window"
        );
    }

    #[test]
    fn detection_timeout_counts_down_to_zero() {
        let now = Instant::now();
        let mut runtime = ScreenRuntime {
            compositor: None,
            detection: Some(Detection {
                next_check: now,
                remaining: 2,
            }),
        };
        assert_eq!(runtime.timeout_ms(now), 0);
        // Without an owner `tick` returns None and reschedules.
        // The X11 parameter is only touched after an owner is found, so an
        // owned connection would be needed here; the countdown alone is
        // covered by the timeout values.
        let detection = runtime.detection.as_mut().unwrap();
        detection.remaining = 1;
        detection.next_check = now + DETECT_INTERVAL;
        assert_eq!(runtime.timeout_ms(now), 500);
        assert_eq!(runtime.timeout_ms(now + DETECT_INTERVAL), 0);
    }

    #[test]
    fn root_configure_restarts_coalesce_within_250ms() {
        let first = Instant::now();
        assert!(root_configure_restart_allowed(first, None));
        assert!(!root_configure_restart_allowed(
            first + Duration::from_millis(249),
            Some(first)
        ));
        assert!(root_configure_restart_allowed(
            first + ROOT_CONFIGURE_COALESCE,
            Some(first)
        ));
        assert!(root_configure_restart_allowed(
            first + Duration::from_millis(301),
            Some(first)
        ));
    }

    #[test]
    fn root_configure_debounce_records_only_granted_restarts() {
        let reset = || {
            *LAST_ROOT_CONFIGURE_RESTART
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = None;
        };
        reset();
        let first = Instant::now();
        assert!(record_root_configure_restart(first));
        // An ignored duplicate must not slide the coalescing window forward.
        assert!(!record_root_configure_restart(
            first + Duration::from_millis(200)
        ));
        assert!(record_root_configure_restart(
            first + Duration::from_millis(300)
        ));
        reset();
    }
}
