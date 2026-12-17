// Modified by enzUI contributors. See FORK.md.
//! Decide which windows a batch of program updates dirtied.
//!
//! The runtime used to treat every message as globally visible: after any
//! update it rebuilt (`view` + `UserInterface::build`), relayouted and
//! requested a redraw of **every** open window. Typing in a preferences window
//! therefore rebuilt an untouched main window.
//!
//! A program narrows that with [`window::invalidate`], which produces an
//! [`Action::Invalidate`]. The runtime also records [`Invalidation::All`] for
//! each update that supplied no immediately ready declaration. This module
//! turns those per-update records and the other actions of one runtime turn
//! into a [`Plan`]: the set of windows that must be rebuilt and redrawn.
//!
//! Nothing is inferred from the event source — a click in window A may
//! intentionally change window B — so the *only* narrowing input is the
//! program's own declaration. Any other action in the same turn (a window
//! action, a `Reload`, a widget operation, a font or backend change) restores
//! global invalidation, and so does a window whose size or scale factor moved
//! underneath us.
//!
//! [`window::invalidate`]: crate::runtime::window::invalidate
use crate::core::window::Id;
use crate::runtime::Action;
use crate::runtime::window::Invalidation;

/// The windows that must be rebuilt and redrawn after a batch of updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    invalidation: Invalidation,
}

impl Plan {
    /// A [`Plan`] that dirties every window. The compatibility default.
    pub fn global() -> Self {
        Self {
            invalidation: Invalidation::All,
        }
    }

    /// A [`Plan`] that dirties no window yet.
    pub fn empty() -> Self {
        Self {
            invalidation: Invalidation::none(),
        }
    }

    /// Builds the [`Plan`] for the actions produced by one runtime turn.
    ///
    /// An empty batch, or a batch without a single [`Action::Invalidate`],
    /// yields [`Plan::global`]. The runtime supplies one declaration per
    /// processed update, so the declarations here can be merged without one
    /// message narrowing another message's compatibility default.
    pub fn from_actions<'a, T: 'a>(actions: impl IntoIterator<Item = &'a Action<T>>) -> Self {
        let mut declared = false;
        let mut plan = Self::empty();

        for action in actions {
            match action {
                Action::Invalidate(invalidation) => {
                    declared = true;
                    plan.declare(invalidation.clone());
                }
                // An injected event is delivered to exactly one window, and
                // that window will be interacted with in this same turn.
                Action::Event { window, .. } => plan.dirty(*window),
                // An allocation only uploads pixels: no `view` can read it
                // until its completion arrives as a message of its own, which
                // invalidates for itself. A video frame or a decoded picture
                // handed over this way then redraws nothing early.
                Action::Image(
                    crate::runtime::image::Action::Allocate(..)
                    | crate::runtime::image::Action::AllocateIn(..),
                ) => {}
                // Everything else may move state that any `view` reads:
                // window actions, renderer/backend changes, fonts, images,
                // widget operations, reloads. Those keep global invalidation
                // even when a narrower scope was declared beside them.
                _ => return Self::global(),
            }
        }

        if declared { plan } else { Self::global() }
    }

    /// Merges another declaration into this [`Plan`].
    pub fn declare(&mut self, invalidation: Invalidation) {
        let current = std::mem::replace(&mut self.invalidation, Invalidation::All);
        self.invalidation = current.merge(invalidation);
    }

    /// Marks a single window dirty.
    pub fn dirty(&mut self, id: Id) {
        self.declare(Invalidation::only(id));
    }

    /// Returns `true` if the window with the given [`Id`] must be rebuilt and
    /// redrawn.
    pub fn is_dirty(&self, id: Id) -> bool {
        self.invalidation.contains(id)
    }

    /// Returns this [`Plan`], widened to every window while the verification
    /// mode of [`verify_all_windows`] is on.
    pub fn verified(self) -> Self {
        if is_verifying() { Self::global() } else { self }
    }

    /// Returns `true` if every window is dirty.
    pub fn is_global(&self) -> bool {
        self.invalidation.is_all()
    }
}

/// Widens every [`Plan`] back to all-window invalidation.
///
/// A local declaration is a promise the runtime cannot check: if an update
/// declares one window but changes another, the undeclared window keeps stale
/// pixels. This mode makes the runtime ignore every narrowing, so a program
/// renders exactly as it did before scoped invalidation existed — run a
/// workflow with it on and off and compare: any difference is a wrong
/// declaration, which is caller misuse.
///
/// Enabled by [`verify_all_windows`] or by setting the environment variable
/// `ICED_INVALIDATION_VERIFY` to `1` before the runtime starts.
pub fn verify_all_windows(enabled: bool) {
    VERIFY.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Returns `true` while every [`Plan`] is widened to all windows.
pub fn is_verifying() -> bool {
    static ENV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

    let from_env = *ENV
        .get_or_init(|| std::env::var("ICED_INVALIDATION_VERIFY").is_ok_and(|value| value == "1"));

    from_env || VERIFY.load(std::sync::atomic::Ordering::Relaxed)
}

static VERIFY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Default for Plan {
    fn default() -> Self {
        Self::global()
    }
}

/// A user interface that is either live or parked as a cache.
///
/// A window that a [`Plan`] left clean keeps its cache instead of paying for a
/// `view` and a `UserInterface::build`; the runtime revives it lazily if an
/// event or a redraw ever reaches that window again.
#[derive(Debug)]
pub enum Slot<U> {
    /// The interface was rebuilt.
    Built(U),
    /// The interface stayed parked as this cache.
    Parked(crate::runtime::user_interface::Cache),
}

/// Rebuilds only the interfaces a [`Plan`] dirtied.
///
/// `is_live` filters out windows that were closed or never opened: their
/// caches are dropped, and every surviving window is still processed. `build`
/// is called for dirty, live windows only, and may itself decline (returning
/// `None`) when the window disappeared underneath it.
pub fn rebuild<U>(
    plan: &Plan,
    caches: impl IntoIterator<Item = (Id, crate::runtime::user_interface::Cache)>,
    is_live: impl Fn(Id) -> bool,
    mut build: impl FnMut(Id, crate::runtime::user_interface::Cache) -> Option<U>,
) -> Vec<(Id, Slot<U>)> {
    caches
        .into_iter()
        .filter_map(|(id, cache)| {
            if !is_live(id) {
                return None;
            }

            if !plan.is_dirty(id) {
                return Some((id, Slot::Parked(cache)));
            }

            Some((id, Slot::Built(build(id, cache)?)))
        })
        .collect()
}

/// Per-window counters for the work scoped invalidation is meant to remove.
///
/// Off by default; a debug build or a test enables it with
/// [`instrumentation::enable`].
pub mod instrumentation {
    use crate::core::window::Id;

    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, OnceLock};

    /// How much work a window did since the last [`reset`].
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Counts {
        /// Calls to `Program::view` for this window.
        pub view: u64,
        /// Calls to `UserInterface::build` for this window.
        pub build: u64,
        /// Layout passes (a build or a relayout) for this window.
        pub layout: u64,
        /// Interface draws for this window.
        pub draw: u64,
        /// Redraws requested from the window by the runtime.
        pub redraw_requests: u64,
    }

    impl Counts {
        /// Returns `true` when the window did no work at all.
        pub fn is_idle(&self) -> bool {
            *self == Counts::default()
        }
    }

    static ENABLED: AtomicBool = AtomicBool::new(false);

    fn counters() -> &'static Mutex<HashMap<Id, Counts>> {
        static COUNTERS: OnceLock<Mutex<HashMap<Id, Counts>>> = OnceLock::new();
        COUNTERS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Starts counting per-window work.
    pub fn enable() {
        ENABLED.store(true, Ordering::Relaxed);
    }

    /// Stops counting per-window work.
    pub fn disable() {
        ENABLED.store(false, Ordering::Relaxed);
    }

    /// Returns `true` while counting.
    pub fn is_enabled() -> bool {
        ENABLED.load(Ordering::Relaxed)
    }

    /// Clears every counter.
    pub fn reset() {
        if let Ok(mut counters) = counters().lock() {
            counters.clear();
        }
    }

    /// Returns the counters of a window.
    pub fn counts(id: Id) -> Counts {
        counters()
            .lock()
            .ok()
            .and_then(|counters| counters.get(&id).copied())
            .unwrap_or_default()
    }

    /// Returns the counters of every window that did work.
    pub fn snapshot() -> Vec<(Id, Counts)> {
        counters()
            .lock()
            .ok()
            .map(|counters| counters.iter().map(|(id, counts)| (*id, *counts)).collect())
            .unwrap_or_default()
    }

    fn record(id: Id, field: impl Fn(&mut Counts)) {
        if !is_enabled() {
            return;
        }

        if let Ok(mut counters) = counters().lock() {
            field(counters.entry(id).or_default());
        }
    }

    pub(crate) fn view(id: Id) {
        record(id, |counts| counts.view += 1);
    }

    pub(crate) fn build(id: Id) {
        record(id, |counts| counts.build += 1);
    }

    pub(crate) fn layout(id: Id) {
        record(id, |counts| counts.layout += 1);
    }

    pub(crate) fn draw(id: Id) {
        record(id, |counts| counts.draw += 1);
    }

    pub(crate) fn redraw_request(id: Id) {
        record(id, |counts| counts.redraw_requests += 1);
    }
}
