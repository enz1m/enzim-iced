// Modified by enzUI contributors. See FORK.md.
//! Draw and edit text.
use crate::core::text::editor::{
    self, Action, Cursor, Direction, Edit, EditDelta, EditItem, EditKind, Motion, Position,
    ReplaceBatch, ScrollMetrics, Selection,
};
use crate::core::text::highlighter;
use crate::core::text::parser::{LineEdit, Parser};
use crate::core::text::{Alignment, LineHeight, Wrapping};
use crate::core::{Color, Font, Pixels, Point, Rectangle, Size, Vector};
use crate::text;

use cosmic_text::Edit as _;

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::sync::{self, Arc, RwLock};

pub mod snapshot;

pub mod instrument {
    //! Counters for the viewport-bounded work an [`Editor`](super::Editor)
    //! performs (enzUI-ICED #1803/#1809).
    //!
    //! A selection that grows offscreen, or a pointer/scroll action in a
    //! multi-MiB document, must not grow the work per action. That is a
    //! *counter* claim before it is a wall-clock one: these counters expose
    //! both iced's visible work and cosmic-text's dirty discovery/shaping, so
    //! a fast machine cannot hide a whole-buffer scan.
    use std::cell::Cell;

    thread_local! {
        static LOGICAL_LINES_VISITED: Cell<u64> = const { Cell::new(0) };
        static VISUAL_ROWS_SHAPED: Cell<u64> = const { Cell::new(0) };
        static SELECTION_QUADS: Cell<u64> = const { Cell::new(0) };
        static BYTES_COPIED: Cell<u64> = const { Cell::new(0) };
        static SCROLL_INDEX_UPDATES: Cell<u64> = const { Cell::new(0) };
        static DELTA_ITEMS_RETURNED: Cell<u64> = const { Cell::new(0) };
        static DELTA_BYTES_RETURNED: Cell<u64> = const { Cell::new(0) };
        static HIGHLIGHT_LINES_VISITED: Cell<u64> = const { Cell::new(0) };
        static RESET_ARM_TAKEN: Cell<u64> = const { Cell::new(0) };
        static PENDING_EDITS_CAPACITY: Cell<usize> = const { Cell::new(0) };
        static ALIGNMENT_LINES_VISITED: Cell<u64> = const { Cell::new(0) };
    }

    /// A snapshot of the editor instrumentation counters.
    ///
    /// The counters are per-thread: an editor does its work on the thread that
    /// drives it, so a caller measuring one editor is never charged for another
    /// thread's frames.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Counters {
        /// Logical lines whose geometry was walked (selection painting and
        /// scroll-index refinement).
        pub logical_lines_visited: u64,
        /// Visual (wrapped) rows whose laid-out extent was read.
        pub visual_rows_shaped: u64,
        /// Selection rectangles handed to the renderer.
        pub selection_quads: u64,
        /// Bytes of selected text materialized for the clipboard.
        pub bytes_copied: u64,
        /// Sparse scroll-index corrections written (an estimate refined into a
        /// measured height, or a measured line re-measured to a new height).
        /// A fresh index seeds nothing, so this stays O(visible rows) per frame.
        pub scroll_index_updates: u64,
        /// Items of edit delta handed back by
        /// [`perform`](crate::core::text::Editor::perform).
        pub delta_items_returned: u64,
        /// Bytes of edit text copied out of the editor and handed back by
        /// [`perform`](crate::core::text::Editor::perform).
        ///
        /// This is the number enzUI-ICED #1805 exists for: a one-character edit
        /// of a 40 MiB document must move a handful of bytes, and a caret
        /// motion, drag or scroll must move none.
        pub delta_bytes_returned: u64,
        /// Calls into cosmic-text's shaping entry points.
        pub cosmic_shape_calls: u64,
        /// Conservative whole-buffer dirty-discovery passes.
        pub cosmic_dirty_scan_calls: u64,
        /// Logical lines inspected by cosmic-text dirty discovery.
        pub cosmic_dirty_lines_inspected: u64,
        /// Existing layouts invalidated by buffer-wide style/metric changes.
        pub cosmic_layouts_invalidated: u64,
        /// Logical lines whose shape or layout cache was rebuilt.
        pub cosmic_lines_shaped: u64,
        /// Visible-window shaping passes cosmic-text did not skip.
        ///
        /// A frame that changed nothing must announce nothing, so this is the
        /// counter that separates "the editor told the buffer it was dirty"
        /// from "the buffer had nothing to do" (enzUI-ICED #1802).
        pub cosmic_visible_shape_passes: u64,
        /// Logical lines inspected while installing or releasing a per-line
        /// alignment.
        ///
        /// An editor that never took an alignment must record zero here for
        /// every layout, and releasing one must cost a single pass.
        pub alignment_lines_visited: u64,
        /// Logical lines handed to the highlighter and re-attributed by
        /// [`highlight`](crate::core::text::Editor::highlight).
        ///
        /// A cursor jump must bound this by the visible window instead of the
        /// document, and a steady frame that scrolled nothing must record zero
        /// (enzUI-ICED #1802).
        pub highlight_lines_visited: u64,
        /// Times the update arm delivered a queued whole-document reset by
        /// calling `change_line(0)` on the highlighter after seeing
        /// `pending_full_reset == true` (enzUI-ICED #2802).
        ///
        /// This is the sole observable that discriminates the arm-ordering
        /// state machine: without the reset-first arm a subsequent edit's
        /// descriptors would silently displace the queued reset and this
        /// counter would stay at zero across the buggy sequence.
        pub reset_arm_taken: u64,
    }

    impl Counters {
        /// Returns the work recorded since `earlier`.
        pub fn since(self, earlier: Self) -> Self {
            Self {
                logical_lines_visited: self
                    .logical_lines_visited
                    .saturating_sub(earlier.logical_lines_visited),
                visual_rows_shaped: self
                    .visual_rows_shaped
                    .saturating_sub(earlier.visual_rows_shaped),
                selection_quads: self.selection_quads.saturating_sub(earlier.selection_quads),
                bytes_copied: self.bytes_copied.saturating_sub(earlier.bytes_copied),
                scroll_index_updates: self
                    .scroll_index_updates
                    .saturating_sub(earlier.scroll_index_updates),
                delta_items_returned: self
                    .delta_items_returned
                    .saturating_sub(earlier.delta_items_returned),
                delta_bytes_returned: self
                    .delta_bytes_returned
                    .saturating_sub(earlier.delta_bytes_returned),
                cosmic_shape_calls: self
                    .cosmic_shape_calls
                    .saturating_sub(earlier.cosmic_shape_calls),
                cosmic_dirty_scan_calls: self
                    .cosmic_dirty_scan_calls
                    .saturating_sub(earlier.cosmic_dirty_scan_calls),
                cosmic_dirty_lines_inspected: self
                    .cosmic_dirty_lines_inspected
                    .saturating_sub(earlier.cosmic_dirty_lines_inspected),
                cosmic_layouts_invalidated: self
                    .cosmic_layouts_invalidated
                    .saturating_sub(earlier.cosmic_layouts_invalidated),
                cosmic_lines_shaped: self
                    .cosmic_lines_shaped
                    .saturating_sub(earlier.cosmic_lines_shaped),
                cosmic_visible_shape_passes: self
                    .cosmic_visible_shape_passes
                    .saturating_sub(earlier.cosmic_visible_shape_passes),
                alignment_lines_visited: self
                    .alignment_lines_visited
                    .saturating_sub(earlier.alignment_lines_visited),
                highlight_lines_visited: self
                    .highlight_lines_visited
                    .saturating_sub(earlier.highlight_lines_visited),
                reset_arm_taken: self.reset_arm_taken.saturating_sub(earlier.reset_arm_taken),
            }
        }
    }

    /// Reads the current counters of the calling thread.
    pub fn counters() -> Counters {
        let cosmic = cosmic_text::instrument::counters();

        Counters {
            logical_lines_visited: LOGICAL_LINES_VISITED.get(),
            visual_rows_shaped: VISUAL_ROWS_SHAPED.get(),
            selection_quads: SELECTION_QUADS.get(),
            bytes_copied: BYTES_COPIED.get(),
            scroll_index_updates: SCROLL_INDEX_UPDATES.get(),
            delta_items_returned: DELTA_ITEMS_RETURNED.get(),
            delta_bytes_returned: DELTA_BYTES_RETURNED.get(),
            cosmic_shape_calls: cosmic.shape_calls,
            cosmic_dirty_scan_calls: cosmic.dirty_scan_calls,
            cosmic_dirty_lines_inspected: cosmic.dirty_lines_inspected,
            cosmic_layouts_invalidated: cosmic.layouts_invalidated,
            cosmic_lines_shaped: cosmic.lines_shaped,
            cosmic_visible_shape_passes: cosmic.visible_shape_passes,
            alignment_lines_visited: ALIGNMENT_LINES_VISITED.get(),
            highlight_lines_visited: HIGHLIGHT_LINES_VISITED.get(),
            reset_arm_taken: RESET_ARM_TAKEN.get(),
        }
    }

    /// Resets every counter of the calling thread to zero.
    pub fn reset() {
        LOGICAL_LINES_VISITED.set(0);
        VISUAL_ROWS_SHAPED.set(0);
        SELECTION_QUADS.set(0);
        BYTES_COPIED.set(0);
        SCROLL_INDEX_UPDATES.set(0);
        DELTA_ITEMS_RETURNED.set(0);
        DELTA_BYTES_RETURNED.set(0);
        HIGHLIGHT_LINES_VISITED.set(0);
        RESET_ARM_TAKEN.set(0);
        ALIGNMENT_LINES_VISITED.set(0);
        cosmic_text::instrument::reset();
    }

    fn add(counter: &'static std::thread::LocalKey<Cell<u64>>, amount: usize) {
        counter.set(counter.get().saturating_add(amount as u64));
    }

    pub(super) fn logical_lines_visited(amount: usize) {
        add(&LOGICAL_LINES_VISITED, amount);
    }

    pub(super) fn visual_rows_shaped(amount: usize) {
        add(&VISUAL_ROWS_SHAPED, amount);
    }

    pub(super) fn selection_quads(amount: usize) {
        add(&SELECTION_QUADS, amount);
    }

    pub(super) fn bytes_copied(amount: usize) {
        add(&BYTES_COPIED, amount);
    }

    pub(super) fn scroll_index_updates(amount: usize) {
        add(&SCROLL_INDEX_UPDATES, amount);
    }

    pub(super) fn delta_returned(items: usize, bytes: usize) {
        add(&DELTA_ITEMS_RETURNED, items);
        add(&DELTA_BYTES_RETURNED, bytes);
    }

    pub(super) fn highlight_lines_visited(amount: usize) {
        add(&HIGHLIGHT_LINES_VISITED, amount);
    }

    /// Records one call to the reset arm in the update dispatch
    /// (enzUI-ICED #2802).
    pub(super) fn reset_arm_taken() {
        RESET_ARM_TAKEN.with(|c| c.set(c.get() + 1));
    }

    /// Records the current allocated capacity of the graphics editor's
    /// ephemeral `pending_edits` queue after any operation that may change
    /// it (perform push / preflight fallback / update drain / reset arm)
    /// (enzUI-ICED #2802).
    pub(super) fn set_pending_edits_capacity(capacity: usize) {
        PENDING_EDITS_CAPACITY.with(|c| c.set(capacity));
    }

    /// Returns the last recorded allocated capacity of the graphics
    /// editor's ephemeral `pending_edits` queue on this thread
    /// (enzUI-ICED #2802).
    ///
    /// This is a *snapshot*, not a monotonic counter. It is intended for
    /// asserting the bounded-allocation invariant
    /// (`capacity <= MAX_PENDING_EDITS`, and `capacity == 0` after a
    /// preflight-overflow or a whole-document reset) from downstream
    /// tests. It is not part of `Counters` because `Counters::since`
    /// subtracts field pairs and "capacity now minus capacity then"
    /// is not a meaningful delta.
    #[doc(hidden)]
    pub fn pending_edits_capacity() -> usize {
        PENDING_EDITS_CAPACITY.with(std::cell::Cell::get)
    }

    pub(super) fn alignment_lines_visited(amount: usize) {
        add(&ALIGNMENT_LINES_VISITED, amount);
    }
}

/// A multi-line text editor.
#[derive(Debug, PartialEq)]
pub struct Editor(Option<Arc<Internal>>);

struct Internal {
    identity: Arc<()>,
    revision: Arc<()>,
    /// Whether anything changed since an update last settled the layout.
    unsettled: bool,
    editor: cosmic_text::Editor<'static>,
    selection: RwLock<Option<Selection>>,
    history: History,
    font: Font,
    bounds: Size,
    /// The whole-editor alignment the widget last asked for (upstream), and
    /// how many lines had it applied.
    alignment: Alignment,
    aligned_lines: usize,
    topmost_line_changed: Option<usize>,
    /// Ordered line-level descriptors of every edit made since the last
    /// update consumed the queue.
    ///
    /// This is a per-frame ephemeral event batch, not a duplicate
    /// history stream: the cosmic-text buffer inside `editor` remains the
    /// sole edit-history owner; this queue is bridge state between
    /// `perform` (app-called) and `update` (widget-called with the
    /// highlighter in hand). Bounded by `MAX_PENDING_EDITS`
    /// (enzUI-ICED #2802).
    pending_edits: Vec<LineEdit>,
    /// Set when the descriptor stream became untrustable (a font or
    /// `FontSystem` version reset, or `MAX_PENDING_EDITS` overflow) and
    /// the next update must call `change_line(0)`. A separate flag is
    /// required because `topmost_line_changed = Some(0)` from an ordinary
    /// edit at line 0 is a partial invalidation whose descriptor must
    /// still be forwarded; a single-encoded sentinel could not distinguish
    /// the two, and a subsequent edit's assignment to
    /// `topmost_line_changed` would demote a queued reset to a partial
    /// position (enzUI-ICED #2802).
    pending_full_reset: bool,
    hint: bool,
    hint_factor: f32,
    version: text::Version,
    scroll_index: Option<ScrollIndex>,
    resolved_scroll_metrics: Option<ScrollMetrics>,
    line_alignment_installed: bool,
    /// The rectangles the text flows around, in logical pixels; applied to
    /// the buffer in physical pixels on `update`, where the hint factor is
    /// known.
    exclusions: Vec<editor::Exclusion>,
    /// Where each exclusion sat after the last update, in logical pixels.
    exclusion_bounds: Vec<Option<Rectangle>>,
    /// The contiguous logical-line range whose attributes the last
    /// [`highlight`](crate::core::text::Editor::highlight) call installed.
    ///
    /// Attributes live on the buffer lines, so a window that was already
    /// highlighted needs no work when it scrolls back into view. This record
    /// is what lets the seek seam below stay off the steady-state path: it is
    /// trimmed by the highlighter's own `current_line` invalidation, so an
    /// edit, theme change or settings change still re-attributes (#1802).
    highlighted: Option<Range<usize>>,
    /// The logical lines the last update showed, and how many lines have come
    /// into view since off-screen layouts were last released (enzICED #1).
    visible_lines: Range<usize>,
    exposed_lines: usize,
}

impl Editor {
    /// Creates a new empty [`Editor`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the buffer of the [`Editor`].
    pub fn buffer(&self) -> &cosmic_text::Buffer {
        buffer_from_editor(&self.internal().editor)
    }

    /// Creates a [`Weak`] reference to the [`Editor`].
    ///
    /// This is useful to avoid cloning the [`Editor`] when
    /// referential guarantees are unnecessary. For instance,
    /// when creating a rendering tree.
    pub fn downgrade(&self) -> Weak {
        let editor = self.internal();

        Weak {
            raw: Arc::downgrade(editor),
            bounds: editor.bounds,
        }
    }

    fn internal(&self) -> &Arc<Internal> {
        self.0
            .as_ref()
            .expect("Editor should always be initialized")
    }

    /// Whether an update with these settings would change nothing.
    fn is_settled(
        &self,
        bounds: Size,
        font: Font,
        size: Pixels,
        line_height: LineHeight,
        wrapping: Wrapping,
        alignment: Alignment,
        hint_factor: Option<f32>,
    ) -> bool {
        let internal = self.internal();
        let buffer = buffer_from_editor(&internal.editor);
        let hint_factor = text::hint_factor(size, hint_factor);
        let scale = hint_factor.unwrap_or(1.0);
        let metrics =
            cosmic_text::Metrics::new(size.0 * scale, line_height.to_absolute(size).0 * scale);

        !internal.unsettled
            && !internal.pending_full_reset
            && internal.pending_edits.is_empty()
            && internal.topmost_line_changed.is_none()
            && internal.exclusions.is_empty()
            && buffer.exclusions().is_empty()
            && bounds == internal.bounds
            && font == internal.font
            && hint_factor == internal.hint.then_some(internal.hint_factor)
            && buffer.metrics() == metrics
            && buffer.wrap() == text::to_wrap(wrapping)
            && (internal.line_alignment_installed
                || (alignment == internal.alignment
                    && (alignment == Alignment::Default
                        || buffer.lines.len() == internal.aligned_lines)))
            && text::font_system()
                .read()
                .is_ok_and(|fonts| fonts.version() == internal.version)
    }

    fn with_internal_mut<T>(&mut self, f: impl FnOnce(&mut Internal) -> T) -> T {
        self.with_geometry_mut(|internal| {
            internal.revision = Arc::new(());
            internal.unsettled = true;
            f(internal)
        })
        .expect("Editor cannot have multiple strong references")
    }

    fn with_geometry_mut<T>(&mut self, f: impl FnOnce(&mut Internal) -> T) -> Result<T, ()> {
        let editor = self.0.take().expect("Editor should always be initialized");

        let mut internal = match Arc::try_unwrap(editor) {
            Ok(internal) => internal,
            Err(shared) => {
                self.0 = Some(shared);
                return Err(());
            }
        };
        let cleared = match internal.selection.try_write() {
            Ok(mut selection) => {
                let _ = selection.take();
                true
            }
            Err(_) => false,
        };
        if !cleared {
            self.0 = Some(Arc::new(internal));
            return Err(());
        }

        internal.resolved_scroll_metrics = None;
        let result = f(&mut internal);

        self.0 = Some(Arc::new(internal));

        Ok(result)
    }
}

impl editor::Editor for Editor {
    fn with_text(text: &str) -> Self {
        let mut buffer = cosmic_text::Buffer::new_empty(cosmic_text::Metrics {
            font_size: 1.0,
            line_height: 1.0,
        });

        let font_system = text::font_system().write().expect("Write font system");

        buffer.set_text(
            text,
            &cosmic_text::Attrs::new(),
            cosmic_text::Shaping::Advanced,
            None,
        );

        // enzUI-ICED #1804: this buffer is private to `Internal`. Nothing in
        // this crate's public surface hands it out mutably -- `Editor::buffer`
        // returns `&Buffer`, `buffer_mut_from_editor` is private to this
        // module -- so every mutation of `lines` either goes through
        // cosmic-text's own APIs or is announced below with
        // `note_encapsulated_line_mutation`. That promise lets shaping stop
        // reading the whole document on every frame looking for a change it
        // will now be told about.
        buffer.set_lines_encapsulated(true);

        // No `shape_until_scroll` here (enzUI-ICED #1803). The buffer has no
        // size yet, so `height_opt` is `None` and cosmic-text would lay out
        // *every* line of the document -- at a 1.0 px placeholder font size that
        // the first `update` throws away. `set_text` still parses the lines and
        // their attributes; glyph layout waits for real bounds.

        Editor(Some(Arc::new(Internal {
            editor: cosmic_text::Editor::new(buffer),
            version: font_system.version(),
            scroll_index: None,
            ..Default::default()
        })))
    }

    fn is_empty(&self) -> bool {
        let buffer = self.buffer();

        buffer.lines.is_empty() || (buffer.lines.len() == 1 && buffer.lines[0].text().is_empty())
    }

    fn line(&self, index: usize) -> Option<editor::Line<'_>> {
        self.buffer().lines.get(index).map(|line| editor::Line {
            text: Cow::Borrowed(line.text()),
            ending: match line.ending() {
                cosmic_text::LineEnding::Lf => editor::LineEnding::Lf,
                cosmic_text::LineEnding::CrLf => editor::LineEnding::CrLf,
                cosmic_text::LineEnding::Cr => editor::LineEnding::Cr,
                cosmic_text::LineEnding::LfCr => editor::LineEnding::LfCr,
                cosmic_text::LineEnding::None => editor::LineEnding::None,
            },
        })
    }

    fn line_count(&self) -> usize {
        self.buffer().lines.len()
    }

    fn copy(&self) -> Option<String> {
        let selection = self.internal().editor.copy_selection();

        instrument::bytes_copied(selection.as_ref().map(String::len).unwrap_or(0));

        selection
    }

    fn selection_range(&self) -> Option<Range<editor::Position>> {
        self.internal()
            .editor
            .selection_bounds()
            .map(|(start, end)| {
                editor::Position {
                    line: start.line,
                    index: start.index,
                }..editor::Position {
                    line: end.line,
                    index: end.index,
                }
            })
    }

    fn selection(&self) -> editor::Selection {
        let internal = self.internal();

        if let Ok(Some(cursor)) = internal.selection.read().as_deref() {
            return cursor.clone();
        }

        let cursor = internal.editor.cursor();
        let buffer = buffer_from_editor(&internal.editor);
        let cursor = match internal.editor.selection_bounds() {
            Some((start, end)) => Selection::Range(selection_regions(
                buffer,
                start,
                end,
                viewport_height(internal.bounds, internal.hint_factor),
                internal.hint_factor,
            )),
            None => caret_point(buffer, cursor, internal.hint_factor)
                .map(Selection::Caret)
                .unwrap_or_else(|| Selection::Range(Vec::new())),
        };

        *internal.selection.write().expect("Write to cursor cache") = Some(cursor.clone());

        cursor
    }

    fn cursor(&self) -> Cursor {
        let editor = &self.internal().editor;

        let position = {
            let cursor = editor.cursor();

            Position {
                line: cursor.line,
                index: cursor.index,
            }
        };

        let selection = match editor.selection() {
            cosmic_text::Selection::None => None,
            cosmic_text::Selection::Normal(cursor)
            | cosmic_text::Selection::Line(cursor)
            | cosmic_text::Selection::Word(cursor) => Some(Position {
                line: cursor.line,
                index: cursor.index,
            }),
        };

        Cursor {
            position,
            selection,
        }
    }

    fn perform(&mut self, action: Action) -> Option<EditDelta> {
        let mut font_system = text::font_system().write().expect("Write font system");

        // Explicit scrolling preserves an off-screen selection without revealing its caret.
        let is_scroll = matches!(
            action,
            Action::Scroll { .. } | Action::ScrollTo { .. } | Action::ScrollToLine { .. }
        );

        // Any text edit can change a line's laid-out height *and* retire the
        // widest row (deleting the longest line). The sparse index tracks the
        // horizontal extent as a running maximum that never shrinks, so it is
        // reseeded from estimates after an edit -- O(1) now -- and the visible
        // rows re-measured below, rather than leaving a phantom width or a
        // stale per-line height behind. See enzUI-ICED #1803.
        let is_edit = matches!(action, Action::Edit(_));

        // A hit on a *fully visible* row cannot require reveal. The two far
        // edges need different insets because they are revealed by different
        // mechanisms, and using the caret nudge for both was wrong (#1809
        // review):
        //
        // * horizontally, `shape_until_cursor` nudges the scroll by at most
        //   `CURSOR_WIDTH` (it clamps to `0.0..=CURSOR_WIDTH`, so a caret at the
        //   left edge is never revealed leftwards) -- two pixels is exact;
        // * vertically, the reveal is a whole row: `update` sizes the buffer to
        //   the exact widget bounds, so the last shaped row is normally cut off
        //   by the viewport, and `Buffer::shape_until_cursor` scrolls that row
        //   fully into view (`total_height > height + scroll.vertical`). One
        //   full row is therefore the smallest honest inset: a hit at `y` sits
        //   in a row that ends at or before `y + row_height`, so the conserva-
        //   tive path keeps every partially visible row -- not just the last
        //   two pixels of it.
        //
        // The tallest visible row bounds caret reveal when spans override the base metrics.
        // Event coordinates use logical pixels rather than hinted buffer pixels.
        //
        // Everything outside this inset rectangle keeps cosmic-text's
        // conservative action + shape-until-cursor path (autoscroll included).
        const CURSOR_REVEAL_MARGIN: f32 = 2.0;
        let internal = self.internal();
        let bounds = internal.bounds;
        let row_reveal_margin = buffer_from_editor(&internal.editor)
            .layout_runs()
            .map(|run| run.line_height)
            .fold(0.0, f32::max)
            / internal.hint_factor;
        let prepared_pointer = match &action {
            // The prepared-layout fast path covers single clicks and drags;
            // a double or triple click selects a word or line through
            // cosmic-text's conservative path.
            Action::Click(position, crate::core::mouse::click::Kind::Single)
            | Action::Drag(position) => {
                row_reveal_margin.is_finite()
                    && row_reveal_margin > 0.0
                    && position.x >= 0.0
                    && position.y >= 0.0
                    && position.x + CURSOR_REVEAL_MARGIN <= bounds.width
                    && position.y + row_reveal_margin <= bounds.height
            }
            _ => false,
        };

        self.with_internal_mut(|internal| {
            let lines_before = buffer_from_editor(&internal.editor).lines.len();
            let editor = &mut internal.editor;

            // The exact change this action applied, once it is known. Undo and
            // redo replay a change they already own, so they fill this in
            // themselves; every other edit gets it from `finish_change` below.
            let mut applied: Option<cosmic_text::Change> = None;
            let cursor_before = EditorState::capture(editor);

            match action {
                // Motion events
                Action::Move(motion) => {
                    if let Some((start, end)) = editor.selection_bounds() {
                        editor.set_selection(cosmic_text::Selection::None);

                        match motion {
                            // These motions are performed as-is even when a selection
                            // is present
                            Motion::Home
                            | Motion::End
                            | Motion::DocumentStart
                            | Motion::DocumentEnd => {
                                editor.action(
                                    font_system.raw(),
                                    cosmic_text::Action::Motion(to_motion(motion)),
                                );
                            }
                            // Other motions simply move the cursor to one end of the selection
                            _ => editor.set_cursor(match motion.direction() {
                                Direction::Left => start,
                                Direction::Right => end,
                            }),
                        }
                    } else {
                        editor.action(
                            font_system.raw(),
                            cosmic_text::Action::Motion(to_motion(motion)),
                        );
                    }

                    let cursor = cosmic_text::Cursor {
                        affinity: cosmic_text::Affinity::Before,
                        ..editor.cursor()
                    };

                    editor.set_cursor(cursor);
                }

                // Selection events
                Action::Select(motion) => {
                    let cursor = editor.cursor();

                    if editor.selection_bounds().is_none() {
                        editor.set_selection(cosmic_text::Selection::Normal(cursor));
                    }

                    editor.action(
                        font_system.raw(),
                        cosmic_text::Action::Motion(to_motion(motion)),
                    );

                    // Deselect if selection matches cursor position
                    if let Some((start, end)) = editor.selection_bounds()
                        && start.line == end.line
                        && start.index == end.index
                    {
                        editor.set_selection(cosmic_text::Selection::None);
                    }
                }
                Action::SelectWord => {
                    let cursor = editor.cursor();

                    editor.set_selection(cosmic_text::Selection::Word(cursor));
                }
                Action::SelectLine => {
                    let cursor = editor.cursor();

                    editor.set_selection(cosmic_text::Selection::Line(cursor));
                }
                Action::SelectAll => {
                    let buffer = buffer_from_editor(editor);

                    if buffer.lines.len() > 1
                        || buffer
                            .lines
                            .first()
                            .is_some_and(|line| !line.text().is_empty())
                    {
                        let cursor = editor.cursor();

                        editor.set_selection(cosmic_text::Selection::Normal(cosmic_text::Cursor {
                            line: 0,
                            index: 0,
                            ..cursor
                        }));

                        editor.action(
                            font_system.raw(),
                            cosmic_text::Action::Motion(cosmic_text::Motion::BufferEnd),
                        );
                    }
                }

                // Editing events
                Action::Edit(edit) => {
                    let topmost_line_before_edit = editor
                        .selection_bounds()
                        .map(|(start, _)| start)
                        .unwrap_or_else(|| editor.cursor())
                        .line;

                    if !matches!(edit, Edit::Undo | Edit::Redo) {
                        editor.start_change();
                    }

                    match edit {
                        Edit::Insert(c) => {
                            editor.action(font_system.raw(), cosmic_text::Action::Insert(c));
                        }
                        Edit::Paste(text) => {
                            editor.insert_string(&text, None);
                        }
                        Edit::Indent => {
                            editor.action(font_system.raw(), cosmic_text::Action::Indent);
                        }
                        Edit::Unindent => {
                            editor.action(font_system.raw(), cosmic_text::Action::Unindent);
                        }
                        Edit::Enter => {
                            editor.action(font_system.raw(), cosmic_text::Action::Enter);
                        }
                        Edit::Backspace => {
                            editor.action(font_system.raw(), cosmic_text::Action::Backspace);
                        }
                        Edit::Delete => {
                            editor.action(font_system.raw(), cosmic_text::Action::Delete);
                        }
                        // Upstream: select to the PreviousWord boundary, then backspace.
                        Edit::BackspaceWord => {
                            if editor.selection() == cosmic_text::Selection::None {
                                editor
                                    .set_selection(cosmic_text::Selection::Normal(editor.cursor()));

                                editor.action(
                                    font_system.raw(),
                                    cosmic_text::Action::Motion(cosmic_text::Motion::PreviousWord),
                                );
                            }

                            editor.action(font_system.raw(), cosmic_text::Action::Backspace);
                        }
                        // Upstream: select to the Home boundary, then backspace.
                        Edit::BackspaceLine => {
                            if editor.selection() == cosmic_text::Selection::None {
                                editor
                                    .set_selection(cosmic_text::Selection::Normal(editor.cursor()));

                                editor.action(
                                    font_system.raw(),
                                    cosmic_text::Action::Motion(cosmic_text::Motion::Home),
                                );
                            }

                            editor.action(font_system.raw(), cosmic_text::Action::Backspace);
                        }
                        // Upstream: select to the NextWord boundary, then delete.
                        Edit::DeleteWord => {
                            if editor.selection() == cosmic_text::Selection::None {
                                editor
                                    .set_selection(cosmic_text::Selection::Normal(editor.cursor()));

                                editor.action(
                                    font_system.raw(),
                                    cosmic_text::Action::Motion(cosmic_text::Motion::NextWord),
                                );
                            }

                            editor.action(font_system.raw(), cosmic_text::Action::Delete);
                        }
                        // Upstream: select to the End boundary, then delete.
                        Edit::DeleteLine => {
                            if editor.selection() == cosmic_text::Selection::None {
                                editor
                                    .set_selection(cosmic_text::Selection::Normal(editor.cursor()));

                                editor.action(
                                    font_system.raw(),
                                    cosmic_text::Action::Motion(cosmic_text::Motion::End),
                                );
                            }

                            editor.action(font_system.raw(), cosmic_text::Action::Delete);
                        }
                        Edit::Replace(batch) => {
                            if valid_replace_batch(editor, &batch) {
                                apply_replace_batch(editor, &batch);
                            }
                        }
                        Edit::Undo => {
                            if let Some(entry) = internal.history.undo().cloned() {
                                let mut change = entry.change;
                                change.reverse();

                                // The delta is the *reversed* change, i.e. what
                                // was actually applied to the buffer -- and
                                // only if `apply_change` accepted it.
                                if editor.apply_change(&change) {
                                    entry.before.restore(editor);
                                    clamp_cursors(editor);
                                    applied = Some(change);
                                }
                            }
                        }
                        Edit::Redo => {
                            if let Some(entry) = internal.history.redo().cloned() {
                                let change = entry.change;

                                if editor.apply_change(&change) {
                                    entry.after.restore(editor);
                                    clamp_cursors(editor);
                                    applied = Some(change);
                                }
                            }
                        }
                    }

                    let cursor = editor.cursor();
                    let selection_start = editor
                        .selection_bounds()
                        .map(|(start, _)| start)
                        .unwrap_or(cursor);

                    internal.topmost_line_changed =
                        Some(selection_start.line.min(topmost_line_before_edit));
                }

                // Mouse events
                Action::Click(position, kind) => {
                    let scroll = buffer_from_editor(editor).scroll();

                    let x = ((position.x + scroll.horizontal) * internal.hint_factor) as i32;
                    let y = (position.y * internal.hint_factor) as i32;

                    // Upstream: double and triple clicks are cosmic-text's own
                    // word and line selection.
                    let action = match kind {
                        crate::core::mouse::click::Kind::Single => {
                            cosmic_text::Action::Click { x, y }
                        }
                        crate::core::mouse::click::Kind::Double => {
                            cosmic_text::Action::DoubleClick { x, y }
                        }
                        crate::core::mouse::click::Kind::Triple => {
                            cosmic_text::Action::TripleClick { x, y }
                        }
                    };

                    if prepared_pointer {
                        editor.action_with_prepared_layout(font_system.raw(), action);
                    } else {
                        editor.action(font_system.raw(), action);
                    };
                }
                Action::Drag(position) => {
                    let scroll = buffer_from_editor(editor).scroll();

                    // enzUI-ICED #1802 — held-edge autoscroll continuation.
                    //
                    // The widget's `RedrawRequested` re-arm keeps performing
                    // this Drag every frame while the pointer sits past the
                    // editor's inner top/bottom, but a Drag whose `y` is beyond
                    // the laid-out viewport hit-clamps to the last VISIBLE row:
                    // `shape_until_cursor` then reveals nothing and the viewport
                    // never advances (the stationary-edge stall proven for
                    // #1802). Detect the overshoot here — the lowest shared
                    // owner of the buffer scroll — and perform a BOUNDED explicit
                    // scroll toward the pointer, then hit the row the scroll just
                    // revealed at the edge so the selection cursor follows.
                    // cosmic-text's `shape_until_scroll` clamps scroll at
                    // document top/bottom, so this stops exactly at BOF/EOF. An
                    // in-bounds drag never overshoots, so it keeps the exact
                    // prepared-hit late-latch fast path unchanged.
                    let mut hit_y = position.y;
                    if row_reveal_margin.is_finite() && row_reveal_margin > 0.0 {
                        let overshoot_below = position.y - bounds.height;
                        let (overshoot, dir) = if overshoot_below > 0.0 {
                            (overshoot_below, 1.0_f32)
                        } else if position.y < 0.0 {
                            (-position.y, -1.0_f32)
                        } else {
                            (0.0, 0.0_f32)
                        };
                        if overshoot > 0.0 {
                            // One line at the edge, more the deeper the pointer
                            // sits past it, capped so a pointer parked far
                            // outside cannot jump the viewport unboundedly.
                            const MAX_AUTOSCROLL_LINES: f32 = 4.0;
                            let lines = (1.0 + (overshoot / row_reveal_margin).floor())
                                .min(MAX_AUTOSCROLL_LINES);
                            let cosmic_line_h = buffer_from_editor(editor).metrics().line_height;
                            editor.action(
                                font_system.raw(),
                                cosmic_text::Action::Scroll {
                                    pixels: dir * lines * cosmic_line_h,
                                },
                            );
                            // Clamp the hit into the viewport so the cursor lands
                            // on the freshly revealed edge row, extending the
                            // selection there rather than re-clamping to the old
                            // last-visible line.
                            hit_y = if dir > 0.0 {
                                (bounds.height - row_reveal_margin * 0.5).max(0.0)
                            } else {
                                row_reveal_margin * 0.5
                            };
                        }
                    }

                    let action = cosmic_text::Action::Drag {
                        x: ((position.x + scroll.horizontal) * internal.hint_factor) as i32,
                        y: (hit_y * internal.hint_factor) as i32,
                    };

                    if prepared_pointer {
                        editor.action_with_prepared_layout(font_system.raw(), action);
                    } else {
                        editor.action(font_system.raw(), action);
                    };

                    // Deselect if selection matches cursor position
                    if let Some((start, end)) = editor.selection_bounds()
                        && start.line == end.line
                        && start.index == end.index
                    {
                        editor.set_selection(cosmic_text::Selection::None);
                    }
                }
                Action::Scroll { lines } => {
                    editor.action(
                        font_system.raw(),
                        cosmic_text::Action::Scroll {
                            pixels: lines as f32 * buffer_from_editor(editor).metrics().line_height,
                        },
                    );
                }
                Action::ScrollToLine { line, offset } => {
                    // Resolve pending caret motion before installing an explicit viewport anchor.
                    editor.shape_as_needed(font_system.raw(), false);
                    let hint_factor = internal.hint_factor;
                    let buffer = buffer_mut_from_editor(editor);
                    if buffer.lines.is_empty() {
                        return None;
                    }
                    let line = line.min(buffer.lines.len().saturating_sub(1));
                    buffer.set_scroll(cosmic_text::Scroll {
                        line,
                        vertical: 0.0,
                        horizontal: 0.0,
                    });
                    buffer.shape_until_scroll(font_system.raw(), false);
                    let window = viewport_height(internal.bounds, hint_factor);
                    refine_scroll_index(&mut internal.scroll_index, buffer, window);
                    let content_width = scroll_index(&mut internal.scroll_index, buffer).width;
                    let horizontal = finite_nonnegative(offset.x * hint_factor)
                        .min((content_width - internal.bounds.width * hint_factor).max(0.0));
                    let row_height = buffer.metrics().line_height;
                    let height = buffer.lines[line]
                        .layout_opt()
                        .as_ref()
                        .map(|rows| {
                            rows.iter()
                                .map(|row| row.line_height(row_height))
                                .sum::<f32>()
                        })
                        .unwrap_or(row_height);
                    let vertical =
                        finite_nonnegative(offset.y * hint_factor).min((height - 0.5).max(0.0));
                    buffer.set_scroll(cosmic_text::Scroll {
                        line,
                        vertical,
                        horizontal,
                    });
                    buffer.shape_until_scroll(font_system.raw(), false);
                }
                Action::ScrollTo { offset } => {
                    let hint_factor = internal.hint_factor;
                    let viewport = internal.bounds * hint_factor;
                    let window = viewport_height(internal.bounds, hint_factor);
                    let index =
                        scroll_index(&mut internal.scroll_index, buffer_from_editor(&*editor));
                    let x = finite_nonnegative(offset.x * hint_factor)
                        .min((index.width - viewport.width).max(0.0));
                    let requested_y = finite_nonnegative(offset.y * hint_factor);
                    let max_y = (index.content_height() - viewport.height).max(0.0);

                    // End anchoring (enzUI-ICED #1803): a scrollbar dragged to
                    // the bottom asks for the maximum offset the *last* metrics
                    // reported. As the tail's one-row estimates refine into
                    // wrapped multi-row heights the content grows, so a literal
                    // absolute offset would now land short of EOF. Detect a
                    // request at (or past) the current maximum and re-pin it to
                    // the recomputed maximum on every pass; an ordinary
                    // in-document offset stays exactly where it was asked.
                    let anchor_end = requested_y >= max_y - 0.5;

                    // Bounded refine passes, not a whole-document layout: each
                    // pass lands on the line the current (partly estimated)
                    // geometry maps the target to, shapes that window and
                    // refines it, so the next pass re-solves against exact
                    // heights. An ordinary offset converges in two passes; an
                    // end anchor chases the maximum as the tail's one-row
                    // estimates refine into wrapped multi-row heights, and the
                    // loop stops as soon as a pass changes nothing -- capped so
                    // a pathological fixture can never make it unbounded.
                    let mut settled = None;

                    for _ in 0..6 {
                        let index =
                            scroll_index(&mut internal.scroll_index, buffer_from_editor(&*editor));
                        let target_y = if anchor_end {
                            (index.content_height() - viewport.height).max(0.0)
                        } else {
                            requested_y.min((index.content_height() - viewport.height).max(0.0))
                        };
                        let (line, vertical) = index.line_at(target_y);

                        // Converged: this pass would re-apply the same scroll,
                        // so the geometry has stopped moving under us.
                        if settled == Some((line, (vertical * 64.0) as i64)) {
                            break;
                        }
                        settled = Some((line, (vertical * 64.0) as i64));

                        let buffer = buffer_mut_from_editor(editor);

                        buffer.set_scroll(cosmic_text::Scroll {
                            line,
                            vertical,
                            horizontal: x,
                        });
                        buffer.shape_until_scroll(font_system.raw(), false);

                        refine_scroll_index(
                            &mut internal.scroll_index,
                            buffer_from_editor(&*editor),
                            window,
                        );
                    }
                }
            }

            // Exposing the change the backend already computed is the whole of
            // enzUI-ICED #1805: the alternative for a caller that mirrors the
            // document is flattening the editor after every keystroke, which is
            // O(document) per character.
            let mut delta = applied.as_ref().and_then(to_delta);

            if let Some(change) = editor.finish_change()
                && !change.items.is_empty()
            {
                delta = to_delta(&change);
                internal.history.push(HistoryEntry {
                    change,
                    before: cursor_before,
                    after: EditorState::capture(editor),
                });
            }

            if let Some(delta) = &delta {
                instrument::delta_returned(delta.items().len(), delta.bytes());
                // Line-level forwarding (enzUI-ICED #2802). A queued
                // whole-document reset already invalidates everything from
                // line 0; further descriptor pushes are dropped by the
                // reset arm at update time. Skipping the push here keeps
                // `pending_edits.is_empty()` while the reset is queued and
                // avoids re-tripping the overflow cap on every subsequent
                // burst.
                if !internal.pending_full_reset {
                    // Preflight overflow check (enzUI-ICED #2802): decide
                    // whether this delta would push us past the cap BEFORE
                    // materializing any descriptors. Reactive checks
                    // (`push_line_edits` then compare `len`) let one huge
                    // multi-line `Action` — e.g. `SelectAll` + `Indent`,
                    // which emits one `EditItem` per selected line and
                    // therefore one delta of arbitrary size — allocate the
                    // full descriptor list before the cap trips.
                    // `checked_add` folds arithmetic overflow into the
                    // exceed branch, so a saturated `usize` still resets
                    // rather than wrapping. On overflow we
                    // **replace** the queue with a fresh `Vec::new()`
                    // instead of `clear()`ing it, because `Vec::clear`
                    // retains the backing allocation; the whole point of
                    // the fallback is to shed the allocation, not to keep
                    // it around empty.
                    let incoming = delta.items().len();
                    let would_exceed = internal
                        .pending_edits
                        .len()
                        .checked_add(incoming)
                        .is_none_or(|sum| sum > MAX_PENDING_EDITS);
                    if would_exceed {
                        internal.pending_full_reset = true;
                        internal.pending_edits = Vec::new();
                    } else {
                        push_line_edits(delta, &mut internal.pending_edits);
                    }
                }
                instrument::set_pending_edits_capacity(internal.pending_edits.capacity());
            }

            if is_scroll {
                editor.shape_as_needed(font_system.raw(), false);
                pin_wrapped_scroll(editor);
            } else if !prepared_pointer {
                // An in-bounds prepared hit returned a cursor from the visible
                // layout itself. Running `shape_until_cursor` here used to call
                // cosmic shaping twice more while revealing nothing. Keep this
                // path for edits, keyboard motion, edge clicks and out-of-bounds
                // drags, all of which can need cursor reveal or autoscroll.
                shape_until_cursor(editor, &mut font_system.raw);
            }

            // An edit moves absolute offsets (added/removed lines) or changes a
            // line's height/width; either way the sparse index is reseeded from
            // estimates (O(1)) and the visible rows re-measured below, so a
            // deleted long line cannot leave a phantom extent behind.
            if is_edit || buffer_from_editor(&internal.editor).lines.len() != lines_before {
                internal.scroll_index = None;
            }

            if !prepared_pointer {
                let window = viewport_height(internal.bounds, internal.hint_factor);

                refine_scroll_index(
                    &mut internal.scroll_index,
                    buffer_from_editor(&internal.editor),
                    window,
                );
            }

            delta
        })
    }

    fn move_to(&mut self, cursor: Cursor) {
        self.with_internal_mut(|internal| {
            // TODO: Expose `Affinity`
            internal.editor.set_cursor(cosmic_text::Cursor {
                line: cursor.position.line,
                index: cursor.position.index,
                affinity: cosmic_text::Affinity::Before,
            });

            if let Some(selection) = cursor.selection {
                internal
                    .editor
                    .set_selection(cosmic_text::Selection::Normal(cosmic_text::Cursor {
                        line: selection.line,
                        index: selection.index,
                        affinity: cosmic_text::Affinity::Before,
                    }));
            }
        });
    }

    fn bounds(&self) -> Size {
        self.internal().bounds
    }

    fn presentation_identity(&self) -> Option<Arc<()>> {
        Some(self.internal().identity.clone())
    }

    fn scroll_metrics(&mut self) -> ScrollMetrics {
        if let Some(metrics) = self.internal().resolved_scroll_metrics {
            return metrics;
        }
        // Resolving only refines caches that an update refines again.
        let unsettled = self.internal().unsettled;
        self.with_internal_mut(|internal| {
            internal.unsettled = unsettled;
            let hint_factor = internal.hint_factor;
            let viewport = internal.bounds;
            let window = viewport_height(viewport, hint_factor);

            // Reading the scrollbar geometry is not a reason to lay out the
            // document (enzUI-ICED #1803): refine the index over the rows the
            // viewport already shaped, and report estimates for the rest.
            refine_scroll_index(
                &mut internal.scroll_index,
                buffer_from_editor(&internal.editor),
                window,
            );

            let scroll = buffer_from_editor(&internal.editor).scroll();
            let index = internal
                .scroll_index
                .as_ref()
                .expect("scroll index was refined above");

            let first_line_top = index.offset_of(scroll.line);

            let metrics = ScrollMetrics {
                viewport,
                content: Size::new(index.width, index.content_height()) * (1.0 / hint_factor),
                offset: Vector::new(
                    scroll.horizontal / hint_factor,
                    (first_line_top + scroll.vertical) / hint_factor,
                ),
                // enzUI-ICED #1804: the first visible logical line and where it
                // starts, so a gutter beside the editor can render the visible
                // rows instead of the whole document. Both come from the same
                // scroll index the offset above is derived from, so they cannot
                // disagree with it.
                first_line: scroll.line,
                first_line_top: first_line_top / hint_factor,
            };
            internal.resolved_scroll_metrics = Some(metrics);
            metrics
        })
    }

    fn cached_scroll_metrics(&self) -> Option<ScrollMetrics> {
        self.internal().resolved_scroll_metrics
    }

    fn line_number_rows(
        &self,
        height: f32,
    ) -> Result<
        Vec<crate::core::text::editor::gutter::Row>,
        crate::core::renderer::presentation::Error,
    > {
        let internal = self.internal();
        line_number_rows(
            buffer_from_editor(&internal.editor),
            height * internal.hint_factor,
            internal.hint_factor,
            0,
        )
    }

    fn min_bounds(&self) -> Size {
        let internal = self.internal();

        let (bounds, _has_rtl) = text::measure(buffer_from_editor(&internal.editor));

        bounds * (1.0 / internal.hint_factor)
    }

    fn overwrite(&mut self, new_text: &str) {
        self.with_internal_mut(|internal| {
            let mut font_system = text::font_system().write().expect("Write font system");

            let cursor = internal.editor.cursor();
            let buffer = buffer_mut_from_editor(&mut internal.editor);

            // The configured font, since `update` reapplies it only when it
            // changes.
            buffer.set_text(
                new_text,
                &text::to_attributes(internal.font),
                cosmic_text::Shaping::Advanced,
                text::to_align(internal.alignment),
            );

            let line = cursor.line.min(buffer.lines.len().saturating_sub(1));

            let new_cursor = cosmic_text::Cursor {
                line,
                index: buffer
                    .lines
                    .get(line)
                    .map(|line| line.text().floor_char_boundary(cursor.index))
                    .unwrap_or_default(),
                affinity: if !buffer.lines.is_empty() {
                    cursor.affinity
                } else {
                    cosmic_text::Affinity::Before
                },
            };

            internal.editor.set_cursor(new_cursor);

            // enzICED: the whole document was replaced, so every parser
            // checkpoint, queued edit descriptor, per-line alignment and
            // cached geometry is stale.
            internal.pending_full_reset = true;
            internal.pending_edits = Vec::new();
            internal.scroll_index = None;
            internal.highlighted = None;
            internal.line_alignment_installed = false;
            internal.aligned_lines = buffer_from_editor(&internal.editor).lines.len();

            shape_until_cursor(&mut internal.editor, &mut font_system.raw);
        });
    }

    fn font(&self) -> Font {
        self.internal().font
    }

    fn text_size(&self) -> Pixels {
        let internal = self.internal();

        Pixels(buffer_from_editor(&internal.editor).metrics().font_size / internal.hint_factor)
    }

    fn line_height(&self) -> LineHeight {
        let internal = self.internal();

        LineHeight::Absolute(Pixels(
            buffer_from_editor(&internal.editor).metrics().line_height / internal.hint_factor,
        ))
    }

    fn caret_height(&self) -> Pixels {
        let internal = self.internal();
        let buffer = buffer_from_editor(&internal.editor);
        Pixels(
            caret_row_height(buffer, internal.editor.cursor(), internal.hint_factor)
                .unwrap_or(buffer.metrics().line_height / internal.hint_factor),
        )
    }

    fn hint_factor(&self) -> Option<f32> {
        let internal = self.internal();

        internal.hint.then_some(internal.hint_factor)
    }

    fn update(
        &mut self,
        new_bounds: Size,
        new_font: Font,
        new_size: Pixels,
        new_line_height: LineHeight,
        new_wrapping: Wrapping,
        new_alignment: Alignment,
        new_hint_factor: Option<f32>,
        new_highlighter: &mut impl Parser,
    ) {
        if self.is_settled(
            new_bounds,
            new_font,
            new_size,
            new_line_height,
            new_wrapping,
            new_alignment,
            new_hint_factor,
        ) {
            if new_highlighter.has_layout_style() {
                highlight_layout(self, new_font, new_highlighter);
            }
            return;
        }
        self.with_internal_mut(|internal| {
            // Resizing retains a visible caret without overriding a wheel viewport away from it.
            let keep_caret_visible = new_bounds != internal.bounds
                && caret_point(
                    buffer_from_editor(&internal.editor),
                    internal.editor.cursor(),
                    internal.hint_factor,
                )
                .is_some_and(|point| {
                    let buffer = buffer_from_editor(&internal.editor);
                    let row =
                        caret_row_height(buffer, internal.editor.cursor(), internal.hint_factor)
                            .unwrap_or(buffer.metrics().line_height / internal.hint_factor);
                    point.x >= 0.0
                        && point.x <= internal.bounds.width
                        && point.y >= 0.0
                        && point.y + row <= internal.bounds.height + 0.5
                });
            // Upstream's whole-editor alignment. Per-line alignment
            // (`set_line_alignment`) wins while installed. Otherwise every
            // line takes `new_alignment`, reapplied only when it or the line
            // count changes, never per frame.
            let line_count = buffer_from_editor(&internal.editor).lines.len();

            if !internal.line_alignment_installed
                && (new_alignment != internal.alignment
                    || (new_alignment != Alignment::Default
                        && line_count != internal.aligned_lines))
            {
                let align = text::to_align(new_alignment);
                let buffer = buffer_mut_from_editor(&mut internal.editor);
                let mut changed = false;

                for line in buffer.lines.iter_mut() {
                    changed |= line.set_align(align);
                }

                if changed {
                    buffer.note_encapsulated_line_mutation();
                }

                internal.aligned_lines = line_count;
            }

            internal.alignment = new_alignment;

            let mut font_system = text::font_system().write().expect("Write font system");
            let mut scroll_index_changed = font_system.version() != internal.version
                || new_font != internal.font
                || new_bounds.width != internal.bounds.width;

            let buffer = buffer_mut_from_editor(&mut internal.editor);

            if font_system.version() != internal.version {
                log::trace!("Updating `FontSystem` of `Editor`...");

                for line in buffer.lines.iter_mut() {
                    line.reset();
                }
                // Announced, not discovered (enzUI-ICED #1804).
                buffer.note_encapsulated_line_mutation();

                internal.version = font_system.version();
                internal.topmost_line_changed = Some(0);
                // Whole-document reclassify supersedes any queued edits
                // (enzUI-ICED #2802). Replace the queue rather than
                // `clear()` so the fallback also sheds the backing
                // allocation on this path — a font-system version bump is
                // one of the two callers of the fallback, alongside
                // preflight overflow, and both must produce the same
                // bounded-capacity end state.
                internal.pending_full_reset = true;
                internal.pending_edits = Vec::new();
                instrument::set_pending_edits_capacity(0);
            }

            if new_font != internal.font {
                log::trace!("Updating font of `Editor`...");

                for line in buffer.lines.iter_mut() {
                    let _ = line.set_attrs_list(cosmic_text::AttrsList::new(&text::to_attributes(
                        new_font,
                    )));
                }
                buffer.note_encapsulated_line_mutation();

                internal.font = new_font;
                internal.topmost_line_changed = Some(0);
                // Whole-document reclassify supersedes any queued edits
                // (enzUI-ICED #2802). Replace, not `clear()`, for the
                // same reason as the version-bump site above.
                internal.pending_full_reset = true;
                internal.pending_edits = Vec::new();
                instrument::set_pending_edits_capacity(0);
            }

            let metrics = buffer.metrics();
            let new_line_height = new_line_height.to_absolute(new_size);
            let mut hinting_changed = false;

            let new_hint_factor = text::hint_factor(new_size, new_hint_factor);

            if new_hint_factor != internal.hint.then_some(internal.hint_factor) {
                scroll_index_changed = true;
                internal.hint = new_hint_factor.is_some();
                internal.hint_factor = new_hint_factor.unwrap_or(1.0);

                buffer.set_hinting(if internal.hint {
                    cosmic_text::Hinting::Enabled
                } else {
                    cosmic_text::Hinting::Disabled
                });

                hinting_changed = true;
            }

            if new_size.0 != metrics.font_size
                || new_line_height.0 != metrics.line_height
                || hinting_changed
            {
                scroll_index_changed = true;
                log::trace!("Updating `Metrics` of `Editor`...");

                buffer.set_metrics(cosmic_text::Metrics::new(
                    new_size.0 * internal.hint_factor,
                    new_line_height.0 * internal.hint_factor,
                ));
            }

            let new_wrap = text::to_wrap(new_wrapping);

            if new_wrap != buffer.wrap() {
                scroll_index_changed = true;
                log::trace!("Updating `Wrap` strategy of `Editor`...");

                buffer.set_wrap(new_wrap);
            }

            let grew = new_bounds.height > internal.bounds.height;
            if new_bounds != internal.bounds || hinting_changed {
                log::trace!("Updating size of `Editor`...");

                buffer.set_size(
                    Some(new_bounds.width * internal.hint_factor),
                    Some(new_bounds.height * internal.hint_factor),
                );

                internal.bounds = new_bounds;
            }

            if !(internal.exclusions.is_empty() && buffer.exclusions().is_empty()) {
                let factor = internal.hint_factor;
                let width = internal.bounds.width;
                let exclusions: Vec<_> = internal
                    .exclusions
                    .iter()
                    .map(|e| cosmic_text::Exclusion {
                        x: if e.trailing {
                            width - e.bounds.x - e.bounds.width
                        } else {
                            e.bounds.x
                        } * factor,
                        y: e.bounds.y * factor,
                        width: e.bounds.width * factor,
                        height: e.bounds.height * factor,
                        line: e.line,
                    })
                    .collect();
                if buffer.exclusions() != exclusions.as_slice() {
                    buffer.set_exclusions(&exclusions);
                    scroll_index_changed = true;
                }
            }

            buffer.shape_until_scroll(font_system.raw(), false);
            // The renderer damages editor lines by their reach without
            // waiting for the font system.
            text::reach::remember_shared(buffer, font_system.raw());

            if scroll_index_changed {
                internal.scroll_index = None;
            }

            // Forward edits to the highlighter (enzUI-ICED #2802). Three
            // arms in order:
            //
            // 1. Reset arm: a queued whole-document reset dominates any
            //    queued descriptors. Without this ordering, a subsequent
            //    edit that arrived before the next `update` would
            //    re-populate `pending_edits`, the descriptor arm would
            //    forward only the tail, and `pending_full_reset` would be
            //    silently dropped, leaving pre-reset checkpoints stale
            //    above the tail edit.
            // 2. Descriptor arm: forward the ordered line-level edits.
            //    An ordinary edit at line 0 sets `topmost_line_changed =
            //    Some(0)` here too; its descriptor must still be forwarded
            //    so the re-keyed suffix stays reusable
            //    (`top_insertion_keeps_the_suffix_seekable`).
            // 3. Partial `change_line` arm: the historical single-line
            //    signal, preserved for callers that only set
            //    `topmost_line_changed` (default `note_edits` still calls
            //    `change_line` via the trait default).
            if internal.pending_full_reset {
                internal.pending_full_reset = false;
                // Reset arm sheds the allocation, mirroring the
                // perform-side fallback (enzUI-ICED #2802). A stale
                // capacity here would defeat the point of the reset,
                // which is to invalidate everything and free the
                // per-frame bridge state.
                internal.pending_edits = Vec::new();
                let _ = internal.topmost_line_changed.take();
                instrument::reset_arm_taken();
                instrument::set_pending_edits_capacity(0);
                new_highlighter.change_line(0);
            } else if !internal.pending_edits.is_empty() {
                new_highlighter.note_edits(&internal.pending_edits);
                // Normal drain: keep the capacity so back-to-back edit
                // bursts don't churn the allocator. The cap on the
                // perform-side preflight bounds this at
                // `MAX_PENDING_EDITS` descriptors.
                internal.pending_edits.clear();
                let _ = internal.topmost_line_changed.take();
                instrument::set_pending_edits_capacity(internal.pending_edits.capacity());
            } else if let Some(topmost_line_changed) = internal.topmost_line_changed.take() {
                log::trace!(
                    "Notifying highlighter of line \
                    change: {topmost_line_changed}"
                );

                new_highlighter.change_line(topmost_line_changed);
            }

            // Where the exclusions landed, for whoever draws what they stand
            // for; anchored ones follow their lines.
            internal.exclusion_bounds.clear();
            if !internal.exclusions.is_empty() {
                let factor = internal.hint_factor;
                let resolved = buffer_mut_from_editor(&mut internal.editor)
                    .resolved_exclusions(font_system.raw());
                internal
                    .exclusion_bounds
                    .extend(resolved.into_iter().map(|e| {
                        e.map(|e| {
                            Rectangle::new(
                                Point::new(e.x / factor, e.y / factor),
                                Size::new(e.width / factor, e.height / factor),
                            )
                        })
                    }));
            }

            internal.editor.shape_as_needed(font_system.raw(), false);
            if keep_caret_visible {
                shape_until_cursor(&mut internal.editor, &mut font_system.raw);
            }
            pin_wrapped_scroll(&mut internal.editor);

            let window = viewport_height(internal.bounds, internal.hint_factor);
            if grew {
                settle_scroll_after_growth(&mut internal.editor, window);
            }

            refine_scroll_index(
                &mut internal.scroll_index,
                buffer_from_editor(&internal.editor),
                window,
            );
            release_offscreen_layouts(internal, window);
            internal.unsettled = false;
        });
        if new_highlighter.has_layout_style() {
            highlight_layout(self, new_font, new_highlighter);
        }
    }

    fn prepare_presentation<H: Parser>(
        &mut self,
        font: Font,
        maximum_height: f32,
        highlighter: &mut H,
        format: impl Fn(H::Output) -> highlighter::Style,
    ) -> Result<(), crate::core::renderer::presentation::Error> {
        use crate::core::renderer::presentation::Error;
        let range = self.snapshot_range(maximum_height)?;
        if !highlighter.line_agnostic() {
            if self
                .internal()
                .highlighted
                .as_ref()
                .is_some_and(|covered| covered.start <= range.start && covered.end >= range.end)
                && highlighter.current_line() >= range.end
            {
                return Ok(());
            }
            if highlighter.current_line() != range.start && !highlighter.seek_line(range.start) {
                return Err(Error::UnsupportedBackend);
            }
        }
        let base_metrics = self.buffer().metrics();
        let hint_factor = self.internal().hint_factor;
        let staged = (|| {
            let mut staged = Vec::with_capacity(range.len());
            let mut spans = 0usize;
            let mut bytes = 0usize;
            for line in &self.buffer().lines[range.clone()] {
                bytes = bytes.checked_add(line.text().len()).ok_or(Error::Budget)?;
                let base = text::to_attributes(font);
                snapshot::attribute_budget(&base, &mut bytes)?;
                let mut attributes = cosmic_text::AttrsList::new(&base);
                for (span, highlight) in highlighter.parse_line(line.text()) {
                    spans += 1;
                    if spans > crate::core::renderer::presentation::MAX_ITEMS {
                        return Err(Error::Budget);
                    }
                    let format = format(highlight);
                    let mut attrs = cosmic_text::Attrs {
                        color_opt: format.color.map(text::to_color),
                        ..text::to_attributes(format.font.unwrap_or(font))
                    };
                    if let Some(metrics) = run_metrics(format.size, base_metrics, hint_factor) {
                        attrs = attrs.metrics(metrics);
                    }
                    if let Some(style) = format.style {
                        attrs.style = text::to_style(style);
                    }
                    if format.underline {
                        attrs = attrs.underline(cosmic_text::UnderlineStyle::Single);
                    }
                    if format.strikethrough {
                        attrs = attrs.strikethrough();
                    }
                    snapshot::attribute_budget(&attrs, &mut bytes)?;
                    attributes.add_span(span, &attrs);
                }
                staged.push(attributes);
            }
            Ok(staged)
        })();
        let staged = match staged {
            Ok(staged) => staged,
            Err(error) => {
                highlighter.change_line(range.start);
                return Err(error);
            }
        };
        self.with_internal_mut(|internal| {
            let mut fonts = text::font_system().write().map_err(|_| Error::FontAssets)?;
            let mut mutated = false;
            for (line, attributes) in buffer_mut_from_editor(&mut internal.editor).lines
                [range.clone()]
            .iter_mut()
            .zip(staged)
            {
                mutated |= line.set_attrs_list(attributes);
            }
            if mutated {
                buffer_mut_from_editor(&mut internal.editor).note_encapsulated_line_mutation();
            }
            buffer_mut_from_editor(&mut internal.editor).shape_until_scroll(fonts.raw(), false);
            internal.highlighted = Some(range);
            Ok(())
        })
    }

    fn highlight<H: Parser>(
        &mut self,
        font: Font,
        highlighter: &mut H,
        format_highlight: impl Fn(H::Output) -> highlighter::Style,
    ) {
        let internal = self.internal();
        let buffer = buffer_from_editor(&internal.editor);

        let scroll = buffer.scroll();
        let window = visible_row_window(
            internal.bounds.height * internal.hint_factor,
            buffer.metrics().line_height,
        );

        let last_visible_line = if highlighter.has_layout_style() {
            buffer
                .layout_runs()
                .last()
                .map_or(scroll.line, |run| run.line_i)
        } else {
            last_laid_out_visible_line(
                scroll.line,
                buffer.lines.len(),
                window,
                buffer.lines[scroll.line..]
                    .iter()
                    .map(|line| line.layout_opt().map(Vec::len)),
            )
        };

        // enzUI-ICED #1802. `highlight` runs on EVERY draw, so this decision
        // is on the drag/blink hot path and must stay off it when nothing
        // moved.
        //
        //  * `current_line <= last_visible_line` is the ordinary incremental
        //    case: the loop below re-attributes at most the visible window,
        //    and no seek is wanted or needed.
        //  * `current_line < scroll.line` means the highlighter is BEHIND the
        //    viewport -- the cursor jump (SelectAll, DocumentEnd, go-to-line)
        //    that used to replay every offscreen line on the UI thread. A
        //    stateful parser must still replay to reconstruct its state; an
        //    independent-line highlighter can opt into seeking straight to the
        //    visible window.
        //  * `current_line > last_visible_line` means the highlighter is AHEAD.
        //    That is the steady state after any window was highlighted, but it
        //    is also what a seek leaves behind, so it is not by itself proof
        //    that these lines were ever attributed. `highlighted` records the
        //    window that was, trimmed by the highlighter's own invalidation,
        //    and only an uncovered window pays for a fresh seek.
        let current_line = highlighter.current_line();
        let covered = internal.highlighted.clone().and_then(|covered| {
            let end = covered.end.min(current_line);

            (covered.start < end).then_some(covered.start..end)
        });
        let is_covered = covered
            .as_ref()
            .is_some_and(|covered| covered.start <= scroll.line && covered.end > last_visible_line);

        let current_line = if current_line >= scroll.line && current_line <= last_visible_line {
            current_line
        } else if is_covered {
            return;
        } else if highlighter.seek_line(scroll.line) {
            debug_assert_eq!(
                highlighter.current_line(),
                scroll.line,
                "a highlighter that reports a successful seek must be at that line"
            );

            scroll.line
        } else {
            debug_assert_eq!(
                highlighter.current_line(),
                current_line,
                "a highlighter that refuses to seek must not move"
            );

            current_line
        };

        if current_line > last_visible_line {
            return;
        }

        let editor = self.0.take().expect("Editor should always be initialized");

        let mut internal =
            Arc::try_unwrap(editor).expect("Editor cannot have multiple strong references");

        let mut font_system = text::font_system().write().expect("Write font system");

        let attributes = text::to_attributes(font);
        let base_metrics = buffer_from_editor(&internal.editor).metrics();
        let hint_factor = internal.hint_factor;
        let mut geometry_changed = false;
        let mut mutated = false;

        for line in &mut buffer_mut_from_editor(&mut internal.editor).lines
            [current_line..=last_visible_line]
        {
            geometry_changed |= line
                .attrs_list()
                .spans_iter()
                .any(|(_, attrs)| attrs.metrics_opt.is_some());
            let mut list = cosmic_text::AttrsList::new(&attributes);

            for (range, highlight) in highlighter.parse_line(line.text()) {
                let format = format_highlight(highlight);
                // Font and size changes invalidate cached row geometry.
                geometry_changed |=
                    format.font.is_some() || format.style.is_some() || format.size.is_some();

                if format.color.is_some()
                    || format.font.is_some()
                    || format.style.is_some()
                    || format.size.is_some()
                    || format.underline
                    || format.strikethrough
                {
                    let mut span_attributes = cosmic_text::Attrs {
                        color_opt: format.color.map(text::to_color),
                        ..if let Some(font) = format.font {
                            text::to_attributes(font)
                        } else {
                            attributes.clone()
                        }
                    };

                    if let Some(metrics) = run_metrics(format.size, base_metrics, hint_factor) {
                        span_attributes = span_attributes.metrics(metrics);
                    }
                    if let Some(style) = format.style {
                        span_attributes.style = text::to_style(style);
                    }

                    if format.underline {
                        span_attributes =
                            span_attributes.underline(cosmic_text::UnderlineStyle::Single);
                    }

                    if format.strikethrough {
                        span_attributes = span_attributes.strikethrough();
                    }

                    list.add_span(range, &span_attributes);
                }
            }

            mutated |= line.set_attrs_list(list);
        }

        instrument::highlight_lines_visited(last_visible_line + 1 - current_line);

        // Record what is attributed now, so a later frame that shows the same
        // window does no work. Merge only when the two ranges actually touch;
        // a disjoint window would otherwise claim lines nobody highlighted.
        let visited = current_line..last_visible_line + 1;
        internal.highlighted = Some(match covered {
            Some(covered) if covered.start <= visited.end && visited.start <= covered.end => {
                covered.start.min(visited.start)..covered.end.max(visited.end)
            }
            _ => visited,
        });

        // Only announce a mutation that happened. Attributes are recomputed
        // from the same text and format here, so an unchanged window must not
        // dirty the buffer: `shape_until_scroll` would then run a visible
        // shaping pass on a frame with nothing to shape (#1802).
        if mutated {
            internal.revision = Arc::new(());
            internal.unsettled = true;
            internal.resolved_scroll_metrics = None;
            internal.selection = RwLock::new(None);
            buffer_mut_from_editor(&mut internal.editor).note_encapsulated_line_mutation();
        }

        internal.editor.shape_as_needed(font_system.raw(), false);
        pin_wrapped_scroll(&mut internal.editor);
        if geometry_changed && mutated {
            internal.scroll_index = None;
        }

        self.0 = Some(Arc::new(internal));
    }

    fn highlight_ranges(
        &self,
        ranges: &[(editor::Position, editor::Position)],
    ) -> Vec<Vec<Rectangle>> {
        let internal = self.internal();
        let buffer = buffer_from_editor(&internal.editor);
        ranges
            .iter()
            .map(|(start, end)| {
                if start.line > end.line || (start.line == end.line && start.index >= end.index) {
                    return Vec::new();
                }
                selection_regions(
                    buffer,
                    cosmic_text::Cursor::new(start.line, start.index),
                    cosmic_text::Cursor::new(end.line, end.index),
                    internal.bounds.height * internal.hint_factor,
                    internal.hint_factor,
                )
            })
            .collect()
    }

    fn set_line_alignment(&mut self, alignment: &dyn Fn(usize) -> Alignment) {
        self.with_internal_mut(|internal| {
            let buffer = buffer_mut_from_editor(&mut internal.editor);
            let mut changed = false;
            let mut installed = false;

            for (index, line) in buffer.lines.iter_mut().enumerate() {
                let align = text::to_align(alignment(index));

                installed |= align.is_some();
                changed |= line.set_align(align);
            }

            instrument::alignment_lines_visited(buffer.lines.len());

            if changed {
                // Encapsulated lines are invisible to `resolve_dirty`, so a
                // direct mutation must be announced or the line never
                // reshapes. Only the layout moved: the text and its attributes
                // are untouched, so the highlighter keeps its state and no line
                // change is announced to it.
                buffer.note_encapsulated_line_mutation();
            }

            internal.line_alignment_installed = installed;
        });
    }

    fn exclusion_bounds(&self) -> Vec<Option<Rectangle>> {
        self.internal().exclusion_bounds.clone()
    }

    fn set_exclusions(&mut self, exclusions: &[editor::Exclusion]) {
        if self.internal().exclusions != exclusions {
            self.with_internal_mut(|internal| {
                internal.exclusions.clear();
                internal.exclusions.extend_from_slice(exclusions);
            });
        }
    }

    fn clear_line_alignment(&mut self) {
        if !self.internal().line_alignment_installed {
            return;
        }

        self.with_internal_mut(|internal| {
            let buffer = buffer_mut_from_editor(&mut internal.editor);
            let mut changed = false;

            for line in buffer.lines.iter_mut() {
                changed |= line.set_align(None);
            }

            instrument::alignment_lines_visited(buffer.lines.len());

            if changed {
                buffer.note_encapsulated_line_mutation();
            }

            internal.line_alignment_installed = false;
        });
    }

    fn decorations(&self) -> Vec<editor::Decoration> {
        let internal = self.internal();
        let mut decorations = Vec::new();
        visit_decorations(
            buffer_from_editor(&internal.editor),
            internal.hint_factor,
            |decoration| {
                decorations.push(decoration);
                Ok::<(), std::convert::Infallible>(())
            },
        )
        .unwrap_or_else(|never| match never {});
        decorations
    }
}

fn from_cosmic_color(color: cosmic_text::Color) -> Color {
    let [r, g, b, a] = color.as_rgba();

    Color::from_rgba8(r, g, b, f32::from(a) / 255.0)
}

impl Default for Editor {
    fn default() -> Self {
        Self(Some(Arc::new(Internal::default())))
    }
}

impl PartialEq for Internal {
    fn eq(&self, other: &Self) -> bool {
        self.font == other.font
            && self.bounds == other.bounds
            && buffer_from_editor(&self.editor).metrics()
                == buffer_from_editor(&other.editor).metrics()
    }
}

impl Default for Internal {
    fn default() -> Self {
        Self {
            identity: Arc::new(()),
            revision: Arc::new(()),
            unsettled: true,
            editor: cosmic_text::Editor::new({
                let mut buffer = cosmic_text::Buffer::new_empty(cosmic_text::Metrics {
                    font_size: 1.0,
                    line_height: 1.0,
                });
                // The same promise as in `with_text` (enzUI-ICED #1804).
                buffer.set_lines_encapsulated(true);
                buffer
            }),
            selection: RwLock::new(None),
            history: History::new(),
            font: Font::default(),
            bounds: Size::ZERO,
            topmost_line_changed: None,
            pending_edits: Vec::new(),
            pending_full_reset: false,
            scroll_index: None,
            resolved_scroll_metrics: None,
            hint: false,
            hint_factor: 1.0,
            version: text::Version::default(),
            line_alignment_installed: false,
            exclusions: Vec::new(),
            exclusion_bounds: Vec::new(),
            alignment: Alignment::Default,
            aligned_lines: 0,
            highlighted: None,
            visible_lines: 0..0,
            exposed_lines: 0,
        }
    }
}

impl fmt::Debug for Internal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Internal")
            .field("font", &self.font)
            .field("bounds", &self.bounds)
            .finish()
    }
}

/// A weak reference to an [`Editor`].
#[derive(Debug, Clone)]
pub struct Weak {
    raw: sync::Weak<Internal>,
    /// The bounds of the [`Editor`].
    pub bounds: Size,
}

impl Weak {
    /// Tries to update the reference into an [`Editor`].
    pub fn upgrade(&self) -> Option<Editor> {
        self.raw.upgrade().map(Some).map(Editor)
    }
}

impl PartialEq for Weak {
    fn eq(&self, other: &Self) -> bool {
        match (self.raw.upgrade(), other.raw.upgrade()) {
            (Some(p1), Some(p2)) => p1 == p2,
            _ => false,
        }
    }
}

fn visit_decorations<E>(
    buffer: &cosmic_text::Buffer,
    hint_factor: f32,
    mut emit: impl FnMut(editor::Decoration) -> Result<(), E>,
) -> Result<(), E> {
    let scroll = buffer.scroll();
    let scale = 1.0 / hint_factor;
    for run in buffer.layout_runs() {
        for span in run.decorations {
            let Some(glyphs) = run.glyphs.get(span.glyph_range.clone()) else {
                continue;
            };

            // An RTL run stores its glyphs right to left, so a span's
            // extent is a min/max, not its first and last glyph.
            let mut left = f32::INFINITY;
            let mut right = f32::NEG_INFINITY;

            for glyph in glyphs {
                left = left.min(glyph.x);
                right = right.max(glyph.x + glyph.w);
            }

            let width = right - left;

            if width.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                continue;
            }

            let x = (left - scroll.horizontal) * scale;
            let width = width * scale;
            let data = &span.data;
            let decoration = &data.text_decoration;
            let run_color = span.color_opt.map(from_cosmic_color);
            let font_size = span.font_size;

            let mut line = |metrics: cosmic_text::DecorationMetrics, color| {
                // Offset and thickness are the font's own, in EM units.
                let thickness = (metrics.thickness * font_size).max(1.0).ceil();
                let y = run.line_y - metrics.offset * font_size;

                emit(editor::Decoration {
                    bounds: Rectangle {
                        x,
                        y: y * scale,
                        width,
                        height: thickness * scale,
                    },
                    color,
                })
            };

            if decoration.underline != cosmic_text::UnderlineStyle::None {
                line(
                    data.underline_metrics,
                    decoration
                        .underline_color_opt
                        .map(from_cosmic_color)
                        .or(run_color),
                )?;
            }

            if decoration.strikethrough {
                line(
                    data.strikethrough_metrics,
                    decoration
                        .strikethrough_color_opt
                        .map(from_cosmic_color)
                        .or(run_color),
                )?;
            }
        }
    }

    Ok(())
}

fn highlight_layout<P: Parser>(editor: &mut Editor, font: Font, parser: &mut P) {
    loop {
        let previous = parser.current_line();
        crate::core::text::Editor::highlight(editor, font, parser, |output| {
            P::layout_style(&output)
        });
        let last_visible = editor
            .buffer()
            .layout_runs()
            .last()
            .map_or(0, |run| run.line_i);
        if parser.current_line() > last_visible || parser.current_line() == previous {
            break;
        }
    }
    // The paint formatter must still resolve live colors for the attributed window.
    parser.change_line(0);
}

fn run_metrics(
    size: Option<Pixels>,
    base: cosmic_text::Metrics,
    hint_factor: f32,
) -> Option<cosmic_text::Metrics> {
    let size = size?.0 * hint_factor;
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    let height = size * (base.line_height / base.font_size);
    if !height.is_finite() || height <= 0.0 {
        return None;
    }
    Some(cosmic_text::Metrics::new(size, height))
}

fn caret_row_height(
    buffer: &cosmic_text::Buffer,
    cursor: cosmic_text::Cursor,
    hint_factor: f32,
) -> Option<f32> {
    buffer
        .layout_runs()
        .filter(|run| run.line_i == cursor.line)
        .find(|run| run.cursor_position(&cursor).is_some())
        .map(|run| run.line_height / hint_factor)
}

fn caret_point(
    buffer: &cosmic_text::Buffer,
    cursor: cosmic_text::Cursor,
    hint_factor: f32,
) -> Option<Point> {
    buffer
        .layout_runs()
        .filter(|run| run.line_i == cursor.line)
        .find_map(|run| {
            let mut x = run.cursor_position(&cursor)?;
            if run.glyphs.is_empty() {
                x += buffer
                    .lines
                    .get(run.line_i)?
                    .layout_opt()
                    .as_ref()?
                    .first()?
                    .align_offset;
            }
            Some(Point::new(
                (x - buffer.scroll().horizontal) / hint_factor,
                run.line_top / hint_factor,
            ))
        })
}

// Only cached rows intersecting the viewport contribute selection geometry.
fn selection_regions(
    buffer: &cosmic_text::Buffer,
    start: cosmic_text::Cursor,
    end: cosmic_text::Cursor,
    viewport_height: f32,
    hint_factor: f32,
) -> Vec<Rectangle> {
    let line_height = buffer.metrics().line_height;
    let scroll = buffer.scroll();

    let mut regions = Vec::new();
    let mut visited = 0;
    let mut rows_seen = 0;

    let mut y = -scroll.vertical;
    let mut index = scroll.line;

    while index < start.line && y < viewport_height {
        let Some(layout) = buffer
            .lines
            .get(index)
            .and_then(cosmic_text::BufferLine::layout_opt)
        else {
            break;
        };

        visited += 1;
        y += layout
            .iter()
            .map(|row| row.line_height(line_height))
            .sum::<f32>();
        index += 1;
    }

    index = index.max(start.line);

    while index <= end.line && y < viewport_height {
        let Some(line) = buffer.lines.get(index) else {
            break;
        };

        let Some(layout) = line.layout_opt() else {
            // Not laid out for this viewport: it cannot be painted this frame,
            // and every line after it is further away.
            break;
        };

        visited += 1;

        let from = if index == start.line { start.index } else { 0 };
        let to = if index == end.line {
            end.index
        } else {
            line.text().len()
        };
        let variable_metrics = line.attrs_list().defaults().metrics_opt.is_some()
            || line
                .attrs_list()
                .spans_iter()
                .any(|(_, attrs)| attrs.metrics_opt.is_some());
        // Rows that skipped space below an exclusion are not uniform either.
        let first_row =
            if !variable_metrics && y < 0.0 && layout.iter().all(|row| row.top_gap == 0.0) {
                ((-y / line_height).floor() as usize).min(layout.len())
            } else {
                0
            };
        y += first_row as f32 * line_height;
        for row in layout.iter().skip(first_row) {
            if y >= viewport_height {
                break;
            }
            rows_seen += 1;
            let height = row.line_height(line_height);
            if y >= viewport_height {
                break;
            }
            if y + height > 0.0 && from < to {
                // A logical range can cover disjoint spans in visual glyph order.
                for span in row.glyphs.split(|g| g.end <= from || g.start >= to) {
                    let Some(first) = span.first() else {
                        continue;
                    };
                    let mut x = first.x;
                    let mut right = first.x + first.w;
                    for glyph in &span[1..] {
                        x = x.min(glyph.x);
                        right = right.max(glyph.x + glyph.w);
                    }
                    let width = right - x;
                    if width <= 0.0 {
                        continue;
                    }
                    // Below the space a row skipped to clear an exclusion.
                    regions.push(
                        Rectangle {
                            x: x - scroll.horizontal,
                            width,
                            y: y + row.top_gap,
                            height: height - row.top_gap,
                        } * (1.0 / hint_factor),
                    );
                }
            }
            y += height;
        }
        index += 1;
    }

    instrument::logical_lines_visited(visited);
    instrument::visual_rows_shaped(rows_seen);
    instrument::selection_quads(regions.len());

    regions
}

fn to_motion(motion: Motion) -> cosmic_text::Motion {
    match motion {
        Motion::Left => cosmic_text::Motion::Left,
        Motion::Right => cosmic_text::Motion::Right,
        Motion::Up => cosmic_text::Motion::Up,
        Motion::Down => cosmic_text::Motion::Down,
        Motion::WordLeft => cosmic_text::Motion::LeftWord,
        Motion::WordRight => cosmic_text::Motion::RightWord,
        Motion::Home => cosmic_text::Motion::Home,
        Motion::End => cosmic_text::Motion::End,
        Motion::PageUp => cosmic_text::Motion::PageUp,
        Motion::PageDown => cosmic_text::Motion::PageDown,
        Motion::DocumentStart => cosmic_text::Motion::BufferStart,
        Motion::DocumentEnd => cosmic_text::Motion::BufferEnd,
    }
}

fn finite_nonnegative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// A deterministic splitmix64 hash. Used only to give a line a *stable*,
/// well-distributed treap priority, so the tree stays balanced without an RNG
/// and two runs over the same fixture build the identical shape.
fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// One measured line: a node of the correction treap.
///
/// `delta` is the line's laid-out height *minus the one-row estimate* -- the
/// only thing that has to be stored, since every unmeasured line contributes
/// exactly the estimate. `subtree_delta` caches the sum of `delta` over this
/// node's subtree so a prefix sum and its inverse are both O(log measured).
#[derive(Debug, Clone)]
struct ScrollNode {
    line: usize,
    delta: f64,
    subtree_delta: f64,
    priority: u64,
    left: Option<u32>,
    right: Option<u32>,
}

// Sparse measured corrections preserve O(1) construction and O(log measured lines) seeks.
// Positive measured heights keep offsets invertible when corrections are negative.
#[derive(Debug, Clone)]
struct ScrollIndex {
    /// Measured lines only, as treap nodes keyed by line number. Empty until
    /// the viewport visits a line.
    nodes: Vec<ScrollNode>,
    /// Root of the treap, or `None` while no line has been measured.
    root: Option<u32>,
    /// The number of logical lines the baseline covers.
    line_count: usize,
    /// The height assumed for a line that has not been laid out yet.
    estimate: f32,
    /// The widest laid-out row observed since the index was (re)seeded. Reset
    /// with the index on a text edit so a deleted long line leaves no phantom
    /// horizontal extent.
    width: f32,
}

impl ScrollIndex {
    /// Creates an all-estimate index. O(1): no per-line allocation.
    fn new(line_count: usize, estimate: f32) -> Self {
        let estimate = if estimate.is_finite() && estimate > 0.0 {
            estimate
        } else {
            1.0
        };

        Self {
            nodes: Vec::new(),
            root: None,
            line_count,
            estimate,
            width: 0.0,
        }
    }

    /// The number of measured lines currently stored (a test bound).
    #[cfg(test)]
    fn measured_len(&self) -> usize {
        self.nodes.len()
    }

    fn subtree_delta(&self, node: Option<u32>) -> f64 {
        node.map_or(0.0, |i| self.nodes[i as usize].subtree_delta)
    }

    /// Recomputes a node's cached subtree sum from its children.
    fn pull(&mut self, i: u32) {
        let (left, right, delta) = {
            let n = &self.nodes[i as usize];
            (n.left, n.right, n.delta)
        };
        let sum = delta + self.subtree_delta(left) + self.subtree_delta(right);
        self.nodes[i as usize].subtree_delta = sum;
    }

    fn rotate_right(&mut self, i: u32) -> u32 {
        let l = self.nodes[i as usize]
            .left
            .expect("rotate_right needs a left child");
        self.nodes[i as usize].left = self.nodes[l as usize].right;
        self.nodes[l as usize].right = Some(i);
        self.pull(i);
        self.pull(l);
        l
    }

    fn rotate_left(&mut self, i: u32) -> u32 {
        let r = self.nodes[i as usize]
            .right
            .expect("rotate_left needs a right child");
        self.nodes[i as usize].right = self.nodes[r as usize].left;
        self.nodes[r as usize].left = Some(i);
        self.pull(i);
        self.pull(r);
        r
    }

    /// Inserts `line` with `delta`, or updates it in place, returning the new
    /// subtree root. Sets `changed` when a node was created or its delta moved.
    fn insert(&mut self, node: Option<u32>, line: usize, delta: f64, changed: &mut bool) -> u32 {
        let Some(i) = node else {
            let priority = mix64(line as u64);
            self.nodes.push(ScrollNode {
                line,
                delta,
                subtree_delta: delta,
                priority,
                left: None,
                right: None,
            });
            *changed = true;
            return (self.nodes.len() - 1) as u32;
        };

        let key = self.nodes[i as usize].line;

        if line == key {
            if (self.nodes[i as usize].delta - delta).abs() > f64::EPSILON {
                self.nodes[i as usize].delta = delta;
                *changed = true;
            }
            self.pull(i);
            return i;
        }

        if line < key {
            let left = self.nodes[i as usize].left;
            let new_left = self.insert(left, line, delta, changed);
            self.nodes[i as usize].left = Some(new_left);
            self.pull(i);
            if self.nodes[new_left as usize].priority > self.nodes[i as usize].priority {
                self.rotate_right(i)
            } else {
                i
            }
        } else {
            let right = self.nodes[i as usize].right;
            let new_right = self.insert(right, line, delta, changed);
            self.nodes[i as usize].right = Some(new_right);
            self.pull(i);
            if self.nodes[new_right as usize].priority > self.nodes[i as usize].priority {
                self.rotate_left(i)
            } else {
                i
            }
        }
    }

    /// Records the exact laid-out `height` of `line`, returning whether the
    /// index changed. Inserts a correction node only for a measured line.
    fn observe(&mut self, line: usize, height: f32) -> bool {
        if line >= self.line_count || !height.is_finite() || height <= 0.0 {
            return false;
        }

        // Positive measured heights keep offsets invertible even when span metrics shrink a row.
        let delta = f64::from(height) - f64::from(self.estimate);

        let mut changed = false;
        let root = self.root;
        let new_root = self.insert(root, line, delta, &mut changed);
        self.root = Some(new_root);
        changed
    }

    /// Records the width of a laid-out row. The extent only ever grows while an
    /// index is alive; it is reset with the index on a text edit.
    fn observe_width(&mut self, width: f32) {
        if width.is_finite() {
            self.width = self.width.max(width);
        }
    }

    fn estimate64(&self) -> f64 {
        f64::from(self.estimate)
    }

    /// Sum of the *corrections* of measured lines strictly before `line`.
    fn prefix_delta(&self, line: usize) -> f64 {
        let mut sum = 0.0_f64;
        let mut node = self.root;

        while let Some(i) = node {
            let n = &self.nodes[i as usize];
            if n.line < line {
                sum += self.subtree_delta(n.left) + n.delta;
                node = n.right;
            } else {
                node = n.left;
            }
        }

        sum
    }

    /// The sum of the heights of the lines before `line`: the baseline plus the
    /// corrections of the measured lines that precede it.
    fn offset_of(&self, line: usize) -> f32 {
        let line = line.min(self.line_count);
        (line as f64 * self.estimate64() + self.prefix_delta(line)) as f32
    }

    fn content_height(&self) -> f32 {
        (self.line_count as f64 * self.estimate64() + self.subtree_delta(self.root)) as f32
    }

    /// The line owning absolute offset `y`, and the offset inside it.
    ///
    /// The exact inverse of [`Self::offset_of`]: it finds the largest *measured*
    /// line whose offset is at or before `y` (an O(log measured) treap descent
    /// accumulating subtree corrections), then walks the estimate-only gap after
    /// it arithmetically. So an absolute `ScrollTo` round-trips even when the
    /// destination is thousands of never-measured lines away.
    fn line_at(&self, y: f32) -> (usize, f32) {
        if self.line_count == 0 {
            return (0, 0.0);
        }

        let est = self.estimate64();
        let y = f64::from(y.max(0.0));

        // Rightmost measured key whose start offset is <= y. `acc` is the
        // correction sum of every key strictly left of the current subtree.
        let mut acc = 0.0_f64;
        let mut node = self.root;
        let mut cand_key = 0_usize;
        let mut cand_prefix = 0.0_f64;
        let mut cand_delta = 0.0_f64;

        while let Some(i) = node {
            let n = &self.nodes[i as usize];
            let left_sum = self.subtree_delta(n.left);
            let offset_k = n.line as f64 * est + acc + left_sum;

            if offset_k <= y {
                cand_key = n.line;
                cand_prefix = acc + left_sum;
                cand_delta = n.delta;
                acc = acc + left_sum + n.delta;
                node = n.right;
            } else {
                node = n.left;
            }
        }

        let last = self.line_count - 1;
        let offset_cand = cand_key as f64 * est + cand_prefix;
        // Lines after `cand_key` up to the next measured key are estimate-only,
        // so only `cand_delta` corrects offsets past it.
        let offset_next = (cand_key as f64 + 1.0) * est + cand_prefix + cand_delta;

        if y < offset_next {
            (cand_key.min(last), (y - offset_cand).max(0.0) as f32)
        } else {
            let extra = y - offset_next;
            let steps = (extra / est).floor();
            let line = cand_key + 1 + steps as usize;

            if line >= self.line_count {
                let line_top = last as f64 * est + cand_prefix + cand_delta;
                (last, (y - line_top).max(0.0) as f32)
            } else {
                (line, (extra - steps * est).max(0.0) as f32)
            }
        }
    }
}

/// The viewport height the editor paints into, in buffer (hinted) coordinates.
///
/// An editor that has not been laid out, or one laid out with infinite limits
/// (a `Shrink` editor), has no viewport to bound work by: cosmic-text shapes
/// every line for it anyway, so report an unbounded window rather than paint
/// nothing.
fn viewport_height(bounds: Size, hint_factor: f32) -> f32 {
    let height = bounds.height * hint_factor;

    if height.is_finite() && height > 0.0 {
        height
    } else {
        f32::INFINITY
    }
}

/// Returns the index, creating it (all estimates, no shaping, O(1)) or reseeding
/// it when the line count or the row estimate changed.
///
/// Reseeding is O(1) too -- an empty tree over the new baseline -- so this is
/// safe to call from a per-frame scroll-metrics read. It records no work: an
/// empty index has measured nothing, and `scroll_index_updates` counts only
/// real refinements, so first metrics on a hundred-thousand-line document costs
/// O(visible rows), not O(document).
fn scroll_index<'a>(
    index: &'a mut Option<ScrollIndex>,
    buffer: &cosmic_text::Buffer,
) -> &'a mut ScrollIndex {
    let line_height = buffer.metrics().line_height;
    let lines = buffer.lines.len();

    let needs_new = match index.as_ref() {
        Some(index) => index.line_count != lines || index.estimate != line_height,
        None => true,
    };

    if needs_new {
        *index = Some(ScrollIndex::new(lines, line_height));
    }

    index.as_mut().expect("scroll index was just created")
}

/// Refines the scroll index over the rows the viewport can show, from the
/// layouts cosmic-text has already cached.
///
/// This is the whole point of the index: it is O(visible rows), it never calls
/// `line_layout`, and it stops at the first line the buffer has not laid out --
/// a line we cannot measure is a line we do not claim to know.
/// How many lines may come into view before the layouts of lines far from the
/// viewport are released (enzICED #1).
///
/// cosmic-text keeps every visited line's shaping and layout, and invalidating
/// them keeps their allocations for reuse, so random navigation through a long
/// document grew memory without bound (about 20 KB per visited line). Shaping a
/// line again is cheap next to that, and the scroll index keeps its measured
/// height, so released lines cost nothing until they are shown again.
const RETAINED_EXPOSED_LINES: usize = 1_024;

/// Releases the caches of lines away from the viewport once enough new lines
/// have come into view.
///
/// The viewport, one viewport above and below it, and the cursor and
/// selection anchor lines keep their layouts. The sweep visits every line, so
/// it runs only after [`RETAINED_EXPOSED_LINES`] newly exposed lines, which
/// keeps its cost proportional to the shaping that made it necessary.
fn release_offscreen_layouts(internal: &mut Internal, viewport_height: f32) {
    let buffer = buffer_from_editor(&internal.editor);
    let visible = visible_lines(buffer, viewport_height);
    let previous = &internal.visible_lines;
    let overlap = visible
        .end
        .min(previous.end)
        .saturating_sub(visible.start.max(previous.start));
    internal.exposed_lines += visible.len() - overlap;
    internal.visible_lines = visible.clone();

    if internal.exposed_lines <= RETAINED_EXPOSED_LINES {
        return;
    }

    let margin = visible.len().max(1);
    let kept = visible.start.saturating_sub(margin)..visible.end.saturating_add(margin);
    let cursor = internal.editor.cursor().line;
    let anchor = match internal.editor.selection() {
        cosmic_text::Selection::None => cursor,
        cosmic_text::Selection::Normal(anchor)
        | cosmic_text::Selection::Line(anchor)
        | cosmic_text::Selection::Word(anchor) => anchor.line,
    };

    // Only caches are dropped; text, attributes and geometry are unchanged, so
    // no mutation is announced and the visible frame is not reshaped.
    let buffer = buffer_mut_from_editor(&mut internal.editor);

    for (index, line) in buffer.lines.iter_mut().enumerate() {
        // A line that flows around an exclusion stays: the lines below it
        // find their tops through it.
        if !kept.contains(&index)
            && index != cursor
            && index != anchor
            && !line.flows()
            && line.holds_caches()
        {
            line.release_caches();
        }
    }

    internal.exposed_lines = kept.len().min(buffer.lines.len());
}

/// The logical lines a viewport of `viewport_height` shows from the buffer's
/// scroll position, as far as they are laid out.
fn visible_lines(buffer: &cosmic_text::Buffer, viewport_height: f32) -> Range<usize> {
    let default_line_height = buffer.metrics().line_height;
    let scroll = buffer.scroll();
    let mut y = -scroll.vertical;
    let mut line = scroll.line.min(buffer.lines.len());
    let start = line;

    while line < buffer.lines.len() && y < viewport_height {
        let Some(layout) = buffer.lines[line].layout_opt() else {
            break;
        };

        y += layout
            .iter()
            .map(|row| row.line_height(default_line_height))
            .sum::<f32>();
        line += 1;
    }

    start..line
}

fn refine_scroll_index(
    index: &mut Option<ScrollIndex>,
    buffer: &cosmic_text::Buffer,
    viewport_height: f32,
) {
    let index = scroll_index(index, buffer);
    refine_scroll_index_at(index, buffer, viewport_height, 0);
}

fn refine_scroll_index_at(
    index: &mut ScrollIndex,
    buffer: &cosmic_text::Buffer,
    viewport_height: f32,
    first_line: usize,
) {
    let default_line_height = buffer.metrics().line_height;
    let scroll = buffer.scroll();
    let mut y = -scroll.vertical;
    let mut line = scroll.line;
    let mut visited = 0;
    let mut rows_seen = 0;
    let mut updated = 0;

    while line < buffer.lines.len() && y < viewport_height {
        let Some(layout) = buffer.lines[line].layout_opt() else {
            break;
        };

        visited += 1;
        rows_seen += layout.len();

        let mut height = 0.0;

        for row in layout {
            height += row.line_height(default_line_height);
            index.observe_width(row.w);
        }

        if index.observe(first_line + line, height) {
            updated += 1;
        }

        y += height;
        line += 1;
    }

    instrument::logical_lines_visited(visited);
    instrument::visual_rows_shaped(rows_seen);
    instrument::scroll_index_updates(updated);
}

/// The number of visual rows a viewport of `height` can show when a row is
/// `line_height` tall.
///
/// The exact-multiple case is the one that bites. Viewport heights are commonly
/// derived as `rows * line_height` (a host that rounds an editor to a whole
/// number of rows produces exactly that), and in `f32` dividing that product
/// back by `line_height` can land a hair *above* the integer:
/// `29.0 * (14.0 * 1.3) / (14.0 * 1.3) == 29.000002`. A bare `ceil()` then asks
/// for one row more than the viewport can show -- and, crucially, one row more
/// than [`cosmic_text::Buffer::shape_until_scroll`] laid out, because that
/// accumulates row heights and stops once the total passes the same height.
/// Folding the rounding error away with a relative tolerance keeps the two
/// counts in agreement.
///
/// The tolerance is relative so it scales with the row count, and it is ~200x
/// the worst rounding error `f32` can accumulate here while costing at most a
/// hundredth of a row of highlight window -- a sliver far below one pixel.
fn visible_row_window(height: f32, line_height: f32) -> i32 {
    const TOLERANCE: f32 = 1.0e-4;

    let rows = height / line_height;

    if !rows.is_finite() {
        // An unbounded viewport (a `Shrink` editor laid out with infinite
        // limits) or a degenerate line height: keep the saturating cast that
        // made every shaped line visible.
        return rows as i32;
    }

    (rows - rows * TOLERANCE).ceil().max(1.0) as i32
}

/// The index of the last visible line, given the row count of each line from
/// `scroll_line` onwards and a `window` of visible rows.
///
/// `rows` yields `None` for a line whose layout is not cached. Such a line was
/// not laid out for the current viewport by
/// [`cosmic_text::Buffer::shape_until_scroll`], so it cannot be painted this
/// frame and is therefore not visible: the window ends at the line before it.
/// This used to be an `expect("Line layout should be cached")`, i.e. a `panic!`
/// in a render path, reachable by resizing a window by one pixel with a long
/// file open (enzUI-ICED #1552) whenever [`visible_row_window`] overran the
/// laid-out lines. The arithmetic no longer overruns, but the invariant is
/// cosmic-text's to keep, not ours to assert with the process: a line we cannot
/// measure is a line we do not highlight.
fn last_laid_out_visible_line(
    scroll_line: usize,
    total_lines: usize,
    mut window: i32,
    rows: impl Iterator<Item = Option<usize>>,
) -> usize {
    for (i, line_rows) in rows.enumerate() {
        let Some(line_rows) = line_rows else {
            return scroll_line + i.saturating_sub(1);
        };

        let line_rows = line_rows as i32;

        if window > line_rows {
            window -= line_rows;
        } else {
            return scroll_line + i;
        }
    }

    total_lines.saturating_sub(1)
}

fn buffer_from_editor<'a, 'b>(editor: &'a impl cosmic_text::Edit<'b>) -> &'a cosmic_text::Buffer
where
    'b: 'a,
{
    match editor.buffer_ref() {
        cosmic_text::BufferRef::Owned(buffer) => buffer,
        cosmic_text::BufferRef::Borrowed(buffer) => buffer,
        cosmic_text::BufferRef::Arc(buffer) => buffer,
    }
}

fn buffer_mut_from_editor<'a, 'b>(
    editor: &'a mut impl cosmic_text::Edit<'b>,
) -> &'a mut cosmic_text::Buffer
where
    'b: 'a,
{
    match editor.buffer_ref_mut() {
        cosmic_text::BufferRef::Owned(buffer) => buffer,
        cosmic_text::BufferRef::Borrowed(buffer) => buffer,
        cosmic_text::BufferRef::Arc(_buffer) => unreachable!(),
    }
}

fn shape_until_cursor(
    editor: &mut cosmic_text::Editor<'static>,
    font_system: &mut cosmic_text::FontSystem,
) {
    let cursor = editor.cursor();
    let buffer = buffer_mut_from_editor(editor);

    buffer.shape_until_cursor(font_system, cursor, false);

    if let Some((x, _)) = editor.cursor_position() {
        let buffer = buffer_mut_from_editor(editor);
        let scroll = buffer.scroll();
        let (width, _) = buffer.size();

        const CURSOR_WIDTH: f32 = 2.0; // TODO: Configurable!

        buffer.set_scroll(cosmic_text::Scroll {
            horizontal: scroll.horizontal
                + (x as f32 + CURSOR_WIDTH - scroll.horizontal - width.unwrap_or_default())
                    .clamp(0.0, CURSOR_WIDTH),
            ..scroll
        });
    }

    pin_wrapped_scroll(editor);
}

/// Keeps a wrapping buffer from scrolling sideways (enzICED).
///
/// cosmic-text reveals the caret's glyph horizontally whatever the wrap mode.
/// A space typed at a wrap point stays on its row and hangs past the right
/// edge, so a wrapped paragraph scrolled left by that overhang and stayed
/// there, cutting off the first letters of every row.
/// After the viewport grows, scroll back so no blank space sits below the last
/// line: an auto-growing input that scrolled while it was short would
/// otherwise keep its first lines hidden above a gap.
///
/// Only a fully shaped buffer is measured; one with unshaped lines (a long
/// document) keeps its scroll.
fn settle_scroll_after_growth(editor: &mut cosmic_text::Editor<'static>, window: f32) {
    let buffer = buffer_mut_from_editor(editor);
    let scroll = buffer.scroll();
    if scroll.line == 0 && scroll.vertical <= 0.0 {
        return;
    }
    let line_height = buffer.metrics().line_height;
    let mut heights = Vec::with_capacity(buffer.lines.len());
    for line in &buffer.lines {
        let Some(layout) = line.layout_opt() else {
            return;
        };
        heights.push(if layout.is_empty() {
            line_height
        } else {
            layout.iter().map(|row| row.line_height(line_height)).sum()
        });
    }
    let total: f32 = heights.iter().sum();
    let position: f32 = heights.iter().take(scroll.line).sum::<f32>() + scroll.vertical;
    let furthest = (total - window).max(0.0);
    if position <= furthest {
        return;
    }
    let mut line = 0;
    let mut start = 0.0;
    while line + 1 < heights.len() && start + heights[line] <= furthest {
        start += heights[line];
        line += 1;
    }
    buffer.set_scroll(cosmic_text::Scroll {
        line,
        vertical: furthest - start,
        ..scroll
    });
}

fn pin_wrapped_scroll(editor: &mut cosmic_text::Editor<'static>) {
    let buffer = buffer_mut_from_editor(editor);
    let scroll = buffer.scroll();
    if buffer.wrap() != cosmic_text::Wrap::None && scroll.horizontal != 0.0 {
        buffer.set_scroll(cosmic_text::Scroll {
            horizontal: 0.0,
            ..scroll
        });
    }
}

/// Pulls the cursor and the selection back inside the buffer after a change
/// was replayed onto it.
///
/// `cosmic_text::Edit::apply_change` moves text without touching either (its
/// own source says "TODO: edit cursor if needed?"), so undoing an edit can
/// leave a selection addressing a column that no longer exists. The next
/// edit then splits a line outside a character boundary and cosmic-text
/// *panics* (`assertion failed: self.is_char_boundary(at)` in
/// `BufferLine::split_off`).
///
/// Found by the generated #1805 scenarios, from five ordinary actions:
/// indent, select, undo, then type. A stale selection is not a delta problem,
/// but a crash on the path this issue reports deltas from is one this adapter
/// has to close.
///
/// **Why the guard lives here.** The invariant belongs to whoever moves the
/// text, i.e. `apply_change`, and cosmic-text explicitly does not own it. That
/// code is an unvendored crates.io dependency (`cosmic-text 0.19`), so this
/// adapter -- the one iced layer that calls `apply_change`, immediately after
/// it -- is the lowest layer we can make truthful. If the fix is upstreamed,
/// this becomes a no-op rather than a divergence: it only ever moves a cursor
/// that is already outside the buffer.
fn clamp_cursors(editor: &mut cosmic_text::Editor<'static>) {
    let cursor = clamp_cursor(buffer_from_editor(editor), editor.cursor());

    editor.set_cursor(cursor);

    let selection = match editor.selection() {
        cosmic_text::Selection::None => cosmic_text::Selection::None,
        cosmic_text::Selection::Normal(cursor) => {
            cosmic_text::Selection::Normal(clamp_cursor(buffer_from_editor(editor), cursor))
        }
        cosmic_text::Selection::Line(cursor) => {
            cosmic_text::Selection::Line(clamp_cursor(buffer_from_editor(editor), cursor))
        }
        cosmic_text::Selection::Word(cursor) => {
            cosmic_text::Selection::Word(clamp_cursor(buffer_from_editor(editor), cursor))
        }
    };

    editor.set_selection(selection);
}

/// The nearest position inside `buffer` to `cursor`: an existing line, and a
/// character boundary within it.
fn clamp_cursor(buffer: &cosmic_text::Buffer, cursor: cosmic_text::Cursor) -> cosmic_text::Cursor {
    let line = cursor.line.min(buffer.lines.len().saturating_sub(1));
    let text = buffer.lines[line].text();
    let mut index = cursor.index.min(text.len());

    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }

    cosmic_text::Cursor {
        line,
        index,
        ..cursor
    }
}

fn position_le(left: Position, right: Position) -> bool {
    (left.line, left.index) <= (right.line, right.index)
}

/// Validate the whole batch before changing a byte. This makes malformed,
/// overlapping, or stale plans atomic no-ops instead of partially applying a
/// prefix and then discovering that a later range no longer addresses the
/// document it was planned against.
fn valid_replace_batch(editor: &cosmic_text::Editor<'static>, batch: &ReplaceBatch) -> bool {
    let buffer = buffer_from_editor(editor);
    let mut previous_end = None;

    !batch.replacements.is_empty()
        && batch.replacements.iter().all(|replacement| {
            let start = replacement.range.start;
            let end = replacement.range.end;
            let valid_position = |position: Position| {
                buffer.lines.get(position.line).is_some_and(|line| {
                    position.index <= line.text().len()
                        && line.text().is_char_boundary(position.index)
                })
            };
            let ordered = position_le(start, end)
                && previous_end.is_none_or(|previous| position_le(previous, start));
            previous_end = Some(end);

            valid_position(start) && valid_position(end) && ordered
        })
}

/// Apply a pre-validated batch from the end of the document to the beginning.
/// Later ranges therefore cannot shift the coordinates of earlier ones. All
/// deletes and inserts are captured by the single surrounding
/// `start_change`/`finish_change` pair and become one history entry.
fn apply_replace_batch(editor: &mut cosmic_text::Editor<'static>, batch: &ReplaceBatch) {
    for replacement in batch.replacements.iter().rev() {
        let start = cosmic_text::Cursor {
            line: replacement.range.start.line,
            index: replacement.range.start.index,
            affinity: cosmic_text::Affinity::Before,
        };
        let end = cosmic_text::Cursor {
            line: replacement.range.end.line,
            index: replacement.range.end.index,
            affinity: cosmic_text::Affinity::Before,
        };

        editor.set_selection(cosmic_text::Selection::None);
        editor.set_cursor(start);

        if start != end {
            editor.set_cursor(end);
            editor.set_selection(cosmic_text::Selection::Normal(start));
            let _ = editor.delete_selection();
        }

        if !replacement.text.is_empty() {
            editor.insert_string(&replacement.text, None);
        }
    }

    let cursor = batch.cursor_after;
    editor.set_cursor(cosmic_text::Cursor {
        line: cursor.position.line,
        index: cursor.position.index,
        affinity: cosmic_text::Affinity::Before,
    });
    editor.set_selection(
        cursor
            .selection
            .map_or(cosmic_text::Selection::None, |selection| {
                cosmic_text::Selection::Normal(cosmic_text::Cursor {
                    line: selection.line,
                    index: selection.index,
                    affinity: cosmic_text::Affinity::Before,
                })
            }),
    );
    clamp_cursors(editor);
}

/// Translates a finished `cosmic-text` change into the renderer-neutral
/// [`EditDelta`] the [`editor::Editor`] trait reports.
///
/// Item order is preserved: each item's cursors describe the buffer as the
/// previous item left it, so a caller replaying them onto its own copy of the
/// document lands on the same bytes. The only copying here is the changed text
/// itself -- the delta is `O(changed text)`, never `O(document)`.
fn to_delta(change: &cosmic_text::Change) -> Option<EditDelta> {
    EditDelta::new(change.items.iter().map(|item| EditItem {
        start: to_position(item.start),
        end: to_position(item.end),
        text: item.text.clone(),
        kind: if item.insert {
            EditKind::Insert
        } else {
            EditKind::Delete
        },
    }))
}

fn to_position(cursor: cosmic_text::Cursor) -> Position {
    Position {
        line: cursor.line,
        index: cursor.index,
    }
}

#[derive(Debug, Clone)]
struct EditorState {
    cursor: cosmic_text::Cursor,
    selection: cosmic_text::Selection,
}

impl EditorState {
    fn capture(editor: &cosmic_text::Editor<'static>) -> Self {
        Self {
            cursor: editor.cursor(),
            selection: editor.selection(),
        }
    }

    fn restore(self, editor: &mut cosmic_text::Editor<'static>) {
        editor.set_cursor(self.cursor);
        editor.set_selection(self.selection);
    }
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    change: cosmic_text::Change,
    before: EditorState,
    after: EditorState,
}

/// The undo steps an editor keeps (enzICED #1).
///
/// Every change owns its inserted and deleted text, so an unbounded history
/// retained a document-sized payload for each replace-all or large paste. The
/// oldest steps are forgotten first; the newest step is always kept, however
/// large, so the last edit can always be undone.
const MAX_HISTORY_STEPS: usize = 1_000;

/// The text, in bytes, the undo steps of one editor may retain together.
const MAX_HISTORY_BYTES: usize = 64 * 1024 * 1024;

#[derive(Default)]
struct History {
    changes: Vec<HistoryEntry>,
    current: usize,
    /// The text the retained changes own, in bytes.
    bytes: usize,
}

/// The text a change owns, in bytes.
fn change_bytes(change: &cosmic_text::Change) -> usize {
    change.items.iter().map(|item| item.text.len()).sum()
}

impl History {
    fn new() -> Self {
        Self::default()
    }

    fn undo(&mut self) -> Option<&HistoryEntry> {
        if self.current == 0 {
            return None;
        }

        self.current = self.current.saturating_sub(1);
        self.changes.get(self.current)
    }

    fn redo(&mut self) -> Option<&HistoryEntry> {
        if self.current >= self.changes.len() {
            return None;
        }

        let change = self.changes.get(self.current);
        self.current += 1;
        change
    }

    fn push(&mut self, change: HistoryEntry) {
        for redo in self.changes.drain(self.current..) {
            self.bytes -= change_bytes(&redo.change);
        }
        self.bytes += change_bytes(&change.change);
        if let Some(last) = self.changes.last_mut()
            && extends_typing(&last.change, &change.change)
        {
            let (run, next) = (&mut last.change.items[0], &change.change.items[0]);
            run.text.push_str(&next.text);
            run.end = next.end;
            last.after = change.after;
            return;
        }
        self.changes.push(change);
        self.current += 1;
        self.forget_oldest();
    }

    /// Forgets the oldest steps until the history is within its bounds.
    fn forget_oldest(&mut self) {
        let mut forgotten = 0;

        while self.changes.len() - forgotten > 1
            && (self.changes.len() - forgotten > MAX_HISTORY_STEPS
                || self.bytes > MAX_HISTORY_BYTES)
        {
            self.bytes -= change_bytes(&self.changes[forgotten].change);
            forgotten += 1;
        }

        if forgotten > 0 {
            drop(self.changes.drain(..forgotten));
            self.current -= forgotten;
        }
    }
}

/// Whether `next` continues the typing in `last`, so both undo as one step.
///
/// A run is one inserted character after another, each where the previous
/// ended. It breaks at a line break and where a word ends, so an undo takes
/// back the last word typed; replacing a selection, a paste or a deletion is
/// a step of its own.
fn extends_typing(last: &cosmic_text::Change, next: &cosmic_text::Change) -> bool {
    let ([run], [typed]) = (last.items.as_slice(), next.items.as_slice()) else {
        return false;
    };
    let mut chars = typed.text.chars();
    let (Some(character), None) = (chars.next(), chars.next()) else {
        return false;
    };
    let word_ends = character.is_whitespace()
        && run
            .text
            .chars()
            .next_back()
            .is_some_and(|previous| !previous.is_whitespace());
    run.insert
        && typed.insert
        && character != '\n'
        && !run.text.contains('\n')
        && !word_ends
        && run.end.line == typed.start.line
        && run.end.index == typed.start.index
}

/// Soft cap on `pending_edits` before the overflow fallback fires
/// (enzUI-ICED #2802). 8_192 entries * 24 B per entry ≈ 192 KiB, chosen to
/// absorb any realistic burst between two draws (interactive typing produces
/// one descriptor per action; paste/undo one per contiguous `EditItem`).
const MAX_PENDING_EDITS: usize = 8_192;

/// Distils one `EditDelta`'s items into ordered
/// [`LineEdit`](crate::core::text::LineEdit)
/// descriptors (enzUI-ICED #2802).
///
/// Each item's `text` includes the line endings that the buffer actually
/// stored, so counting `\n` gives the number of new line breaks the item
/// added or removed. The output is appended in the order the items apply,
/// which is the coordinate space each subsequent item was authored in.
fn push_line_edits(delta: &EditDelta, out: &mut Vec<LineEdit>) {
    // Reserve the exact incoming count so `push` inside the loop never
    // grows capacity by doubling (enzUI-ICED #2802). The perform-side
    // preflight has already established `out.len() + items.len() <=
    // MAX_PENDING_EDITS`, so this keeps `out.capacity() <=
    // MAX_PENDING_EDITS` too.
    out.reserve_exact(delta.items().len());
    for item in delta.items() {
        let at = item.start.line;
        let newlines = item.text.matches('\n').count();
        let edit = match item.kind {
            EditKind::Insert => LineEdit {
                at,
                removed: 1,
                inserted: 1 + newlines,
            },
            EditKind::Delete => LineEdit {
                at,
                removed: 1 + newlines,
                inserted: 1,
            },
        };
        out.push(edit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::text::Editor as _;

    fn layout(editor: &mut Editor, width: f32) {
        editor.update(
            Size::new(width, 80.0),
            Font::default(),
            Pixels(16.0),
            LineHeight::Relative(1.25),
            Wrapping::Word,
            Alignment::Default,
            None,
            &mut crate::core::text::parser::PlainText,
        );
    }

    /// Names the given interior ranges of every line, so a decoration can
    /// never cover a whole line by accident.
    struct DecorationHighlighter {
        ranges: Vec<Range<usize>>,
        current_line: usize,
    }

    impl Parser for DecorationHighlighter {
        type Settings = Vec<Range<usize>>;
        type Output = ();
        type Iterator<'a> = std::vec::IntoIter<(Range<usize>, ())>;

        fn new(settings: &Self::Settings) -> Self {
            Self {
                ranges: settings.clone(),
                current_line: 0,
            }
        }

        fn update(&mut self, new_settings: &Self::Settings) {
            self.ranges = new_settings.clone();
            self.current_line = 0;
        }

        fn change_line(&mut self, line: usize) {
            self.current_line = self.current_line.min(line);
        }

        fn parse_line(&mut self, _line: &str) -> Self::Iterator<'_> {
            self.current_line += 1;

            self.ranges
                .iter()
                .map(|range| (range.clone(), ()))
                .collect::<Vec<_>>()
                .into_iter()
        }

        fn current_line(&self) -> usize {
            self.current_line
        }
    }

    fn decorate(editor: &mut Editor, ranges: &[Range<usize>], format: highlighter::Style) {
        let mut highlighter = DecorationHighlighter::new(&ranges.to_vec());

        editor.highlight(Font::default(), &mut highlighter, |()| format);
    }

    fn selection_rectangles(editor: &Editor) -> Vec<Rectangle> {
        match editor.selection() {
            Selection::Range(regions) => regions,
            Selection::Caret(position) => vec![Rectangle::new(position, Size::new(0.0, 0.0))],
        }
    }

    fn revision(editor: &Editor) -> Arc<()> {
        editor.internal().revision.clone()
    }

    fn unchanged(editor: &Editor, revision: &Arc<()>) -> bool {
        Arc::ptr_eq(&editor.internal().revision, revision)
    }

    fn align_lines(editor: &mut Editor, alignment: Alignment, width: f32) {
        editor.set_line_alignment(&|_index| alignment);
        layout(editor, width);
    }

    fn caret_x(editor: &Editor) -> f32 {
        match editor.selection() {
            Selection::Caret(position) => position.x,
            Selection::Range(regions) => regions
                .first()
                .map(|region| region.x)
                .expect("a range selection has a region"),
        }
    }

    #[test]
    fn bidi_selection_covers_only_the_selected_visual_clusters() {
        for (text, selected) in [
            ("abc אבג 123 مرحبا xyz", "حبا xyz"),
            ("שלום עולם", "לום"),
            ("abc אבג xyz", "bc אב"),
        ] {
            let mut editor = Editor::with_text(text);
            layout(&mut editor, 600.0);
            let start = text.find(selected).unwrap();
            let end = start + selected.len();
            let spans = editor.highlight_ranges(&[(
                editor::Position {
                    line: 0,
                    index: start,
                },
                editor::Position {
                    line: 0,
                    index: end,
                },
            )]);
            let internal = editor.internal();
            let buffer = buffer_from_editor(&internal.editor);
            let run = buffer.layout_runs().next().unwrap();
            assert!(!spans[0].is_empty());
            for glyph in run.glyphs.iter().filter(|g| g.w > 0.0) {
                let x = (glyph.x + glyph.w / 2.0) / internal.hint_factor;
                assert_eq!(
                    spans[0].iter().any(|r| r.x <= x && x < r.x + r.width),
                    glyph.start < end && glyph.end > start,
                    "{text} at byte {}: {:?}",
                    glyph.start,
                    spans[0]
                );
            }
        }
    }

    // An empty row carries no glyph to read a position off, so its caret can
    // only come from the row's own recorded shift.
    // The hit test reads absolute glyph positions and the caret is summed from
    // the row's origin: two paths to the same point, which only agree if both
    // account for the shift.
    fn first_glyph_x(editor: &Editor) -> Option<f32> {
        let internal = editor.internal();
        let buffer = buffer_from_editor(&internal.editor);

        buffer
            .layout_runs()
            .next()
            .and_then(|run| run.glyphs.first().map(|glyph| glyph.x))
    }

    /// `(text_size, line_height_relative)` pairs whose product spans the cases
    /// that matter: `14.0 * 1.3` and `13.0 * 1.3` are not representable in
    /// `f32` (18.199999 and 16.900002), `16.0 * 1.25` is exact. The bug this
    /// fixture set exists for is an exact-divisibility condition, so a single
    /// line height could pass by luck.
    const METRICS: [(f32, f32); 3] = [(14.0, 1.3), (13.0, 1.3), (16.0, 1.25)];

    /// A highlighter that records every line it is asked to highlight and never
    /// advances, so one `highlight` call reports the whole visible window.
    #[derive(Default)]
    struct Recorder {
        seen: Vec<String>,
    }

    impl Parser for Recorder {
        type Settings = ();
        type Output = ();
        type Iterator<'a> = std::iter::Empty<(std::ops::Range<usize>, ())>;

        fn new(_settings: &()) -> Self {
            Self::default()
        }

        fn update(&mut self, _new_settings: &()) {}

        fn change_line(&mut self, _line: usize) {}

        fn parse_line(&mut self, line: &str) -> Self::Iterator<'_> {
            self.seen.push(line.to_owned());
            std::iter::empty()
        }

        fn current_line(&self) -> usize {
            0
        }
    }

    /// A highlighter whose lines are independent, like enzUI's editor
    /// tokenizer. It records direct seeks so a cursor jump to EOF cannot pass
    /// by merely returning no highlight spans.
    #[derive(Default)]
    struct IndependentRecorder {
        current_line: usize,
        seen: Vec<String>,
        seeks: Vec<usize>,
    }

    impl Parser for IndependentRecorder {
        type Settings = ();
        type Output = ();
        type Iterator<'a> = std::iter::Empty<(std::ops::Range<usize>, ())>;

        fn new(_settings: &()) -> Self {
            Self::default()
        }

        fn update(&mut self, _new_settings: &()) {}

        fn change_line(&mut self, line: usize) {
            self.current_line = self.current_line.min(line);
        }

        fn parse_line(&mut self, line: &str) -> Self::Iterator<'_> {
            self.seen.push(line.to_owned());
            self.current_line += 1;
            std::iter::empty()
        }

        fn current_line(&self) -> usize {
            self.current_line
        }

        fn seek_line(&mut self, line: usize) -> bool {
            self.current_line = line;
            self.seeks.push(line);
            true
        }
    }

    fn document(lines: usize) -> String {
        (0..lines)
            .map(|i| format!("line {i} of the document"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn sized(editor: &mut Editor, height: f32) {
        editor.update(
            Size::new(400.0, height),
            Font::default(),
            Pixels(13.0),
            LineHeight::Relative(1.3),
            Wrapping::Word,
            Alignment::Default,
            None,
            &mut crate::core::text::parser::PlainText,
        );
    }

    /// Lays out `text` in a `height` tall viewport and returns how many lines
    /// `highlight` fed the highlighter, i.e. `last_visible_line + 1`.
    fn highlighted_lines(text: &str, height: f32, size: f32, relative: f32) -> usize {
        let mut editor = Editor::with_text(text);
        let mut highlighter = Recorder::default();

        editor.update(
            Size::new(600.0, height),
            Font::default(),
            Pixels(size),
            LineHeight::Relative(relative),
            Wrapping::Word,
            Alignment::Default,
            None,
            &mut highlighter,
        );

        editor.highlight(Font::default(), &mut highlighter, |_| {
            highlighter::Style::default()
        });

        highlighter.seen.len()
    }

    fn draw_highlight<H: Parser>(editor: &mut Editor, highlighter: &mut H) -> instrument::Counters {
        let ((), counters) = measured(|| {
            editor.highlight(Font::default(), highlighter, |_| {
                highlighter::Style::default()
            });
        });

        counters
    }

    /// enzUI-ICED #1552: a viewport whose height is an exact multiple of the
    /// line height used to panic with "Line layout should be cached", because
    /// the `ceil()` row window overran the lines `shape_until_scroll` laid out
    /// by one. A user resizing a window by one pixel with a long file open hit
    /// it in a real binary.
    #[test]
    fn highlighting_tracks_visible_rows_across_line_boundaries() {
        let text = document(200);

        for (size, relative) in METRICS {
            let line_height = size * relative;
            for rows in [7_usize, 29, 45, 58] {
                let exact = rows as f32 * line_height;
                for (height, expected) in
                    [(exact - 1.0, rows), (exact, rows), (exact + 1.0, rows + 1)]
                {
                    assert_eq!(
                        highlighted_lines(&text, height, size, relative),
                        expected,
                        "viewport {height}, text size {size}, line height {line_height}"
                    );
                }
            }
        }
    }

    // ---------------------------------------------------------------------
    // enzUI-ICED #1803: viewport-bounded selection paint and scroll metrics.
    // ---------------------------------------------------------------------

    /// The viewport every #1803 fixture is laid out in: 80 px tall, 16 px text
    /// on 1.25 relative line height, i.e. 20 px rows and a four-row window.
    const ROWS: usize = 4;
    const ROW_HEIGHT: f32 = 20.0;

    /// A per-frame work budget. Four visible rows can need one quad each, plus
    /// the row partially scrolled in at either edge; anything beyond that is
    /// work the viewport cannot show.
    const BUDGET: u64 = (ROWS + 2) as u64;

    /// A deterministic multi-line fixture: 100 000 lines, ~2.4 MiB.
    fn huge_document() -> String {
        document(100_000)
    }

    /// A generated 40 MiB many-line document for the ignored release probe.
    fn forty_mib_document() -> String {
        const LINE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n";
        const BYTES: usize = 40 * 1024 * 1024;

        LINE.repeat(BYTES.div_ceil(LINE.len()))
    }

    /// The same size, but multibyte: byte indices and glyph counts diverge, so a
    /// row-range or byte-range slice that is off by a character panics here
    /// rather than silently painting the wrong run.
    fn huge_multibyte_document(lines: usize) -> String {
        (0..lines)
            .map(|i| format!("ligne {i} — Ünïcødé ✓ 日本語のテキスト"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn measured<T>(f: impl FnOnce() -> T) -> (T, instrument::Counters) {
        let before = instrument::counters();
        let value = f();

        (value, instrument::counters().since(before))
    }

    fn assert_prepared_pointer_does_no_cosmic_discovery(text: &str, label: &str) {
        let mut editor = Editor::with_text(text);
        layout(&mut editor, 300.0);

        for action in [
            Action::Click(
                Point::new(40.0, 10.0),
                crate::core::mouse::click::Kind::Single,
            ),
            Action::Drag(Point::new(120.0, 60.0)),
        ] {
            let action_name = format!("{action:?}");
            let (_, counters) = measured(|| editor.perform(action));

            assert_eq!(
                counters.cosmic_dirty_scan_calls, 0,
                "{label} {action_name} started cosmic dirty discovery: {counters:?}"
            );
            assert_eq!(
                counters.cosmic_dirty_lines_inspected, 0,
                "{label} {action_name} inspected logical lines for dirtiness: {counters:?}"
            );
            assert_eq!(
                counters.cosmic_shape_calls, 0,
                "{label} {action_name} redundantly entered cosmic shaping: {counters:?}"
            );
            assert_eq!(
                counters.cosmic_lines_shaped, 0,
                "{label} {action_name} rebuilt already-visible layout: {counters:?}"
            );
            assert_eq!(
                counters.logical_lines_visited, 0,
                "{label} {action_name} redundantly revisited the scroll index: {counters:?}"
            );
            assert_eq!(
                counters.visual_rows_shaped, 0,
                "{label} {action_name} traversed wrapped rows: {counters:?}"
            );
            assert_eq!(
                counters.scroll_index_updates, 0,
                "{label} {action_name} rewrote unchanged index entries: {counters:?}"
            );
        }

        assert!(
            matches!(editor.selection(), Selection::Range(_)),
            "the prepared drag must still create a selection"
        );
    }

    /// Pointer hit-testing is a read of the prepared viewport, not a request to
    /// rediscover dirty state. The exact zero remains flat across three orders
    /// of magnitude and a single enormous wrapped line.
    #[test]
    fn in_bounds_pointer_actions_skip_cosmic_dirty_discovery_and_reshaping_1809() {
        assert_prepared_pointer_does_no_cosmic_discovery(&document(1_000), "1k lines");
        assert_prepared_pointer_does_no_cosmic_discovery(&huge_document(), "100k lines");
        assert_prepared_pointer_does_no_cosmic_discovery(
            &"wrap this mixed אבג é paragraph across many rows ".repeat(20_000),
            "one huge wrapped line",
        );

        // Outside the prepared rectangle we deliberately retain the old path:
        // repeated drags below the viewport reveal later rows and autoscroll.
        let mut editor = Editor::with_text(&document(200));
        layout(&mut editor, 300.0);
        let _ = editor.perform(Action::Click(
            Point::new(40.0, 10.0),
            crate::core::mouse::click::Kind::Single,
        ));
        let before = editor.scroll_metrics().offset.y;
        let (_, outside) = measured(|| {
            for _ in 0..4 {
                let _ = editor.perform(Action::Drag(Point::new(40.0, 100.0)));
            }
        });
        let after = editor.scroll_metrics().offset.y;

        assert!(
            outside.cosmic_shape_calls > 0,
            "an out-of-bounds drag must retain conservative shaping: {outside:?}"
        );
        assert!(
            after > before,
            "repeated below-viewport drag must autoscroll: {before} -> {after}"
        );
    }

    /// The prepared rectangle is *inset*, and the inset is the part that rots
    /// silently: a caret landing against the right edge still wants
    /// `shape_until_cursor`'s horizontal nudge, and a hit anywhere in a
    /// partially visible bottom row still wants its whole-row reveal. Both far
    /// edges must keep the conservative path, and the interior must still skip
    /// it — without the interior control an always-conservative editor would
    /// pass this test.
    #[test]
    fn pointer_actions_on_the_viewport_edge_keep_the_conservative_path_1809() {
        // `layout` gives the editor 300 x 80 bounds (four 20 px rows).
        let mut editor = Editor::with_text(&document(200));
        layout(&mut editor, 300.0);

        let (_, interior) = measured(|| {
            editor.perform(Action::Click(
                Point::new(150.0, 40.0),
                crate::core::mouse::click::Kind::Single,
            ))
        });

        assert_eq!(
            interior.cosmic_shape_calls, 0,
            "an interior click must still use the prepared layout: {interior:?}"
        );

        for (label, position) in [
            ("right edge", Point::new(299.0, 40.0)),
            ("bottom row", Point::new(150.0, 61.0)),
            ("bottom edge", Point::new(150.0, 79.0)),
            ("bottom-right corner", Point::new(299.0, 79.0)),
        ] {
            let (_, counters) = measured(|| {
                editor.perform(Action::Click(
                    position,
                    crate::core::mouse::click::Kind::Single,
                ))
            });

            assert!(
                counters.cosmic_shape_calls > 0,
                "a click on the {label} must keep the conservative \
                 reveal path: {counters:?}"
            );
        }
    }

    /// The vertical inset is a whole row, and this is the case a two-pixel
    /// margin got wrong: iced sizes the buffer to the exact widget bounds, so
    /// a viewport that is not a whole number of rows ends in a row the user can
    /// only half see. `shape_until_cursor` scrolls that row into view, so a
    /// click on it must NOT take the prepared path — anywhere on it, not just
    /// in its last two pixels.
    #[test]
    fn a_click_on_a_partially_visible_bottom_row_still_reveals_it_1809() {
        // 70 px of viewport at a 20 px row height: rows 1-3 are whole and the
        // fourth is half visible (60.0 ..= 70.0 of an 80 px row band).
        let mut editor = Editor::with_text(&document(200));
        editor.update(
            Size::new(300.0, 70.0),
            Font::default(),
            Pixels(16.0),
            LineHeight::Relative(1.25),
            Wrapping::Word,
            Alignment::Default,
            None,
            &mut crate::core::text::parser::PlainText,
        );

        let (_, whole_row) = measured(|| {
            editor.perform(Action::Click(
                Point::new(150.0, 45.0),
                crate::core::mouse::click::Kind::Single,
            ))
        });
        assert_eq!(
            whole_row.cosmic_shape_calls, 0,
            "a click on the last WHOLE row must still use the prepared \
             layout, or this test would pass on an always-conservative \
             editor: {whole_row:?}"
        );

        // 65.0 is inside the half-visible row and more than two pixels from the
        // bottom edge: the old caret-sized margin called this "prepared".
        let scroll_before = editor.scroll_metrics().offset.y;
        let (_, partial_row) = measured(|| {
            editor.perform(Action::Click(
                Point::new(150.0, 65.0),
                crate::core::mouse::click::Kind::Single,
            ))
        });

        assert!(
            partial_row.cosmic_shape_calls > 0,
            "a click inside the partially visible bottom row must keep the \
             conservative reveal path: {partial_row:?}"
        );
        assert!(
            editor.scroll_metrics().offset.y > scroll_before,
            "the conservative path must actually reveal the half-visible row \
             (offset stayed at {scroll_before})"
        );
    }

    /// enzUI-ICED #1804: the two halves of the encapsulation contract.
    ///
    /// A buffer whose `lines` are public keeps discovering an *offscreen-above*
    /// mutation by scanning, because its global geometry depends on that line
    /// and nobody promised otherwise. A buffer whose owner promised
    /// encapsulation is not scanned at all -- and announcing the same
    /// offscreen-above mutation gets the same redraw, so the promise buys
    /// bounded cost without trading away global correctness.
    #[test]
    fn encapsulated_lines_replace_discovery_without_losing_offscreen_geometry_1804() {
        let mut font_system = text::font_system().write().expect("Write font system");

        let build = |font_system: &mut cosmic_text::FontSystem| {
            let mut buffer = cosmic_text::Buffer::new_empty(cosmic_text::Metrics::new(16.0, 20.0));
            buffer.set_size(Some(200.0), Some(60.0));
            buffer.set_wrap(cosmic_text::Wrap::Word);
            buffer.set_text(
                &document(60),
                &cosmic_text::Attrs::new(),
                cosmic_text::Shaping::Advanced,
                None,
            );
            buffer.shape_until_scroll(font_system, false);
            let _ = buffer.line_layout(font_system, 0).expect("line 0 lays out");
            let mut scroll = buffer.scroll();
            scroll.line = 55;
            buffer.set_scroll(scroll);
            buffer.shape_until_scroll(font_system, false);
            buffer.set_redraw(false);
            buffer
        };
        let rewrite_line_0 = |buffer: &mut cosmic_text::Buffer| {
            let long = "word ".repeat(60);
            let changed = buffer.lines[0].set_text(
                &long,
                cosmic_text::LineEnding::Lf,
                cosmic_text::AttrsList::new(&cosmic_text::Attrs::new()),
            );
            assert!(changed, "the fixture must actually rewrite line 0");
        };

        // The public contract: found by searching, and reported.
        let mut public = build(font_system.raw());
        rewrite_line_0(&mut public);
        cosmic_text::instrument::reset();
        public.shape_until_scroll(font_system.raw(), false);
        let scanned = cosmic_text::instrument::counters();
        assert!(
            public.redraw(),
            "a public buffer must still report an offscreen-above mutation"
        );
        assert!(
            scanned.dirty_lines_inspected > 0,
            "the public path must keep discovering it: {scanned:?}"
        );

        // The encapsulated contract: announced, not searched -- and a frame
        // with no mutation at all inspects nothing.
        let mut owned = build(font_system.raw());
        owned.set_lines_encapsulated(true);
        cosmic_text::instrument::reset();
        owned.shape_until_scroll(font_system.raw(), false);
        let quiet = cosmic_text::instrument::counters();
        assert_eq!(
            quiet.dirty_lines_inspected, 0,
            "an encapsulated buffer must not read the document to look for \
             changes it is told about: {quiet:?}"
        );
        assert!(
            !owned.redraw(),
            "nothing changed, so nothing is due: {quiet:?}"
        );

        rewrite_line_0(&mut owned);
        owned.note_encapsulated_line_mutation();
        cosmic_text::instrument::reset();
        owned.shape_until_scroll(font_system.raw(), false);
        let announced = cosmic_text::instrument::counters();
        assert!(
            owned.redraw(),
            "an announced offscreen-above mutation must be reported exactly \
             like a discovered one"
        );
        assert_eq!(
            announced.dirty_lines_inspected, 0,
            "announcing must not fall back to scanning: {announced:?}"
        );
    }

    /// The fast owner contract does not weaken the ordinary cosmic-text API:
    /// a caller that directly invalidates a public line and then uses the
    /// conservative shaping entry point still gets that line rebuilt.
    #[test]
    fn direct_buffer_line_invalidation_is_still_discovered_and_reshaped_1809() {
        let mut font_system = text::font_system().write().expect("Write font system");
        let mut buffer = cosmic_text::Buffer::new_empty(cosmic_text::Metrics::new(16.0, 20.0));
        buffer.set_size(Some(300.0), Some(80.0));
        buffer.set_text(
            "externally invalidated\nsecond line",
            &cosmic_text::Attrs::new(),
            cosmic_text::Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(font_system.raw(), false);
        assert!(buffer.lines[0].layout_opt().is_some());

        buffer.lines[0].reset_shaping();
        assert!(buffer.lines[0].layout_opt().is_none());
        cosmic_text::instrument::reset();
        buffer.shape_until_scroll(font_system.raw(), false);
        let counters = cosmic_text::instrument::counters();

        assert_eq!(counters.dirty_scan_calls, 1, "{counters:?}");
        assert_eq!(
            counters.dirty_lines_inspected, 1,
            "discovery should stop on the externally invalidated first line: {counters:?}"
        );
        assert_eq!(counters.lines_shaped, 1, "{counters:?}");
        assert!(
            buffer.lines[0].layout_opt().is_some(),
            "external invalidation must be rebuilt by the conservative API"
        );

        // A real layout mutation is reported separately from discovery and
        // from cache rebuilds, so metrics/font/wrap regressions are visible.
        cosmic_text::instrument::reset();
        buffer.set_size(Some(240.0), Some(80.0));
        buffer.shape_until_scroll(font_system.raw(), false);
        let relayout = cosmic_text::instrument::counters();
        assert_eq!(relayout.dirty_lines_inspected, 0, "{relayout:?}");
        assert_eq!(relayout.layouts_invalidated, 2, "{relayout:?}");
        assert_eq!(relayout.lines_shaped, 2, "{relayout:?}");
    }

    fn regions(editor: &Editor) -> Vec<Rectangle> {
        match editor.selection() {
            Selection::Range(regions) => regions,
            Selection::Caret(point) => {
                panic!("expected a selection range, got a caret at {point:?}")
            }
        }
    }

    /// Every rectangle a frame paints has to intersect the text bounds; the
    /// widget clips to them, so a quad outside is work that produced no pixel.
    fn assert_inside_viewport(regions: &[Rectangle], what: &str) {
        for region in regions {
            assert!(
                region.y + region.height > -ROW_HEIGHT && region.y < 80.0 + ROW_HEIGHT,
                "{what}: quad {region:?} lies outside the 80 px viewport"
            );
        }
    }

    fn history_entry(text: String) -> HistoryEntry {
        let state = EditorState {
            cursor: cosmic_text::Cursor::new(0, 0),
            selection: cosmic_text::Selection::None,
        };

        HistoryEntry {
            change: cosmic_text::Change {
                items: vec![cosmic_text::ChangeItem {
                    start: cosmic_text::Cursor::new(0, 0),
                    end: cosmic_text::Cursor::new(0, text.len()),
                    text,
                    insert: false,
                }],
            },
            before: state.clone(),
            after: state,
        }
    }

    /// Measured entries the sparse index is currently storing.
    fn measured_entries(editor: &Editor) -> usize {
        editor
            .0
            .as_ref()
            .expect("editor is initialized")
            .scroll_index
            .as_ref()
            .map_or(0, ScrollIndex::measured_len)
    }

    /// A many-logical-line fixture whose every line wraps into several visual
    /// rows at the 300 px test width, so an offscreen line's one-row estimate
    /// is a genuine *under*-estimate that only becomes exact once visited --
    /// the case a single huge line (exact after one layout) cannot exercise.
    fn wrapped_document(lines: usize) -> String {
        (0..lines)
            .map(|i| {
                format!(
                    "paragraph {i}: {}",
                    "lorem ipsum dolor sit amet consectetur adipiscing elit ".repeat(4)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Resident set size of this process, in MiB.
    fn rss_mib() -> f64 {
        let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
        let pages: f64 = statm
            .split_whitespace()
            .nth(1)
            .and_then(|field| field.parse().ok())
            .unwrap_or(0.0);

        pages * 4096.0 / (1024.0 * 1024.0)
    }

    fn percentile(samples: &mut [f64], p: f64) -> f64 {
        samples.sort_by(f64::total_cmp);

        let index = ((samples.len() as f64 - 1.0) * p).round() as usize;

        samples[index]
    }

    // ---------------------------------------------------------------------
    // enzUI-ICED #1805: exact edit deltas out of `perform`.
    // ---------------------------------------------------------------------

    /// The text an [`Editor`] holds, joined exactly the way
    /// `iced_widget::text_editor::Content::text` joins it (each line with its
    /// own ending, an interior `None` ending falling back to the default).
    /// This is the O(document) flattening #1805 exists to make unnecessary; the
    /// tests use it as the independent oracle the deltas are compared against.
    fn flatten(editor: &Editor) -> String {
        let lines = editor.line_count();
        let mut contents = String::new();

        for index in 0..lines {
            let line = editor.line(index).expect("line index is in range");

            contents.push_str(&line.text);

            if index + 1 < lines {
                contents.push_str(if line.ending == editor::LineEnding::None {
                    editor::LineEnding::default().as_str()
                } else {
                    line.ending.as_str()
                });
            }
        }

        contents
    }

    /// A caller's own copy of the document, maintained *only* from the deltas
    /// `perform` returns -- i.e. exactly what an app that cannot afford
    /// `flatten` per keystroke would keep.
    struct Mirror {
        text: String,
        deltas: usize,
        inserted: usize,
        deleted: usize,
        bytes: usize,
    }

    impl Mirror {
        fn new(text: &str) -> Self {
            Self {
                text: text.to_owned(),
                deltas: 0,
                inserted: 0,
                deleted: 0,
                bytes: 0,
            }
        }

        /// [`Mirror::perform`] where the returned delta is not what the caller
        /// is asserting on -- the byte identity check inside still runs.
        fn step(&mut self, editor: &mut Editor, action: Action) {
            let _ = self.perform(editor, action);
        }

        /// Performs `action`, replays whatever delta came back onto the mirror,
        /// and proves the mirror is byte-identical to the editor afterwards.
        fn perform(&mut self, editor: &mut Editor, action: Action) -> Option<EditDelta> {
            let before = instrument::counters();
            let delta = editor.perform(action.clone());
            let counted = instrument::counters().since(before);

            assert_eq!(
                counted.delta_bytes_returned as usize,
                delta.as_ref().map_or(0, EditDelta::bytes),
                "the instrumented delta size must be the delta actually \
                 returned by {action:?}"
            );
            assert_eq!(
                counted.delta_items_returned as usize,
                delta.as_ref().map_or(0, |delta| delta.items().len()),
                "the instrumented item count must match {action:?}"
            );

            if !action.is_edit() {
                assert!(
                    delta.is_none(),
                    "{action:?} changes no text, so it must return no delta: \
                     {delta:?}"
                );
            }

            if let Some(delta) = &delta {
                self.deltas += 1;
                self.bytes += delta.bytes();

                for item in delta.items() {
                    match item.kind {
                        EditKind::Insert => self.inserted += 1,
                        EditKind::Delete => self.deleted += 1,
                    }
                }

                assert!(
                    delta.apply(&mut self.text),
                    "the delta of {action:?} does not address the document it \
                     was produced from: {delta:?}"
                );
            }

            let editor_text = flatten(editor);

            assert_eq!(
                self.text, editor_text,
                "after {action:?} the delta-maintained copy diverged from the \
                 editor (delta: {delta:?})"
            );

            delta
        }
    }

    /// A deterministic 64-bit stream: the scenarios have to be reproducible
    /// from their seed, or a failure cannot be re-run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            // SplitMix64.
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next() % bound as u64) as usize
        }

        fn pick<'a, T>(&mut self, options: &'a [T]) -> &'a T {
            &options[self.below(options.len())]
        }
    }

    /// Characters whose bytes, chars and graphemes all disagree: ASCII, a
    /// two-byte letter, a combining mark that extends the *previous* grapheme,
    /// a CJK ideograph and an astral-plane emoji.
    const CHARS: [char; 10] = ['a', 'Z', ' ', '\t', 'é', '\u{0301}', '日', '✓', '🌍', '\n'];

    /// The pastes the generated scenarios use. They are LF-normalized on
    /// purpose: an [`EditItem`] addresses a line and a column, and a flattened
    /// document that puts an LF line straight before a CR one does not have a
    /// unique line structure (see [`EditDelta::apply`]). Exactness over every
    /// line ending is proven separately, on fixtures that stay unambiguous, by
    /// `pasting_line_endings_reports_the_exact_bytes`.
    const LF_PASTES: [&str; 5] = [
        "plain",
        "lf\nlf",
        "several\nlines\nat\nonce",
        "e\u{0301}\u{0301} \u{1F469}\u{200D}\u{1F467} \u{1F1E6}\u{1F1F7}",
        "\ttabbed\n\tlines\n",
    ];

    /// Pastes that carry every line ending cosmic-text knows about, plus
    /// multi-codepoint graphemes.
    const PASTES: [&str; 8] = [
        "plain",
        "lf\nlf",
        "crlf\r\ncrlf",
        "cr\rcr",
        "lfcr\n\rlfcr",
        "mixed\nx\r\ny\rz",
        "e\u{0301}\u{0301} \u{1F469}\u{200D}\u{1F467} \u{1F1E6}\u{1F1F7}",
        "\ttabbed\n\tlines\n",
    ];

    fn generated_actions(seed: u64, count: usize) -> Vec<Action> {
        let mut rng = Rng(seed);

        (0..count)
            .map(|_| match rng.below(20) {
                0..=4 => Action::Edit(Edit::Insert(*rng.pick(&CHARS))),
                5 => Action::Edit(Edit::Paste(Arc::new((*rng.pick(&LF_PASTES)).to_owned()))),
                6 => Action::Edit(Edit::Enter),
                7 => Action::Edit(Edit::Indent),
                8 => Action::Edit(Edit::Unindent),
                9 => Action::Edit(Edit::Backspace),
                10 => Action::Edit(Edit::Delete),
                11 => Action::Edit(Edit::Undo),
                12 => Action::Edit(Edit::Redo),
                13 => Action::Move(*rng.pick(&MOTIONS)),
                14 => Action::Select(*rng.pick(&MOTIONS)),
                15 => Action::SelectWord,
                16 => Action::SelectLine,
                17 => Action::Click(
                    Point::new(rng.below(300) as f32, rng.below(80) as f32),
                    crate::core::mouse::click::Kind::Single,
                ),
                18 => Action::Drag(Point::new(rng.below(300) as f32, rng.below(80) as f32)),
                _ => Action::Scroll {
                    lines: rng.below(7) as i32 - 3,
                },
            })
            .collect()
    }

    const MOTIONS: [Motion; 10] = [
        Motion::Left,
        Motion::Right,
        Motion::Up,
        Motion::Down,
        Motion::WordLeft,
        Motion::WordRight,
        Motion::Home,
        Motion::End,
        Motion::DocumentStart,
        Motion::DocumentEnd,
    ];

    /// Replacing a selection that spans lines is the multi-item case: one
    /// delete of the whole range, then one insert -- in that order, with the
    /// insert positioned in the document the delete left behind.
    #[test]
    fn replacing_a_cross_line_selection_returns_an_ordered_delete_and_insert() {
        let mut editor = Editor::with_text("alpha\nbeta\ngamma\ndelta");
        layout(&mut editor, 300.0);
        let mut mirror = Mirror::new("alpha\nbeta\ngamma\ndelta");

        editor.move_to(Cursor {
            position: Position { line: 2, index: 3 },
            selection: Some(Position { line: 0, index: 2 }),
        });

        let delta = mirror
            .perform(&mut editor, Action::Edit(Edit::Insert('!')))
            .expect("replacing a selection is an edit");

        let items = delta.items();

        assert_eq!(items.len(), 2, "delete then insert: {items:?}");
        assert_eq!(items[0].kind, EditKind::Delete);
        assert_eq!(items[0].start, Position { line: 0, index: 2 });
        assert_eq!(items[0].end, Position { line: 2, index: 3 });
        assert_eq!(items[0].text, "pha\nbeta\ngam");
        assert_eq!(items[1].kind, EditKind::Insert);
        assert_eq!(items[1].text, "!");
        assert_eq!(mirror.text, "al!ma\ndelta");
        assert_eq!(delta.bytes(), "pha\nbeta\ngam".len() + 1);
    }

    #[test]
    fn undo_and_redo_report_the_change_they_applied() {
        let text = "alpha\nbeta";
        let mut editor = Editor::with_text(text);
        layout(&mut editor, 300.0);
        let mut mirror = Mirror::new(text);

        mirror.step(&mut editor, Action::Move(Motion::DocumentEnd));

        for character in "XYZ".chars() {
            mirror.step(&mut editor, Action::Edit(Edit::Insert(character)));
        }

        mirror.step(
            &mut editor,
            Action::Edit(Edit::Paste(Arc::new("one\ntwo".to_owned()))),
        );

        editor.move_to(Cursor {
            position: Position { line: 1, index: 3 },
            selection: Some(Position { line: 0, index: 1 }),
        });
        mirror.step(&mut editor, Action::Edit(Edit::Backspace));

        // Undo everything, then redo everything: the mirror is checked after
        // every single step, so any reversal error shows up immediately.
        let mut undos = 0;

        while let Some(delta) = mirror.perform(&mut editor, Action::Edit(Edit::Undo)) {
            assert!(!delta.items().is_empty());
            undos += 1;

            assert!(undos < 20, "undo is not draining the history");
        }

        assert_eq!(
            undos, 3,
            "one undo for the typed run, the paste and the backspace"
        );
        assert_eq!(mirror.text, text, "undoing everything restores the text");

        let mut redos = 0;

        while let Some(_delta) = mirror.perform(&mut editor, Action::Edit(Edit::Redo)) {
            redos += 1;

            assert!(redos < 20, "redo is not draining the history");
        }

        assert_eq!(redos, undos, "every undone change can be redone");

        // And an interleaved chain, undoing partway before typing again.
        for character in "12345".chars() {
            mirror.step(&mut editor, Action::Edit(Edit::Insert(character)));
        }

        for _ in 0..3 {
            mirror.step(&mut editor, Action::Edit(Edit::Undo));
        }

        mirror.step(&mut editor, Action::Edit(Edit::Insert('!')));

        assert!(
            mirror
                .perform(&mut editor, Action::Edit(Edit::Redo))
                .is_none(),
            "typing after an undo truncates the redo branch, so redo has \
             nothing to apply and must return no delta"
        );
    }

    /// A range batch is one history entry, retains the history before it, and
    /// restores the exact pre-batch caret on undo. Sabotage: rebuild the editor
    /// from the resulting text, or push each replacement separately; the first
    /// undo no longer restores both matches and the preceding edit is lost or
    /// consumed at the wrong step.
    #[test]
    fn replace_batch_is_one_undo_step_and_preserves_prior_history() {
        let original = "alpha cat beta cat omega";
        let mut editor = Editor::with_text(original);
        layout(&mut editor, 300.0);
        let mut mirror = Mirror::new(original);

        mirror.step(&mut editor, Action::Move(Motion::DocumentEnd));
        mirror.step(&mut editor, Action::Edit(Edit::Insert('!')));
        editor.move_to(Cursor {
            position: Position { line: 0, index: 6 },
            selection: None,
        });
        let before_batch_cursor = editor.cursor();

        let batch = ReplaceBatch {
            replacements: vec![
                editor::Replacement::new(
                    Position { line: 0, index: 6 }..Position { line: 0, index: 9 },
                    "elephant",
                ),
                editor::Replacement::new(
                    Position { line: 0, index: 15 }..Position { line: 0, index: 18 },
                    "dog",
                ),
            ],
            cursor_after: Cursor {
                position: Position { line: 0, index: 11 },
                selection: None,
            },
        };
        let delta = mirror
            .perform(&mut editor, Action::Edit(Edit::Replace(Arc::new(batch))))
            .expect("the batch changes text");

        assert_eq!(delta.items().len(), 4, "two delete/insert pairs");
        assert_eq!(mirror.text, "alpha elephant beta dog omega!");
        assert_eq!(editor.cursor().position, Position { line: 0, index: 11 });

        mirror.step(&mut editor, Action::Edit(Edit::Undo));
        assert_eq!(mirror.text, "alpha cat beta cat omega!");
        assert_eq!(
            editor.cursor(),
            before_batch_cursor,
            "undo restores the caret that preceded the transaction"
        );

        mirror.step(&mut editor, Action::Edit(Edit::Undo));
        assert_eq!(
            mirror.text, original,
            "the edit before Replace All remains the next undo step"
        );
    }

    /// Validation is all-or-nothing. Sabotage: apply while validating; the
    /// first range mutates the buffer before the overlapping second range is
    /// rejected, and this test observes the partial edit.
    #[test]
    fn invalid_replace_batch_is_an_atomic_no_op() {
        let original = "abcdef";
        let mut editor = Editor::with_text(original);
        layout(&mut editor, 300.0);
        let mut mirror = Mirror::new(original);
        let batch = ReplaceBatch {
            replacements: vec![
                editor::Replacement::new(
                    Position { line: 0, index: 1 }..Position { line: 0, index: 4 },
                    "x",
                ),
                editor::Replacement::new(
                    Position { line: 0, index: 3 }..Position { line: 0, index: 5 },
                    "y",
                ),
            ],
            cursor_after: Cursor {
                position: Position { line: 0, index: 0 },
                selection: None,
            },
        };

        assert!(
            mirror
                .perform(&mut editor, Action::Edit(Edit::Replace(Arc::new(batch))))
                .is_none(),
            "an overlapping plan is rejected"
        );
        assert_eq!(mirror.text, original, "no prefix may be applied");
        assert!(
            mirror
                .perform(&mut editor, Action::Edit(Edit::Undo))
                .is_none(),
            "a rejected batch must not enter history"
        );
    }

    /// Undo must not leave the selection pointing at a column that no longer
    /// exists: the next edit deletes that selection, and a stale column makes
    /// cosmic-text split a line outside a character boundary and panic.
    ///
    /// The five actions below are ordinary keyboard work (indent, select, undo,
    /// type) and used to abort the process in
    /// `BufferLine::split_off`. Found by the generated #1805 scenarios.
    #[test]
    fn undo_leaves_the_cursor_and_selection_inside_the_document() {
        let mut editor = Editor::with_text("\n");
        layout(&mut editor, 300.0);

        let _ = editor.perform(Action::Click(
            Point::new(145.0, 27.0),
            crate::core::mouse::click::Kind::Single,
        ));
        let _ = editor.perform(Action::Edit(Edit::Indent));
        let _ = editor.perform(Action::Select(Motion::WordLeft));

        // The indentation this selection covers is about to disappear.
        let indented = editor.cursor();

        assert_eq!(
            indented.selection,
            Some(Position { line: 1, index: 8 }),
            "the fixture must select the indentation for this to test anything"
        );

        let _ = editor.perform(Action::Edit(Edit::Undo));
        let undone = editor.cursor();

        assert!(
            undone.position.line < editor.line_count(),
            "the cursor must stay inside the document: {undone:?}"
        );

        for position in [Some(undone.position), undone.selection]
            .into_iter()
            .flatten()
        {
            let line = editor
                .line(position.line)
                .expect("the position must address a line that exists");

            assert!(
                position.index <= line.text.len() && line.text.is_char_boundary(position.index),
                "{position:?} is outside line {:?} after an undo",
                line.text
            );
        }

        // The edit that used to panic.
        let _ = editor.perform(Action::Edit(Edit::Paste(Arc::new("e\u{301}".to_owned()))));

        assert_eq!(flatten(&editor), "\ne\u{301}");
    }
}

fn line_number_rows(
    buffer: &cosmic_text::Buffer,
    height: f32,
    hint_factor: f32,
    origin: usize,
) -> Result<Vec<crate::core::text::editor::gutter::Row>, crate::core::renderer::presentation::Error>
{
    use crate::core::renderer::presentation::Error;
    use crate::core::text::editor::gutter::Row;
    if !height.is_finite() || height < 0.0 || !hint_factor.is_finite() || hint_factor <= 0.0 {
        return Err(Error::Viewport);
    }
    let mut top = -buffer.scroll().vertical;
    let mut visited = 0usize;
    let mut heads = Vec::new();
    for (line_index, line) in buffer.lines.iter().enumerate().skip(buffer.scroll().line) {
        if top >= height {
            break;
        }
        let rows = line.layout_opt().ok_or(Error::UnsupportedBackend)?;
        for (row_index, row) in rows.iter().enumerate() {
            if top >= height {
                break;
            }
            visited += 1;
            if visited > 4096 {
                return Err(Error::Budget);
            }
            let row_height = row.line_height(buffer.metrics().line_height);
            if !row_height.is_finite() || row_height <= 0.0 {
                return Err(Error::Viewport);
            }
            if row_index == 0 && top + row_height > 0.0 {
                heads.push(Row {
                    line: origin.checked_add(line_index).ok_or(Error::Budget)?,
                    top: top / hint_factor,
                    height: row_height / hint_factor,
                });
            }
            top += row_height;
        }
    }
    Ok(heads)
}
