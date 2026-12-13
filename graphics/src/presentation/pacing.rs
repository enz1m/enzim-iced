// Modified by enzUI contributors. See FORK.md.
//! Sampling motion for the moment a frame is shown (enzUI-ICED #3082).
//!
//! A frame's motion used to be evaluated at the instant its thread woke. With
//! FIFO and several frames in flight, the gap between that wake and the
//! vblank the frame lands on varies from frame to frame. The curve is smooth,
//! but its samples are unevenly spaced in presentation time, and the result
//! reads as micro-stutter.
//!
//! [`PresentationGrid`] is the vblank grid a surface presents on. The runtime
//! derives it from the last `wp_presentation.presented` timestamp plus the
//! compositor's `refresh`. [`FramePacer`] turns a wake instant into the grid
//! instant the frame is predicted to be presented at. It advances exactly one
//! refresh per presented frame in steady state, so a linear motion moves by a
//! constant step per shown frame.

use std::time::{Duration, Instant};

/// The vblank grid of one surface: a presented instant and the refresh
/// period after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentationGrid {
    /// A presentation the compositor reported, in this process's clock.
    pub anchor: Instant,
    /// The compositor-stated refresh period. Never a guessed constant.
    pub period: Duration,
}

impl PresentationGrid {
    /// A grid, or `None` for a zero period (the protocol's "unknown").
    pub fn new(anchor: Instant, period: Duration) -> Option<Self> {
        (!period.is_zero()).then_some(Self { anchor, period })
    }

    /// The first grid instant strictly after `instant`.
    pub fn next_after(&self, instant: Instant) -> Instant {
        let period = self.period.as_nanos();
        let steps = match instant.checked_duration_since(self.anchor) {
            Some(elapsed) => elapsed.as_nanos() / period + 1,
            // An anchor in the future (a clock-conversion rounding edge) is
            // itself the next vblank.
            None => 0,
        };
        self.anchor + nanos(steps.saturating_mul(period))
    }
}

/// How far ahead of the predicted target a paced sample may run before it is
/// pulled back to the grid, in periods.
///
/// Steady state never approaches it. It only bounds the case where frames are
/// presented faster than one per vblank, which would otherwise let the
/// one-period-per-frame rule run arbitrarily far ahead of the screen.
const MAX_LEAD_PERIODS: u32 = 3;

/// How long no frame may have been presented before a grid is adopted by a
/// pacer that was sampling at wake: longer than any frame interval, so the
/// adoption happens between travels, never within one.
pub const ADOPT_AFTER_IDLE: Duration = Duration::from_millis(100);

/// Predicts the presentation instant of each frame one surface presents.
#[derive(Debug, Clone, Default)]
pub struct FramePacer {
    last_target: Option<Instant>,
    /// Whether `last_target` was the grid's prediction. A wake-sampled frame
    /// is not, so a grid that appears mid-travel waits for an idle gap.
    last_on_grid: bool,
    /// Whether the target most recently returned was on the grid, committed
    /// by [`presented`](Self::presented).
    pending_on_grid: bool,
}

impl FramePacer {
    /// A pacer with no presented frame yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The instant to sample motion at for a frame woken at `wake`.
    ///
    /// `lead` is how many vblanks after the first possible one the frame is
    /// expected to land. The lane passes one because it submits a frame ahead
    /// under FIFO.
    ///
    /// The target is the grid instant `lead` periods after the first vblank
    /// following `wake`, and never less than one period after the previous
    /// target. Under FIFO every presented frame occupies its own vblank, so a
    /// wake that jitters early still advances the motion by exactly one
    /// period. A missed vblank shows up as a later wake and advances by two.
    ///
    /// Without a grid (no protocol, no stated refresh, a clock that cannot be
    /// converted), this is `wake`: the old behaviour, never a guessed refresh.
    ///
    /// A grid that becomes known while frames are being sampled at wake (the
    /// first feedback of a session arrives mid-travel) is adopted only after
    /// an idle gap of [`ADOPT_AFTER_IDLE`]. Adopting it during continuous
    /// motion would leap the motion ahead by the whole latency the grid
    /// removes, two frames' worth on a FIFO lane. Measured live, that is a
    /// 100 px jump of a panel slide, and a gradual catch-up only turns it into
    /// several uneven steps. Between travels nothing moves, so the shift is
    /// invisible there.
    ///
    /// The target is not committed. Call [`presented`](Self::presented) once
    /// the frame was actually submitted. A frame that is skipped does not
    /// consume a vblank.
    pub fn target(&mut self, wake: Instant, grid: Option<PresentationGrid>, lead: u32) -> Instant {
        let Some(grid) = grid else {
            self.pending_on_grid = false;
            return wake;
        };
        let predicted = grid.next_after(wake) + grid.period * lead;
        self.pending_on_grid = true;
        let Some(previous) = self.last_target else {
            return predicted;
        };
        if !self.last_on_grid {
            if wake.saturating_duration_since(previous) < ADOPT_AFTER_IDLE {
                self.pending_on_grid = false;
                return wake;
            }
            return predicted;
        }
        let stepped = previous + grid.period;
        if stepped > predicted + grid.period * MAX_LEAD_PERIODS {
            // Frames are presented faster than the grid (a non-FIFO mode, a
            // compositor that releases early). Hold the sample rather than
            // run further ahead, and never step backwards: motion sampled
            // out of order would visibly reverse.
            previous
        } else {
            stepped.max(predicted)
        }
    }

    /// Records that the frame sampled at `target` was submitted.
    pub fn presented(&mut self, target: Instant) {
        self.last_target = Some(target);
        self.last_on_grid = self.pending_on_grid;
    }

    /// The grid instant the last presented frame was sampled for, when it was
    /// on the grid.
    pub fn grid_target(&self) -> Option<Instant> {
        self.last_target.filter(|_| self.last_on_grid)
    }

    /// Forgets the presented history, for example after a surface change.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The presentation period observed in consecutive presentation timestamps
/// (nanoseconds, ascending), for a compositor that states no refresh.
///
/// The lower quartile of the most recent intervals up to 100 ms. Every
/// interval is a whole number of vblanks, so the short ones are the period
/// and the rest are frames the surface did not submit: an app that presents
/// a pair of frames a second, 46 ms apart, on a 144 Hz output has a median
/// of 46 ms. Longer gaps are idle time, not vblanks. Fewer than four
/// intervals is no evidence.
///
/// A virtual output whose timer jitters around its vblanks reports intervals
/// that are not whole multiples of the shortest one (8.0 ms, 4.2 ms, 8.0 ms
/// for a 6.1 ms period). Then the shortest interval is no vblank at all, and
/// the period is the lower quartile of consecutive pairs' means instead.
pub fn measured_period(timestamps_ns: &[u64]) -> Option<Duration> {
    const RECENT: usize = 17;
    const IDLE_NS: u64 = 100_000_000;
    let recent = &timestamps_ns[timestamps_ns.len().saturating_sub(RECENT)..];
    let interval = |a: u64, b: u64| Some(b.saturating_sub(a)).filter(|i| (1..=IDLE_NS).contains(i));
    let mut intervals: Vec<u64> = recent
        .windows(2)
        .filter_map(|pair| interval(pair[0], pair[1]))
        .collect();
    if intervals.len() < 4 {
        return None;
    }
    intervals.sort_unstable();
    let shortest = intervals[intervals.len() / 4];
    let whole = intervals.iter().all(|interval| {
        let ratio = *interval as f64 / shortest as f64;
        (ratio - ratio.round()).abs() < 0.05
    });
    if whole {
        return Some(Duration::from_nanos(shortest));
    }
    let mut pairs: Vec<u64> = recent
        .windows(3)
        .filter_map(|triple| {
            Some((interval(triple[0], triple[1])? + interval(triple[1], triple[2])?) / 2)
        })
        .collect();
    if pairs.len() < 4 {
        return Some(Duration::from_nanos(shortest));
    }
    pairs.sort_unstable();
    Some(Duration::from_nanos(pairs[pairs.len() / 4]))
}

fn nanos(value: u128) -> Duration {
    Duration::from_nanos(u64::try_from(value).unwrap_or(u64::MAX))
}
