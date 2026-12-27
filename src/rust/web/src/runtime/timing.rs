//! Each Window gets one monotonic time origin, including before the first
//! performance getter. Wall clock changes must not affect subsequent reads.
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy)]
pub struct TimeOrigin {
    start: Instant,
    epoch_ms: f64,
}

impl TimeOrigin {
    // Only a duration crosses the engine boundary. Include resource loading
    // and owner queue time in a committed navigation's clock.
    pub fn capture(elapsed: std::time::Duration) -> Option<Self> {
        let start = Instant::now().checked_sub(elapsed)?;
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .checked_sub(elapsed)?;
        Some(Self {
            start,
            epoch_ms: millis(epoch),
        })
    }

    pub fn read(&self, key: &str) -> Option<f64> {
        match key {
            "timeOrigin" => Some(self.epoch_ms),
            "now" => Some(millis(self.start.elapsed())),
            _ => None,
        }
    }
}

// Non-cross-origin-isolated contexts expose 100 microsecond precision.
fn millis(duration: std::time::Duration) -> f64 {
    (duration.as_micros() / 100) as f64 / 10.0
}
