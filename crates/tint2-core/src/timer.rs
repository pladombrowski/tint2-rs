//! Monotonic timer queue shared by the panel runtime.
//!
//! Ports the scheduling behavior of tint2's `util/timer.c`: one-shot timers are
//! removed on expiry, periodic timers are rescheduled at `now + period`, and
//! canceled timers leave stale heap entries that are ignored.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::time::{Duration, Instant};

pub type TimerId = u64;

#[derive(Clone, Copy, Debug)]
struct TimerSpec {
    deadline: Instant,
    period: Option<Duration>,
}

/// Longest accepted delay or period; longer values are clamped so
/// `Instant + duration` cannot panic on overflow.
const MAX_TIMER_DELAY: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

fn clamp_duration(duration: Duration) -> Duration {
    duration.min(MAX_TIMER_DELAY)
}

fn deadline_after(now: Instant, delay: Duration) -> Instant {
    // The clamp keeps this representable on supported platforms; the fallback
    // avoids a panic on a hypothetical clock whose range is exhausted.
    now.checked_add(clamp_duration(delay)).unwrap_or(now)
}

/// A queue of one-shot and periodic timers keyed by [`TimerId`].
#[derive(Debug, Default)]
pub struct TimerQueue {
    next_id: TimerId,
    heap: BinaryHeap<Reverse<(Instant, TimerId)>>,
    active: HashMap<TimerId, TimerSpec>,
}

impl TimerQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Schedules a timer that expires at `deadline`, optionally repeating.
    ///
    /// `Some(Duration::ZERO)` is normalized to `None` (one-shot), matching C's
    /// `period_ms == 0`. Periods longer than `MAX_TIMER_DELAY` are clamped.
    pub fn schedule_at(&mut self, deadline: Instant, period: Option<Duration>) -> TimerId {
        let period = period
            .filter(|period| !period.is_zero())
            .map(clamp_duration);
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        self.heap.push(Reverse((deadline, id)));
        self.active.insert(id, TimerSpec { deadline, period });
        id
    }

    /// Schedules a timer relative to [`Instant::now`].
    ///
    /// Delays longer than `MAX_TIMER_DELAY` are clamped instead of panicking.
    pub fn schedule_in(&mut self, delay: Duration, period: Option<Duration>) -> TimerId {
        self.schedule_at(deadline_after(Instant::now(), delay), period)
    }

    /// Cancels an active timer, returning whether it existed.
    pub fn cancel(&mut self, id: TimerId) -> bool {
        self.active.remove(&id).is_some()
    }

    /// The earliest deadline among active timers.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.active.values().map(|spec| spec.deadline).min()
    }

    /// Time from `now` until the next deadline, saturating at zero.
    pub fn duration_until_next(&self, now: Instant) -> Option<Duration> {
        self.next_deadline()
            .map(|deadline| deadline.saturating_duration_since(now))
    }

    /// Removes and returns every timer whose deadline is at or before `now`.
    ///
    /// Periodic timers are rescheduled at `now + period` and keep their id.
    ///
    /// The returned ids form a batch. No callbacks run here, so a callback that
    /// later cancels another timer from the same batch cannot remove it from
    /// this vector; the dispatcher must track a canceled set (Task 31).
    pub fn pop_expired(&mut self, now: Instant) -> Vec<TimerId> {
        let mut expired = Vec::new();
        let mut rescheduled = Vec::new();

        while let Some(&Reverse((deadline, id))) = self.heap.peek() {
            if deadline > now {
                break;
            }
            self.heap.pop();

            let Some(spec) = self.active.get(&id).copied() else {
                continue;
            };
            if spec.deadline != deadline {
                continue;
            }

            self.active.remove(&id);
            expired.push(id);
            if let Some(period) = spec.period {
                rescheduled.push((id, deadline_after(now, period), period));
            }
        }

        for (id, deadline, period) in rescheduled {
            self.active.insert(
                id,
                TimerSpec {
                    deadline,
                    period: Some(period),
                },
            );
            self.heap.push(Reverse((deadline, id)));
        }

        expired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn expires_in_deadline_order() {
        let t0 = Instant::now();
        let mut q = TimerQueue::new();
        let a = q.schedule_at(t0 + ms(30), None);
        let b = q.schedule_at(t0 + ms(10), None);
        let c = q.schedule_at(t0 + ms(20), None);

        assert_eq!(q.next_deadline(), Some(t0 + ms(10)));
        assert!(q.pop_expired(t0 + ms(5)).is_empty());
        assert_eq!(q.pop_expired(t0 + ms(25)), vec![b, c]);
        assert_eq!(q.next_deadline(), Some(t0 + ms(30)));
        assert_eq!(q.pop_expired(t0 + ms(30)), vec![a]);
        assert_eq!(q.next_deadline(), None);
        assert!(q.pop_expired(t0 + ms(100)).is_empty());
    }

    #[test]
    fn same_deadline_pops_in_schedule_order() {
        let t0 = Instant::now();
        let mut q = TimerQueue::new();
        let a = q.schedule_at(t0 + ms(10), None);
        let b = q.schedule_at(t0 + ms(10), None);
        assert_eq!(q.pop_expired(t0 + ms(10)), vec![a, b]);
    }

    #[test]
    fn cancel_removes_timer_and_ignores_stale_heap_entry() {
        let t0 = Instant::now();
        let mut q = TimerQueue::new();
        let a = q.schedule_at(t0 + ms(10), None);
        let b = q.schedule_at(t0 + ms(20), None);

        assert!(q.cancel(a));
        assert!(!q.cancel(a));
        assert!(!q.cancel(9999));
        assert_eq!(q.next_deadline(), Some(t0 + ms(20)));
        assert!(q.pop_expired(t0 + ms(15)).is_empty());
        assert_eq!(q.pop_expired(t0 + ms(20)), vec![b]);
        assert_eq!(q.next_deadline(), None);
    }

    #[test]
    fn periodic_timer_reschedules_from_now() {
        let t0 = Instant::now();
        let mut q = TimerQueue::new();
        let a = q.schedule_at(t0 + ms(10), Some(ms(10)));

        assert_eq!(q.pop_expired(t0 + ms(10)), vec![a]);
        assert_eq!(q.next_deadline(), Some(t0 + ms(20)));
        assert!(q.pop_expired(t0 + ms(15)).is_empty());
        assert_eq!(q.pop_expired(t0 + ms(20)), vec![a]);
        assert_eq!(q.next_deadline(), Some(t0 + ms(30)));
        assert!(q.cancel(a));
        assert_eq!(q.next_deadline(), None);
    }

    #[test]
    fn late_periodic_pop_reschedules_after_now_not_deadline() {
        let t0 = Instant::now();
        let mut q = TimerQueue::new();
        let a = q.schedule_at(t0 + ms(10), Some(ms(10)));
        assert_eq!(q.pop_expired(t0 + ms(35)), vec![a]);
        assert_eq!(q.next_deadline(), Some(t0 + ms(45)));
    }

    #[test]
    fn zero_period_is_normalized_to_one_shot() {
        let t0 = Instant::now();
        let mut q = TimerQueue::new();
        let a = q.schedule_at(t0, Some(Duration::ZERO));
        assert_eq!(q.pop_expired(t0), vec![a]);
        assert_eq!(q.next_deadline(), None);
        assert!(q.pop_expired(t0).is_empty());

        let b = q.schedule_in(Duration::ZERO, Some(Duration::ZERO));
        assert_eq!(q.pop_expired(Instant::now()), vec![b]);
        assert_eq!(q.next_deadline(), None);
    }

    #[test]
    fn duration_until_next_saturates_at_zero() {
        let t0 = Instant::now();
        let mut q = TimerQueue::new();
        assert_eq!(q.duration_until_next(t0), None);

        let a = q.schedule_at(t0 + ms(50), None);
        assert_eq!(q.duration_until_next(t0 + ms(20)), Some(ms(30)));
        assert_eq!(q.duration_until_next(t0 + ms(50)), Some(Duration::ZERO));
        assert_eq!(q.duration_until_next(t0 + ms(60)), Some(Duration::ZERO));

        assert!(q.cancel(a));
        assert_eq!(q.duration_until_next(t0), None);
    }

    #[test]
    fn schedule_in_uses_current_instant() {
        let before = Instant::now();
        let mut q = TimerQueue::new();
        let id = q.schedule_in(ms(100), None);
        let after = Instant::now();

        let deadline = q.next_deadline().expect("timer scheduled");
        assert!(deadline >= before + ms(100));
        assert!(deadline <= after + ms(100));
        assert!(q.pop_expired(before).is_empty());
        assert_eq!(q.pop_expired(after + ms(100)), vec![id]);
    }

    #[test]
    fn schedule_in_periodic_keeps_id() {
        let t0 = Instant::now();
        let mut q = TimerQueue::new();
        let id = q.schedule_at(t0 + ms(5), Some(ms(5)));
        assert_eq!(q.pop_expired(t0 + ms(5)), vec![id]);
        assert_eq!(q.pop_expired(t0 + ms(10)), vec![id]);
    }

    #[test]
    fn huge_delays_and_periods_are_clamped() {
        let t0 = Instant::now();
        let mut q = TimerQueue::new();

        let before = Instant::now();
        let one_shot = q.schedule_in(Duration::MAX, None);
        let after = Instant::now();
        let deadline = q.next_deadline().expect("timer scheduled");
        assert!(deadline >= before + MAX_TIMER_DELAY);
        assert!(deadline <= after + MAX_TIMER_DELAY);
        assert!(q.cancel(one_shot));

        let periodic = q.schedule_at(t0 + ms(1), Some(Duration::MAX));
        assert_eq!(q.pop_expired(t0 + ms(1)), vec![periodic]);
        assert_eq!(q.next_deadline(), Some(t0 + ms(1) + MAX_TIMER_DELAY));
    }
}
