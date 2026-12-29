//! Per-Realm animation frame callback queue and frame pacing. No JS handles or closures.
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

pub const FRAME_INTERVAL: Duration = Duration::from_millis(16);

#[derive(Default)]
pub struct AnimationFrames {
    pending: VecDeque<u32>,
    live: HashSet<u32>,
    active: VecDeque<u32>,
    active_timestamp: f64,
    active_in_progress: bool,
    last_id: u32,
    next_frame: Option<Instant>,
    last_frame: Option<Instant>,
}

impl AnimationFrames {
    pub fn schedule(&mut self, now: Instant) -> Option<u32> {
        let id = (0..=self.live.len() + 1).find_map(|_| {
            if self.last_id == i32::MAX as u32 {
                self.pending.retain(|id| self.live.contains(id));
                self.active.retain(|id| self.live.contains(id));
            }
            self.last_id = self.last_id % (i32::MAX as u32) + 1;
            let candidate = self.last_id;
            (!self.live.contains(&candidate)).then_some(candidate)
        })?;
        self.live.insert(id);
        self.pending.push_back(id);
        if self.next_frame.is_none() && !self.active_in_progress {
            let due = self
                .last_frame
                .and_then(|last| last.checked_add(FRAME_INTERVAL))
                .map_or(now, |next| next.max(now));
            self.next_frame = Some(due);
        }
        Some(id)
    }

    pub fn cancel(&mut self, id: i32) -> bool {
        if id <= 0 {
            return false;
        }
        let id = id as u32;
        if !self.live.remove(&id) {
            return false;
        }
        // Tombstones are skipped at dispatch. Compact geometrically, not once per ID.
        if self.live.is_empty() {
            self.pending.clear();
        } else if self.pending.len() > 2 * self.live.len() + 32 {
            self.pending.retain(|queued| self.live.contains(queued));
        }
        if self.pending.is_empty() && !self.active_in_progress {
            self.next_frame = None;
        }
        true
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn is_active(&self) -> bool {
        self.active_in_progress
    }

    pub fn deadline(
        &self,
        now: Instant,
        observers_dirty: bool,
        observer_delay: Option<Instant>,
    ) -> Option<Instant> {
        let mut due = self.next_frame;
        if observers_dirty {
            let obs_due = self
                .last_frame
                .and_then(|last| last.checked_add(FRAME_INTERVAL))
                .map_or(now, |next| next.max(now));
            due = Some(due.map_or(obs_due, |cur| cur.min(obs_due)));
        }
        if let Some(delayed) = observer_delay {
            due = Some(due.map_or(delayed, |cur| cur.min(delayed)));
        }
        due
    }

    pub fn begin_frame(&mut self, now: Instant, timestamp_ms: f64) {
        self.active = std::mem::take(&mut self.pending);
        self.active_timestamp = timestamp_ms;
        self.active_in_progress = true;
        self.next_frame = None;
        self.last_frame = Some(now);
    }

    pub fn next_callback(&mut self) -> Option<(u32, f64)> {
        while let Some(id) = self.active.pop_front() {
            if self.live.remove(&id) {
                return Some((id, self.active_timestamp));
            }
        }
        None
    }

    pub fn finish_frame(&mut self, now: Instant) {
        // The V8 scope drops this batch, including callbacks skipped by termination.
        for id in self.active.drain(..) {
            self.live.remove(&id);
        }
        self.active_in_progress = false;
        if !self.live.is_empty() {
            let due = self
                .last_frame
                .and_then(|last| last.checked_add(FRAME_INTERVAL))
                .map_or(now, |next| next.max(now));
            self.next_frame = Some(due);
        } else {
            self.pending.clear();
            self.next_frame = None;
        }
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.live.clear();
        self.active.clear();
        self.active_in_progress = false;
        self.next_frame = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_shared_timestamp_cancel_and_next_frame() {
        let mut frames = AnimationFrames::default();
        let t0 = Instant::now();
        assert_eq!(frames.deadline(t0, false, None), None);

        let a = frames.schedule(t0).unwrap();
        let b = frames.schedule(t0).unwrap();
        let c = frames.schedule(t0).unwrap();
        assert_eq!((a, b, c), (1, 2, 3));
        assert_eq!(frames.deadline(t0, false, None), Some(t0));

        frames.begin_frame(t0, 12.5);
        assert!(frames.is_active());
        assert_eq!(frames.next_callback(), Some((a, 12.5)));
        // Cancel b inside a's turn and schedule d for the NEXT frame.
        assert!(frames.cancel(b as i32));
        assert!(!frames.cancel(b as i32));
        assert!(!frames.cancel(0));
        assert!(!frames.cancel(-5));
        let d = frames.schedule(t0).unwrap();
        assert_eq!(d, 4);
        assert_eq!(frames.next_callback(), Some((c, 12.5)));
        assert_eq!(frames.next_callback(), None);
        frames.finish_frame(t0);

        assert!(!frames.is_active());
        let expected_next = t0 + FRAME_INTERVAL;
        assert_eq!(frames.deadline(t0, false, None), Some(expected_next));

        let t1 = expected_next + Duration::from_millis(2);
        frames.begin_frame(t1, 30.5);
        assert_eq!(frames.next_callback(), Some((d, 30.5)));
        assert_eq!(frames.next_callback(), None);
        frames.finish_frame(t1);
        assert_eq!(frames.deadline(t1, false, None), None);
    }

    #[test]
    fn interrupted_frame_only_discards_current_batch() {
        let mut frames = AnimationFrames::default();
        let now = Instant::now();
        let a = frames.schedule(now).unwrap();
        let b = frames.schedule(now).unwrap();
        frames.begin_frame(now, 1.);
        assert_eq!(frames.next_callback(), Some((a, 1.)));
        let next = frames.schedule(now).unwrap();
        frames.finish_frame(now);
        assert!(!frames.cancel(b as i32));
        frames.begin_frame(now, 2.);
        assert_eq!(frames.next_callback(), Some((next, 2.)));
        frames.finish_frame(now);
        assert_eq!(frames.deadline(now, false, None), None);
    }

    #[test]
    fn id_wraps_skipping_live_ids_and_dirty_observer_schedules_frame() {
        let mut frames = AnimationFrames::default();
        let t0 = Instant::now();
        frames.last_id = i32::MAX as u32 - 1;
        let max_id = frames.schedule(t0).unwrap();
        assert_eq!(max_id, i32::MAX as u32);
        let first = frames.schedule(t0).unwrap();
        assert_eq!(first, 1);
        assert!(frames.cancel(max_id as i32));
        frames.last_id = i32::MAX as u32;
        let wrapped = frames.schedule(t0).unwrap();
        assert_eq!(wrapped, 2);

        frames.clear();
        assert_eq!(frames.deadline(t0, false, None), None);
        assert_eq!(frames.deadline(t0, true, None), Some(t0));
        let delayed = t0 + Duration::from_millis(100);
        assert_eq!(frames.deadline(t0, false, Some(delayed)), Some(delayed));
    }
}
