//! Per-panel autohide timers, ported from `tint2/src/panel.c`.
//!
//! C keeps one `autohide_timer` per panel. `change_timer` replaces any pending
//! show/hide intent, so only the latest Enter/Leave survives. Synthetic
//! `send_event` Enter/Leave (`tint2-send`, Task 32) are forced and use a zero
//! delay. Hiding is aborted while the pointer is over a child window (a tray
//! icon), unless the request was forced.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use tint2_x11::X11;
use x11rb::protocol::xproto::{ConnectionExt as _, Window};

/// What the panel does when the timer expires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Show,
    Hide,
}

#[derive(Clone, Copy, Debug)]
struct Timer {
    action: Action,
    deadline: Instant,
}

/// One pending timer per panel, indexed by panel order.
#[derive(Debug)]
pub struct AutohideRuntime {
    timers: Vec<Option<Timer>>,
    /// C `hidden_panel_shown_for_dnd`, but per panel: one drag can visit
    /// several hidden panels and every one is hidden again on XdndLeave.
    shown_for_dnd: BTreeSet<usize>,
}

impl AutohideRuntime {
    pub fn new(panel_count: usize) -> Self {
        Self {
            timers: vec![None; panel_count],
            shown_for_dnd: BTreeSet::new(),
        }
    }

    /// Schedules `action`, replacing any pending timer for the panel. `forced`
    /// requests (synthetic events) ignore the configured timeout.
    pub fn trigger(
        &mut self,
        panel: usize,
        action: Action,
        forced: bool,
        delay_ms: i32,
        now: Instant,
    ) {
        let Some(slot) = self.timers.get_mut(panel) else {
            return;
        };
        let millis = if forced {
            0
        } else {
            u64::try_from(delay_ms.max(0)).unwrap_or(0)
        };
        *slot = Some(Timer {
            action,
            deadline: now + Duration::from_millis(millis),
        });
    }

    /// C `stop_autohide_timer`.
    pub fn cancel(&mut self, panel: usize) {
        if let Some(slot) = self.timers.get_mut(panel) {
            *slot = None;
        }
    }

    pub fn cancel_all(&mut self) {
        for slot in &mut self.timers {
            *slot = None;
        }
    }

    /// Milliseconds until the earliest deadline, capped for `poll`. `u16::MAX`
    /// means no timer is armed. An overdue timer returns 0 so the loop runs it
    /// immediately instead of sleeping.
    pub fn timeout_ms(&self, now: Instant) -> u16 {
        let Some(deadline) = self
            .timers
            .iter()
            .flatten()
            .map(|timer| timer.deadline)
            .min()
        else {
            return u16::MAX;
        };
        if deadline <= now {
            return 0;
        }
        let millis = deadline.saturating_duration_since(now).as_millis();
        u16::try_from(millis.min(u128::from(u16::MAX))).unwrap_or(u16::MAX)
    }

    /// Removes and returns every timer whose deadline has passed.
    pub fn take_expired(&mut self, now: Instant) -> Vec<(usize, Action)> {
        let mut expired = Vec::new();
        for (panel, slot) in self.timers.iter_mut().enumerate() {
            if slot.is_some_and(|timer| timer.deadline <= now)
                && let Some(timer) = slot.take()
            {
                expired.push((panel, timer.action));
            }
        }
        expired
    }

    /// Records that `panel` was shown only to receive an active XDND drag.
    pub fn mark_shown_for_dnd(&mut self, panel: usize) {
        self.shown_for_dnd.insert(panel);
    }

    pub fn is_shown_for_dnd(&self, panel: usize) -> bool {
        self.shown_for_dnd.contains(&panel)
    }

    /// Removes and returns every panel shown for the drag, in panel order.
    pub fn take_shown_for_dnd(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.shown_for_dnd)
            .into_iter()
            .collect()
    }
}

/// True when `XQueryPointer` reports a child of `window` under the pointer.
///
/// C uses this to keep a panel visible while the pointer is over a system tray
/// icon. A failed query is treated as "no child": hiding is then allowed,
/// matching the C call site's use of the boolean return.
pub fn pointer_over_child(x11: &X11, window: Window) -> bool {
    let reply = x11
        .conn
        .query_pointer(window)
        .ok()
        .and_then(|cookie| cookie.reply().ok());
    reply.is_some_and(|reply| reply.child != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_trigger_replaces_the_pending_action() {
        let now = Instant::now();
        let mut runtime = AutohideRuntime::new(1);
        runtime.trigger(0, Action::Show, false, 200, now);
        assert_eq!(runtime.timeout_ms(now), 200);
        runtime.trigger(0, Action::Hide, false, 50, now);
        assert_eq!(runtime.timeout_ms(now), 50);
        assert_eq!(runtime.take_expired(now + Duration::from_millis(49)), []);
        assert_eq!(
            runtime.take_expired(now + Duration::from_millis(50)),
            [(0, Action::Hide)]
        );
        assert_eq!(runtime.timeout_ms(now), u16::MAX);
    }

    #[test]
    fn forced_triggers_ignore_a_five_second_timeout() {
        let now = Instant::now();
        let mut runtime = AutohideRuntime::new(2);
        runtime.trigger(0, Action::Show, false, 5000, now);
        assert_eq!(runtime.timeout_ms(now), 5000);
        assert_eq!(runtime.take_expired(now + Duration::from_millis(99)), []);
        runtime.trigger(1, Action::Show, true, 5000, now);
        assert_eq!(runtime.timeout_ms(now), 0);
        assert_eq!(
            runtime.take_expired(now),
            [(1, Action::Show)],
            "a forced event must not inherit the configured 5 s delay"
        );
    }

    #[test]
    fn hide_and_show_deadlines_are_independent_per_panel() {
        let now = Instant::now();
        let mut runtime = AutohideRuntime::new(3);
        runtime.trigger(0, Action::Show, false, 100, now);
        runtime.trigger(1, Action::Hide, false, 100, now);
        runtime.trigger(2, Action::Show, false, 300, now);
        assert_eq!(runtime.timeout_ms(now), 100);
        let expired = runtime.take_expired(now + Duration::from_millis(100));
        assert_eq!(expired, [(0, Action::Show), (1, Action::Hide)]);
        assert_eq!(runtime.timeout_ms(now + Duration::from_millis(100)), 200);
    }

    #[test]
    fn cancel_removes_only_the_named_panel() {
        let now = Instant::now();
        let mut runtime = AutohideRuntime::new(2);
        runtime.trigger(0, Action::Show, false, 100, now);
        runtime.trigger(1, Action::Hide, false, 50, now);
        runtime.cancel(0);
        assert_eq!(runtime.timeout_ms(now), 50);
        assert_eq!(
            runtime.take_expired(now + Duration::from_millis(60)),
            [(1, Action::Hide)]
        );
    }

    #[test]
    fn overdue_deadlines_report_zero_and_expire() {
        let now = Instant::now();
        let mut runtime = AutohideRuntime::new(1);
        runtime.trigger(0, Action::Hide, false, 10, now);
        let later = now + Duration::from_secs(5);
        assert_eq!(runtime.timeout_ms(later), 0);
        assert_eq!(runtime.take_expired(later), [(0, Action::Hide)]);
    }
}
