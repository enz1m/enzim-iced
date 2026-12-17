use std::time::Instant;

/// Paces the frames that program updates alone ask a window for.
///
/// A frame that changes nothing commits nothing, so no frame callback paces
/// the next one. Updates arriving faster than the display refreshes would
/// otherwise rebuild and draw the window once per update. After such a frame,
/// the next update frame waits for the following vblank. Frames requested by
/// input or by anything else are never delayed and never start a delay.
#[derive(Debug, Default)]
pub(crate) struct UpdatePacing {
    pending_update_only: bool,
    drawing_update_only: bool,
    unchanged_until: Option<Instant>,
}

impl UpdatePacing {
    /// Records a full frame request with a cause other than a program update.
    pub fn other_requested(&mut self) {
        self.pending_update_only = false;
    }

    /// Records a full frame request owed to a program update and returns the
    /// vblank the frame must wait for, if any.
    pub fn update_requested(&mut self, frame_pending: bool, now: Instant) -> Option<Instant> {
        if !frame_pending {
            self.pending_update_only = true;
        }

        self.unchanged_until.filter(|until| now < *until)
    }

    /// Records the start of a frame; `full` is false for a content-only frame.
    pub fn begin_frame(&mut self, full: bool) {
        self.drawing_update_only = std::mem::take(&mut self.pending_update_only) && full;
    }

    /// Records whether the frame changed anything on screen.
    pub fn presented(&mut self, unchanged: bool, next_vblank: impl FnOnce() -> Instant) {
        self.unchanged_until = (unchanged && self.drawing_update_only).then(next_vblank);
    }
}
