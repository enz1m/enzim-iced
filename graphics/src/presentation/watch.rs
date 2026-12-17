// Modified by enzUI contributors. See FORK.md.
//! Bounded observations of compositor-confirmed owned frames, without retaining scene resources.

use super::{FrameKey, FrameOwner, Outcome, Quality, Resolved};
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// A raw compositor receipt for an owned-layout frame, not input or surface-transfer authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Receipt {
    /// Exact joined window, surface, ownership, scene and submission identity.
    pub key: FrameKey,
    /// The compositor's POSIX timestamp clock.
    pub clock_id: u32,
    /// Presentation time in that clock, without a clock-domain conversion.
    pub at_ns: u64,
    /// Advertised output refresh period; always nonzero for these observations.
    pub refresh_ns: u32,
    /// The single output on which this frame was presented.
    pub output_id: u32,
}

/// One latest receipt; it owns no allocation snapshot, paint, font, widget or GPU resource.
///
/// Contention may skip an observation. Callers must bound their wait and independently
/// verify complete cadence rather than interpreting this slot as a frame history.
#[derive(Debug, Default)]
pub struct Watch {
    latest: Mutex<Option<Receipt>>,
}

impl Watch {
    /// Returns a receipt strictly newer than `after_ns` in the requested clock and window.
    /// `None` as the window accepts the first qualifying window; it does not combine clocks.
    pub fn after(&self, clock_id: u32, after_ns: u64, window: Option<u64>) -> Option<Receipt> {
        self.latest.try_lock().ok()?.filter(|receipt| {
            receipt.clock_id == clock_id
                && receipt.at_ns > after_ns
                && window.is_none_or(|window| receipt.key.window_id == window)
        })
    }

    fn record(&self, resolved: &Resolved) {
        let Outcome::Presented(stamp) = &resolved.outcome else {
            return;
        };
        if resolved.quality != Quality::CompositorPresented
            || resolved.frame.owner != FrameOwner::Lane
            || stamp.refresh_ns == 0
            || stamp.output_ids.len() != 1
            || stamp.nanoseconds >= 1_000_000_000
            || resolved.frame.tracks.is_empty()
            || resolved.frame.tracks.len() > 8
        {
            return;
        }
        let Some(layout) = &resolved.frame.layout else {
            return;
        };
        if !layout
            .driver_nodes()
            .eq(resolved.frame.tracks.iter().map(|track| track.node.0))
        {
            return;
        }
        let Some(at_ns) = stamp
            .seconds
            .checked_mul(1_000_000_000)
            .and_then(|value| value.checked_add(u64::from(stamp.nanoseconds)))
        else {
            return;
        };
        let Ok(mut latest) = self.latest.try_lock() else {
            return;
        };
        if latest
            .is_some_and(|previous| previous.clock_id != stamp.clock_id || previous.at_ns >= at_ns)
        {
            return;
        }
        *latest = Some(Receipt {
            key: resolved.frame.key,
            clock_id: stamp.clock_id,
            at_ns,
            refresh_ns: stamp.refresh_ns,
            output_id: stamp.output_ids[0],
        });
    }
}

static OBSERVER: OnceLock<Mutex<Weak<Watch>>> = OnceLock::new();

/// Observes future joined frames, including from windows that already exist.
///
/// Subscribers share a bounded slot. The publisher holds only a weak reference;
/// dropping the last subscriber releases the watch. Poisoned registration returns `None`.
pub fn subscribe() -> Option<Arc<Watch>> {
    let mut slot = OBSERVER
        .get_or_init(|| Mutex::new(Weak::new()))
        .lock()
        .ok()?;
    if let Some(watch) = slot.upgrade() {
        return Some(watch);
    }
    let watch = Arc::new(Watch::default());
    *slot = Arc::downgrade(&watch);
    Some(watch)
}

pub(super) fn publish(resolved: &Resolved) {
    let Some(slot) = OBSERVER.get() else {
        return;
    };
    let watch = slot.try_lock().ok().and_then(|slot| slot.upgrade());
    if let Some(watch) = watch {
        watch.record(resolved);
    }
}
