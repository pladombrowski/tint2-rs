//! Second-boundary scheduling for the panel clock, ported from C
//! `clock/clock.c::ms_until_second_change` and `update_clocks_sec`.
//!
//! With at least one clock panel the event loop sleeps exactly until the next
//! whole wall-clock second (1..=1000 ms); the X connection or a signal can wake
//! it earlier. Without a clock C never arms the clock timer, so the loop uses a
//! finite 1 s idle fallback instead of blocking indefinitely; Task 31 replaces
//! this loop and its signal handling.

use tint2_core::timefmt::ms_until_next_second;
use tint2_ui::panel::PanelRuntime;

/// No-clock idle poll interval. Finite so a missed signal or already-buffered
/// X event cannot leave the process asleep forever.
pub const IDLE_POLL_MS: u16 = 1000;

/// Poll timeout for `gettimeofday().tv_usec`, exactly the C timer delay.
///
/// Returns `1..=1000` ms: `0` is elevated to `1` so the loop cannot busy-spin,
/// and out-of-range microseconds are clamped to the same range.
pub fn poll_timeout_ms(usec: i32) -> u16 {
    let usec = usec.clamp(0, 999_999);
    ms_until_next_second(usec).clamp(1, 1000) as u16
}

/// Timeout selection for the event loop.
///
/// Clock panels keep the exact second-boundary delay; without one the loop
/// idles for at most [`IDLE_POLL_MS`] so signals and buffered events are
/// serviced even if the X fd wakeup is missed.
pub fn poll_timeout_for(has_clock: bool, usec: i32) -> u16 {
    if has_clock {
        poll_timeout_ms(usec)
    } else {
        IDLE_POLL_MS
    }
}

/// C `update_clocks_sec`: formats every panel clock for `epoch`.
///
/// Returns true when any clock text changed; the caller then relayouts the
/// panels before the next render so a wider time string is never clipped.
pub fn on_tick(panels: &mut [PanelRuntime], epoch: i64) -> bool {
    let mut changed = false;
    for panel in panels.iter_mut() {
        changed |= panel.update_clock(epoch);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::{IDLE_POLL_MS, poll_timeout_for, poll_timeout_ms};

    #[test]
    fn poll_timeout_hits_the_exact_second_boundary() {
        assert_eq!(poll_timeout_ms(0), 1000);
        assert_eq!(poll_timeout_ms(1), 1000);
        assert_eq!(poll_timeout_ms(999), 1000);
        assert_eq!(poll_timeout_ms(500_000), 500);
        assert_eq!(poll_timeout_ms(999_999), 1);
    }

    #[test]
    fn poll_timeout_never_returns_zero_or_exceeds_one_second() {
        for usec in [-1, 0, 999_999, 1_000_000, 2_000_000] {
            let ms = poll_timeout_ms(usec);
            assert!((1..=1000).contains(&ms), "usec={usec} ms={ms}");
        }
    }

    #[test]
    fn clock_uses_boundary_and_idle_uses_one_second_fallback() {
        assert_eq!(poll_timeout_for(true, 0), 1000);
        assert_eq!(poll_timeout_for(true, 500_000), 500);
        assert_eq!(poll_timeout_for(true, 999_999), 1);
        assert_eq!(poll_timeout_for(false, 0), IDLE_POLL_MS);
        assert_eq!(poll_timeout_for(false, 999_999), IDLE_POLL_MS);
    }
}
