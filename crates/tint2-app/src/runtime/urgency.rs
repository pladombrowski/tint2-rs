//! Urgent-task blink state, ported from `tint2/src/taskbar/task.c`
//! (`add_urgent`, `del_urgent`, `blink_urgent`) and the `urgent_timer`
//! scheduling in C's timer list.
//!
//! The task list itself lives in [`super::taskbar::TaskbarRuntime`]; this
//! module owns the pure tick/state rule and the 10 ms first / 1 s repeating
//! timer so both can be tested without X11.

use std::time::{Duration, Instant};

use tint2_config::TaskState;

/// First blink delay, C `change_timer(&urgent_timer, true, 10, 1000, ...)`.
pub const URGENT_FIRST_DELAY: Duration = Duration::from_millis(10);
/// Repeating blink period.
pub const URGENT_PERIOD: Duration = Duration::from_secs(1);

/// C `blink_urgent` for one task: advance the tick and derive the state.
///
/// Returns `None` once the tick passed `max_tick`, leaving the last state in
/// place. Tick 1 is urgent; even ticks fall back to iconified/normal.
pub fn next_urgent_tick(
    urgent_tick: i32,
    max_tick: i32,
    iconified: bool,
) -> Option<(i32, TaskState)> {
    if urgent_tick > max_tick {
        return None;
    }
    let next = urgent_tick + 1;
    let state = if next % 2 != 0 {
        TaskState::Urgent
    } else if iconified {
        TaskState::Iconified
    } else {
        TaskState::Normal
    };
    Some((next, state))
}

/// One-shot/periodic XPending-style timer for the urgent list.
#[derive(Clone, Copy, Debug, Default)]
pub struct UrgentTimer {
    due: Option<Instant>,
}

impl UrgentTimer {
    pub const fn new() -> Self {
        Self { due: None }
    }

    /// True while the urgent list has at least one window and the timer runs.
    pub fn is_armed(self) -> bool {
        self.due.is_some()
    }

    /// C `change_timer(..., 10, 1000, ...)`: arm only when not already armed.
    pub fn arm(&mut self, now: Instant) {
        if self.due.is_none() {
            self.due = Some(now + URGENT_FIRST_DELAY);
        }
    }

    /// C's timer list reschedules the same 1 s period after every callback.
    pub fn reschedule(&mut self, now: Instant) {
        self.due = Some(now + URGENT_PERIOD);
    }

    /// C `stop_timer(&urgent_timer)`.
    pub fn stop(&mut self) {
        self.due = None;
    }

    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// True when the callback should run now.
    pub fn is_due(self, now: Instant) -> bool {
        self.due.is_some_and(|due| now >= due)
    }

    /// Milliseconds until the next callback, for the event-loop poll timeout.
    pub fn timeout_ms(self, now: Instant) -> u16 {
        let Some(due) = self.due else {
            return u16::MAX;
        };
        let millis = due.saturating_duration_since(now).as_millis();
        u16::try_from(millis.min(u128::from(u16::MAX))).unwrap_or(u16::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urgent_blink_sequence_matches_c() {
        // urgent_tick starts at 0; the C loop tests the current tick against
        // max before incrementing. With max 14 ticks 1..=15 are applied, tick
        // 15 is urgent and no later tick reverts it, so the button ends urgent.
        let mut tick = 0;
        let mut states = Vec::new();
        while let Some((next, state)) = next_urgent_tick(tick, 14, false) {
            tick = next;
            states.push((tick, state));
        }
        assert_eq!(states.len(), 15);
        assert_eq!(states[0], (1, TaskState::Urgent));
        assert_eq!(states[1], (2, TaskState::Normal));
        assert_eq!(states[13], (14, TaskState::Normal));
        assert_eq!(states[14], (15, TaskState::Urgent));
        assert!(next_urgent_tick(15, 14, false).is_none());

        // Iconified windows alternate urgent/iconified on even ticks.
        assert_eq!(next_urgent_tick(0, 14, true), Some((1, TaskState::Urgent)));
        assert_eq!(
            next_urgent_tick(1, 14, true),
            Some((2, TaskState::Iconified))
        );

        // max_tick 0 applies one urgent tick and then stays urgent forever
        // because no later tick reverts it.
        assert_eq!(next_urgent_tick(0, 0, false), Some((1, TaskState::Urgent)));
        assert!(next_urgent_tick(1, 0, false).is_none());
    }

    #[test]
    fn timer_uses_ten_milliseconds_then_one_second() {
        let now = Instant::now();
        let mut timer = UrgentTimer::new();
        assert!(!timer.is_armed());
        timer.arm(now);
        assert_eq!(timer.due(), Some(now + URGENT_FIRST_DELAY));
        assert!(timer.is_due(now + URGENT_FIRST_DELAY));
        timer.arm(now + Duration::from_millis(5));
        assert_eq!(
            timer.due(),
            Some(now + URGENT_FIRST_DELAY),
            "arming twice must not move the first expiration"
        );
        timer.reschedule(now);
        assert_eq!(timer.due(), Some(now + URGENT_PERIOD));
        assert_eq!(timer.timeout_ms(now), 1000);
        timer.stop();
        assert!(!timer.is_armed());
        assert_eq!(timer.timeout_ms(now), u16::MAX);
    }
}
