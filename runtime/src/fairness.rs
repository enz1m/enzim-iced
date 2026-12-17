// Modified by enzUI contributors. See FORK.md.
//! Keep one burst of messages from monopolizing the UI thread.
//!
//! A shell processes a message by calling `update` and then draining every
//! [`Action`] its [`Task`] can produce *without waiting*. That drain is
//! unbounded: `Task::batch` of a hundred thousand `Task::done`, a synchronous
//! stream, or a message that keeps returning another immediately ready message
//! all keep the UI thread inside `update` for as long as they like, delaying
//! native input, redraws, accessibility and presentation.
//!
//! [`drain`] is that same loop with a **cooperative budget**. When the budget
//! is spent it stops, hands the messages it has not processed back to the
//! caller, and hands any partially consumed stream to the runtime — which
//! delivers the rest asynchronously, through the same backpressured channel
//! every other task uses. Nothing is dropped, nothing inside a single task
//! chain is reordered, and the shell gets a chance to run window, input,
//! accessibility and redraw work before the next chunk.
//!
//! # Order
//!
//! - messages are processed first-in, first-out, and the outputs a generation
//!   of messages produces are processed after every message of that
//!   generation—exactly the order an unbounded drain produced;
//! - a [`Turn`] that yields leaves the unprocessed messages at the front of the
//!   caller's queue, followed by the outputs collected before the yield, so
//!   resuming is indistinguishable from never having stopped;
//! - a chain that is deferred mid-stream keeps its own order, but its remaining
//!   items arrive after the messages already queued. `batch(a).chain(b)` still
//!   runs `b` after every item of `a`;
//! - non-output actions are collected for the shell and run after the drain
//!   returns, as before. Every processed update contributes an invalidation
//!   declaration: if none is immediately available before its task completes,
//!   waits, or is deferred, [`Invalidation::All`] preserves the compatibility
//!   default for that update. A shell that postpones one of the actions—window
//!   actions during a redraw, say—must postpone the rest of that batch too, or
//!   it reorders the chain; [`defer_in_order`] is that rule;
//! - `Action::Exit` ends the event loop when the shell runs it. Work deferred
//!   before it is dropped with the loop, which is what makes shutdown prompt;
//!   it is never resurrected afterwards.
//!
//! [`Task`]: crate::Task
use crate::Action;
use crate::core::time::Duration;
use crate::futures::BoxStream;
use crate::window::Invalidation;

use std::collections::VecDeque;
use std::env;
use std::fmt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::task::Poll;

/// The cooperative budget of a single UI-thread turn.
///
/// A turn ends when any of the limits is reached. The limits are deliberately
/// redundant: the count limits make the bound deterministic (and testable
/// without a clock), while [`max_duration`] is what actually keeps a slow
/// `update` inside a frame.
///
/// [`max_duration`]: Self::max_duration
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// The maximum amount of messages that may be processed in a single turn.
    ///
    /// `None` means "as many as there are", which is the unbounded behavior
    /// this module exists to avoid.
    pub max_messages: Option<usize>,

    /// The maximum amount of immediately ready stream items—[`Action::Output`]
    /// and every other [`Action`]—that may be consumed in a single turn.
    pub max_stream_items: Option<usize>,

    /// The maximum amount of time a single turn may spend on the UI thread
    /// before yielding.
    pub max_duration: Option<Duration>,
}

impl Budget {
    /// The default maximum amount of messages per turn.
    pub const DEFAULT_MAX_MESSAGES: usize = 4_096;

    /// The default maximum amount of immediately ready stream items per turn.
    pub const DEFAULT_MAX_STREAM_ITEMS: usize = 4_096;

    /// The default maximum duration of a turn.
    ///
    /// A quarter of a 60Hz frame, so a burst still leaves three quarters of the
    /// frame for input, layout, drawing and presentation.
    pub const DEFAULT_MAX_DURATION: Duration = Duration::from_micros(4_000);

    /// A [`Budget`] that never yields.
    ///
    /// This is the historical, unbounded behavior. It is kept so it can be
    /// selected on purpose—and so a test can use it as a positive control.
    pub const UNLIMITED: Self = Self {
        max_messages: None,
        max_stream_items: None,
        max_duration: None,
    };

    /// Reads the [`Budget`] from the environment, falling back to
    /// [`Budget::default`].
    ///
    /// - `ICED_MESSAGE_BUDGET`: messages *and* stream items per turn.
    /// - `ICED_MESSAGE_BUDGET_MICROS`: turn duration, in microseconds.
    ///
    /// `0`, `none` and `unlimited` disable the corresponding limit; anything
    /// unparseable is ignored with a warning, so a typo cannot silently
    /// unbound the loop.
    pub fn from_env() -> Self {
        Self::parse(
            env::var("ICED_MESSAGE_BUDGET").ok().as_deref(),
            env::var("ICED_MESSAGE_BUDGET_MICROS").ok().as_deref(),
        )
    }

    fn parse(messages: Option<&str>, micros: Option<&str>) -> Self {
        let default = Self::default();

        Self {
            max_messages: parse_limit("ICED_MESSAGE_BUDGET", messages, default.max_messages),
            max_stream_items: parse_limit(
                "ICED_MESSAGE_BUDGET",
                messages,
                default.max_stream_items,
            ),
            max_duration: match micros {
                Some(micros) => parse_limit(
                    "ICED_MESSAGE_BUDGET_MICROS",
                    Some(micros),
                    default
                        .max_duration
                        .map(|duration| duration.as_micros() as usize),
                )
                .map(|micros| Duration::from_micros(micros as u64)),
                None => default.max_duration,
            },
        }
    }

    fn is_spent(&self, turn: &Turn) -> bool {
        self.max_messages.is_some_and(|max| turn.messages >= max)
            || self
                .max_stream_items
                .is_some_and(|max| turn.stream_items >= max)
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_messages: Some(Self::DEFAULT_MAX_MESSAGES),
            max_stream_items: Some(Self::DEFAULT_MAX_STREAM_ITEMS),
            max_duration: Some(Self::DEFAULT_MAX_DURATION),
        }
    }
}

fn parse_limit(key: &str, value: Option<&str>, fallback: Option<usize>) -> Option<usize> {
    let Some(value) = value else {
        return fallback;
    };

    let value = value.trim();

    if value.eq_ignore_ascii_case("none") || value.eq_ignore_ascii_case("unlimited") {
        return None;
    }

    match value.parse::<usize>() {
        Ok(0) => None,
        Ok(limit) => Some(limit),
        Err(_) => {
            log::warn!("Ignoring invalid {key}: {value:?}");
            fallback
        }
    }
}

/// What a single turn of [`drain`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Turn {
    /// The amount of messages processed during the turn.
    pub messages: usize,

    /// The amount of immediately ready stream items consumed during the turn.
    pub stream_items: usize,

    /// The amount of immediately ready [`Action::Output`] consumed during the
    /// turn.
    pub outputs: usize,

    /// The longest chain of message generations observed during the turn.
    ///
    /// A message whose task immediately produces another message, whose task
    /// immediately produces another one, is a cascade of depth 3.
    pub cascade: usize,

    /// The amount of messages left to process when the turn ended.
    pub queued: usize,

    /// The amount of partially consumed streams handed back to the runtime for
    /// asynchronous, backpressured delivery *because the budget ran out*.
    ///
    /// A stream that simply became [`Poll::Pending`] is not counted: handing
    /// that one over is not a fairness event, it is how tasks have always
    /// worked.
    pub deferred: usize,

    /// Whether the turn ran out of [`Budget`] and must be resumed.
    pub yielded: bool,
}

impl Turn {
    /// Returns `true` if the caller must schedule another turn.
    ///
    /// Every message left behind is still owned by the caller's queue, so
    /// "must" is literal: nothing else will process them.
    pub fn must_resume(&self) -> bool {
        self.yielded || self.queued > 0
    }
}

impl fmt::Display for Turn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} message(s), {} stream item(s) ({} output(s)), cascade {}, \
             {} queued, {} deferred{}",
            self.messages,
            self.stream_items,
            self.outputs,
            self.cascade,
            self.queued,
            self.deferred,
            if self.yielded { ", yielded" } else { "" }
        )
    }
}

/// The UI-thread environment [`drain`] runs in.
///
/// Implemented by the shell; the trait exists so the fairness logic itself has
/// no clock, no executor and no windowing system, and can therefore be tested
/// exactly.
pub trait Host<T> {
    /// Processes a message, returning the stream of its [`Task`], if any.
    ///
    /// [`drain`] records [`Invalidation::All`] when the immediately ready part
    /// of this stream contains no [`Action::Invalidate`]. A declaration after
    /// the stream first waits or crosses a budget boundary cannot narrow the
    /// update that already ran.
    ///
    /// [`Task`]: crate::Task
    fn update(&mut self, message: T) -> Option<BoxStream<Action<T>>>;

    /// Polls a task stream once, without waiting.
    fn poll(&mut self, stream: &mut BoxStream<Action<T>>) -> Poll<Option<Action<T>>>;

    /// Hands a stream that is not finished back to the runtime, which will
    /// deliver the rest of it asynchronously.
    fn defer(&mut self, stream: BoxStream<Action<T>>);

    /// Returns the time elapsed since the turn started.
    ///
    /// Implementations may coarsen this; [`drain`] only compares it against
    /// [`Budget::max_duration`].
    fn elapsed(&mut self) -> Duration;
}

/// Processes `messages`—and the messages they immediately produce—until they
/// run out or `budget` is spent.
///
/// Messages that were not processed are left in `messages`, in order, followed
/// by any output that was produced before the yield: a resumed turn sees the
/// exact same order an unbounded drain would have. Actions that are not
/// outputs are pushed to `actions` for the caller to run. Each processed
/// message contributes an invalidation declaration, including messages whose
/// task is empty, pending, or deferred before it declares a scope. Repeated
/// global defaults are coalesced because the first one already absorbs the
/// batch.
///
/// `turn` accumulates what the turn has spent so far. A shell that needs to
/// drain more than once before it can return to the event loop passes the same
/// [`Turn`] every time, so the budget covers the whole turn instead of every
/// call; it resets it—and its clock—when the event loop gets its chance.
///
/// The returned [`Turn`] tells the caller whether it must schedule another one.
pub fn drain<T>(
    budget: &Budget,
    turn: &mut Turn,
    messages: &mut Vec<T>,
    actions: &mut Vec<Action<T>>,
    host: &mut impl Host<T>,
) -> Turn {
    // `VecDeque::from` and `Vec::from` hand the same allocation back and forth,
    // so a turn allocates nothing the previous one did not.
    let mut queue = VecDeque::from(std::mem::take(messages));
    let mut generation = 0;
    let mut global_default_recorded = actions
        .iter()
        .any(|action| matches!(action, Action::Invalidate(invalidation) if invalidation.is_all()));

    'turn: loop {
        if generation == 0 && queue.is_empty() {
            break 'turn;
        }

        if budget.is_spent(turn) || is_out_of_time(budget, host) {
            turn.yielded = true;
            break 'turn;
        }

        if generation == 0 {
            generation = queue.len();
            turn.cascade += 1;
        }

        let Some(message) = queue.pop_front() else {
            break 'turn;
        };

        generation -= 1;
        turn.messages += 1;

        let Some(mut stream) = host.update(message) else {
            if !global_default_recorded {
                actions.push(Action::Invalidate(Invalidation::All));
                global_default_recorded = true;
            }
            continue;
        };

        let mut declared_invalidation = false;

        // Run immediately available actions synchronously (e.g. widget
        // operations), while the budget lasts.
        loop {
            if budget
                .max_stream_items
                .is_some_and(|max| turn.stream_items >= max)
                || is_out_of_time(budget, host)
            {
                // The rest of this chain becomes an ordinary asynchronous
                // task: still in order, now backpressured.
                if !declared_invalidation && !global_default_recorded {
                    actions.push(Action::Invalidate(Invalidation::All));
                }
                host.defer(stream);
                turn.deferred += 1;
                turn.yielded = true;
                break 'turn;
            }

            match host.poll(&mut stream) {
                Poll::Ready(Some(Action::Output(output))) => {
                    turn.stream_items += 1;
                    turn.outputs += 1;
                    queue.push_back(output);
                }
                Poll::Ready(Some(action)) => {
                    turn.stream_items += 1;
                    declared_invalidation |= matches!(action, Action::Invalidate(_));
                    actions.push(action);
                }
                Poll::Ready(None) => {
                    if !declared_invalidation && !global_default_recorded {
                        actions.push(Action::Invalidate(Invalidation::All));
                        global_default_recorded = true;
                    }
                    break;
                }
                Poll::Pending => {
                    if !declared_invalidation && !global_default_recorded {
                        actions.push(Action::Invalidate(Invalidation::All));
                        global_default_recorded = true;
                    }
                    host.defer(stream);
                    break;
                }
            }
        }
    }

    *messages = Vec::from(queue);
    turn.queued = messages.len();

    *turn
}

fn is_out_of_time<T>(budget: &Budget, host: &mut impl Host<T>) -> bool {
    budget.max_duration.is_some_and(|max| host.elapsed() >= max)
}

/// Returns `true` if `action` must be deferred to preserve the order of a task
/// chain whose earlier actions were already deferred.
///
/// A shell may need to postpone some kinds of action—window actions during a
/// redraw, for instance—to a later turn. Running the *following* actions of the
/// same chain immediately would reorder them: `Task::batch(closes).chain(exit())`
/// would exit before the windows it was asked to close. Once one action of a
/// batch is postponed, every later action of that batch is too.
pub fn defer_in_order(deferring: &mut bool, action_needs_deferral: bool) -> bool {
    *deferring = *deferring || action_needs_deferral;
    *deferring
}

/// A cumulative summary of every [`drain`] turn on this thread's shell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Metrics {
    /// The amount of turns that ran.
    pub turns: u64,

    /// The amount of turns that ran out of [`Budget`].
    pub yields: u64,

    /// The total amount of messages processed.
    pub messages: u64,

    /// The total amount of immediately ready stream items consumed.
    pub stream_items: u64,

    /// The total amount of immediately ready [`Action::Output`] consumed.
    pub outputs: u64,

    /// The total amount of partially consumed streams handed back to the
    /// runtime.
    pub deferred: u64,

    /// The amount of messages left queued at the end of the last turn.
    pub queued: usize,

    /// The most messages ever processed in a single turn.
    pub max_messages_per_turn: usize,

    /// The longest message cascade ever observed in a single turn.
    pub longest_cascade: usize,
}

/// Returns the last [`Metrics`] published by the shell.
///
/// This is the observability hook: a shell calls [`Metrics::record`] once per
/// turn and [`publish`] whenever it wants the numbers to become visible.
pub fn metrics() -> Metrics {
    METRICS.snapshot()
}

/// Publishes `metrics` so [`metrics`] can return them.
pub fn publish(metrics: &Metrics) {
    METRICS.publish(metrics);
}

impl Metrics {
    /// Accumulates a finished [`Turn`].
    pub fn record(&mut self, turn: &Turn) {
        self.turns += 1;
        self.yields += u64::from(turn.yielded);
        self.messages += turn.messages as u64;
        self.stream_items += turn.stream_items as u64;
        self.outputs += turn.outputs as u64;
        self.deferred += turn.deferred as u64;
        self.queued = turn.queued;
        self.max_messages_per_turn = self.max_messages_per_turn.max(turn.messages);
        self.longest_cascade = self.longest_cascade.max(turn.cascade);
    }
}

struct Counters {
    turns: AtomicU64,
    yields: AtomicU64,
    messages: AtomicU64,
    stream_items: AtomicU64,
    outputs: AtomicU64,
    deferred: AtomicU64,
    queued: AtomicUsize,
    max_messages_per_turn: AtomicUsize,
    longest_cascade: AtomicUsize,
}

static METRICS: Counters = Counters {
    turns: AtomicU64::new(0),
    yields: AtomicU64::new(0),
    messages: AtomicU64::new(0),
    stream_items: AtomicU64::new(0),
    outputs: AtomicU64::new(0),
    deferred: AtomicU64::new(0),
    queued: AtomicUsize::new(0),
    max_messages_per_turn: AtomicUsize::new(0),
    longest_cascade: AtomicUsize::new(0),
};

impl Counters {
    fn publish(&self, metrics: &Metrics) {
        self.turns.store(metrics.turns, Ordering::Relaxed);
        self.yields.store(metrics.yields, Ordering::Relaxed);
        self.messages.store(metrics.messages, Ordering::Relaxed);
        self.stream_items
            .store(metrics.stream_items, Ordering::Relaxed);
        self.outputs.store(metrics.outputs, Ordering::Relaxed);
        self.deferred.store(metrics.deferred, Ordering::Relaxed);
        self.queued.store(metrics.queued, Ordering::Relaxed);
        self.max_messages_per_turn
            .store(metrics.max_messages_per_turn, Ordering::Relaxed);
        self.longest_cascade
            .store(metrics.longest_cascade, Ordering::Relaxed);
    }

    fn snapshot(&self) -> Metrics {
        Metrics {
            turns: self.turns.load(Ordering::Relaxed),
            yields: self.yields.load(Ordering::Relaxed),
            messages: self.messages.load(Ordering::Relaxed),
            stream_items: self.stream_items.load(Ordering::Relaxed),
            outputs: self.outputs.load(Ordering::Relaxed),
            deferred: self.deferred.load(Ordering::Relaxed),
            queued: self.queued.load(Ordering::Relaxed),
            max_messages_per_turn: self.max_messages_per_turn.load(Ordering::Relaxed),
            longest_cascade: self.longest_cascade.load(Ordering::Relaxed),
        }
    }
}
