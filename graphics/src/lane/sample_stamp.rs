// Modified by enzUI contributors. See FORK.md.
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Debug, Default)]
pub(super) struct SampleStamp(AtomicU64);

impl SampleStamp {
    pub(super) fn publish(&self, elapsed: Duration) {
        let value = u64::try_from(elapsed.as_nanos())
            .ok()
            .and_then(|value| value.checked_add(1));
        self.0.store(value.unwrap_or(0), Ordering::Release);
    }

    pub(super) fn elapsed(&self) -> Option<Duration> {
        self.0
            .load(Ordering::Acquire)
            .checked_sub(1)
            .map(Duration::from_nanos)
    }
}
