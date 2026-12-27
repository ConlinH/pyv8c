//! One Realm's timer queue. The owner executes JS and drains microtasks
//! between begin and finish, without holding a borrow of this queue.
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

// Insertion order breaks ties even if a JS timer ID is reused.
type Slot = (Instant, u64);

struct Timer {
    slot: Slot,
    level: u8,
    interval: Option<Duration>,
}

#[derive(Default)]
pub struct Timers {
    pending: BTreeMap<Slot, u32>,
    by_id: HashMap<u32, Timer>,
    firing: Option<(u32, u8)>,
    last_id: u32,
    serial: u64,
}

fn clamped(delay: Duration, level: u8) -> Duration {
    // Blink numbers the outermost timer 1. Its seventh firing is clamped.
    if level > 6 {
        delay.max(Duration::from_millis(4))
    } else {
        delay
    }
}

fn next_tick(due: Instant, now: Instant, period: Duration) -> Instant {
    if period.is_zero() {
        return now;
    }
    // Blink TimerBase::RunInternal skips missed ticks, preserving phase
    // and allowing at least 5% of the period before the next tick.
    let earliest = now + period / 20;
    let offset = (earliest - due).as_nanos() % period.as_nanos();
    if offset == 0 {
        earliest
    } else {
        earliest + (period - Duration::from_nanos(offset as u64))
    }
}

impl Timers {
    pub fn schedule(&mut self, delay_ms: i32, repeat: bool, now: Instant) -> Option<u32> {
        let level = self.firing.map_or(1, |(_, level)| level.saturating_add(1));
        let delay = clamped(Duration::from_millis(delay_ms.max(0) as u64), level);
        let due = now.checked_add(delay)?;
        // Both kinds share the same positive Web IDL long ID space.
        let id = (0..=self.by_id.len() + 1).find_map(|_| {
            self.last_id = self.last_id % i32::MAX as u32 + 1;
            let id = self.last_id;
            (!self.by_id.contains_key(&id) && !matches!(self.firing, Some((n, _)) if n == id))
                .then_some(id)
        })?;
        self.serial += 1;
        let slot = (due, self.serial);
        self.by_id.insert(
            id,
            Timer {
                slot,
                level,
                interval: repeat.then_some(delay),
            },
        );
        self.pending.insert(slot, id);
        Some(id)
    }

    pub fn cancel(&mut self, id: u32) -> bool {
        let Some(timer) = self.by_id.remove(&id) else {
            return false;
        };
        self.pending.remove(&timer.slot);
        true
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.pending.first_key_value().map(|(&(due, _), _)| due)
    }

    pub fn begin(&mut self, now: Instant) -> Option<u32> {
        if self.firing.is_some() || self.deadline()? > now {
            return None;
        }
        let ((due, _), id) = self.pending.pop_first()?;
        let timer = self.by_id.get_mut(&id)?;
        self.firing = Some((id, timer.level));
        let Some(period) = timer.interval else {
            self.by_id.remove(&id);
            return Some(id);
        };
        // Reserve the next tick before user code schedules more timers.
        // It remains cancellable by ID, including from a microtask.
        timer.level = timer.level.saturating_add(1);
        let delay = clamped(period, timer.level);
        self.serial += 1;
        timer.slot = (next_tick(due, now, period) + (delay - period), self.serial);
        timer.interval = Some(delay);
        Some(id)
    }

    /// Return whether the adapter should retain this callback again. A
    /// terminated script must not leave an uninterruptible repeating task.
    pub fn finish(&mut self, completed: bool) -> bool {
        // A long callback can leave one overdue tick. Keep its original
        // deadline relative to other pending tasks, not the return time.
        let Some((id, _)) = self.firing.take() else {
            return false;
        };
        if !completed {
            self.by_id.remove(&id);
            return false;
        }
        let Some(timer) = self.by_id.get(&id) else {
            return false;
        };
        self.pending.insert(timer.slot, id);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_and_id_wrap_preserve_fifo() {
        let mut timers = Timers::default();
        let now = Instant::now();
        let first = timers.schedule(-1, false, now).unwrap();
        let removed = timers.schedule(0, false, now).unwrap();
        timers.last_id = i32::MAX as u32 - 1;
        let high = timers.schedule(0, false, now).unwrap();
        let low = timers.schedule(0, false, now).unwrap();
        assert!(low < high);
        assert!(timers.cancel(first));
        assert!(timers.cancel(removed));
        for id in [high, low] {
            assert_eq!(timers.begin(now), Some(id));
            assert_eq!(timers.begin(now), None);
            assert!(!timers.finish(true));
        }
        assert_eq!(timers.deadline(), None);
    }

    #[test]
    fn nesting_applies_to_both_repetitions_and_chained_timeouts() {
        for repeat in [false, true] {
            let mut timers = Timers::default();
            let mut now = Instant::now();
            let mut id = timers.schedule(0, repeat, now).unwrap();
            for level in 1..=8 {
                if level > 6 {
                    assert_eq!(timers.begin(now), None);
                    now += Duration::from_millis(4);
                }
                assert_eq!(timers.deadline(), Some(now));
                assert_eq!(timers.begin(now), Some(id));
                if !repeat {
                    id = timers.schedule(0, false, now).unwrap();
                }
                assert_eq!(timers.finish(true), repeat);
            }
            assert!(timers.cancel(id));
            timers.schedule(0, false, now).unwrap();
            assert_eq!(timers.deadline(), Some(now));
        }
    }

    #[test]
    fn late_interval_skips_missed_beats_and_can_cancel_itself() {
        let mut timers = Timers::default();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let id = timers.schedule(10, true, t).unwrap();
        assert_eq!(timers.begin(at(10)), Some(id));
        assert!(timers.finish(true));
        assert_eq!(timers.deadline(), Some(at(20)));
        assert_eq!(timers.begin(at(47)), Some(id));
        assert!(timers.finish(true));
        assert_eq!(timers.deadline(), Some(at(50)));
        assert_eq!(timers.begin(at(50)), Some(id));
        assert!(timers.cancel(id));
        assert!(!timers.finish(true));
        assert_eq!(timers.deadline(), None);
    }
}
