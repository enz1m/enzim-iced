//! A process-wide pool that rasterizes expensive SVGs off the UI thread.
//!
//! Renderers submit rasters a frame is about to need, or a later frame is
//! expected to need, and take them when they draw. A raster that is not ready
//! by then is still drawn in that frame: a queued job is taken over by the
//! caller and a running one is waited for, so the pool never changes what a
//! frame shows, only which thread produced its pixels.
//!
//! Workers start on demand and exit after a quiet period, dropping every
//! finished raster with the last one, so an idle process keeps no threads and
//! no rasters here.
use super::{RasterKey, rasterize};
use crate::core::Size;
use crate::core::svg;

use resvg::usvg;
use rustc_hash::FxHashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// A finished straight-alpha RGBA raster.
pub(crate) type Raster = Arc<Vec<u8>>;

/// Bytes the pool charges for queued, running and finished rasters together.
const MAX_BYTES: usize = 48 * 1024 * 1024;
/// The largest raster the pool admits; larger ones stay on the caller.
const MAX_ENTRY_BYTES: usize = 24 * 1024 * 1024;
const MAX_ENTRIES: usize = 64;
const MAX_WORKERS: usize = 3;
/// How long workers and finished rasters outlast the last submission or use.
#[cfg(not(test))]
const IDLE: Duration = Duration::from_secs(15);
#[cfg(test)]
const IDLE: Duration = Duration::from_millis(300);
/// Unfiltered rasters below this many pixels are cheaper to draw than to hand
/// to another thread.
const MIN_PIXELS: u64 = 128 * 128;

enum Slot {
    Queued(svg::Handle),
    Running,
    Ready(Raster),
}

/// A raster key with the identity of the parsed tree it was drawn from, so a
/// source replaced under the same handle never reuses older pixels. Each
/// entry holds its tree, so the address cannot be reused while it exists.
type Key = (RasterKey, usize);

fn key_of(key: RasterKey, tree: &usvg::Tree) -> Key {
    (key, std::ptr::from_ref(tree) as usize)
}

struct Entry {
    slot: Slot,
    tree: Arc<usvg::Tree>,
    bytes: usize,
    used: u64,
}

struct State {
    entries: FxHashMap<Key, Entry>,
    /// Queued keys; workers take the newest first, callers take their own.
    queue: Vec<Key>,
    bytes: usize,
    clock: u64,
    workers: usize,
    idle: usize,
    activity: Instant,
}

struct Pool {
    state: Mutex<State>,
    work: Condvar,
    done: Condvar,
    max_workers: usize,
}

fn pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| Pool {
        state: Mutex::new(State {
            entries: FxHashMap::default(),
            queue: Vec::new(),
            bytes: 0,
            clock: 0,
            workers: 0,
            idle: 0,
            activity: Instant::now(),
        }),
        work: Condvar::new(),
        done: Condvar::new(),
        max_workers: std::thread::available_parallelism()
            .map_or(1, |threads| threads.get().saturating_sub(1))
            .clamp(1, MAX_WORKERS),
    })
}

impl Pool {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether drawing `tree` at `size` costs enough to hand to a worker.
pub(crate) fn is_expensive(tree: &usvg::Tree, size: Size<u32>) -> bool {
    !tree.filters().is_empty() || u64::from(size.width) * u64::from(size.height) >= MIN_PIXELS
}

fn raster_bytes((key, _): &Key) -> usize {
    usize::try_from(u64::from(key.1) * u64::from(key.2) * 4).unwrap_or(usize::MAX)
}

/// Starts rasterizing `tree` for `key` in the background unless the pool
/// already has it. Returns whether the pool holds the key afterwards.
pub(crate) fn submit(key: RasterKey, handle: &svg::Handle, tree: &Arc<usvg::Tree>) -> bool {
    let key = key_of(key, tree);
    let pool = pool();
    let mut state = pool.lock();
    state.clock += 1;
    let clock = state.clock;
    state.activity = Instant::now();
    if let Some(entry) = state.entries.get_mut(&key) {
        entry.used = clock;
        return true;
    }
    let bytes = raster_bytes(&key);
    if bytes == 0 || bytes > MAX_ENTRY_BYTES || !make_room(&mut state, bytes) {
        return false;
    }
    let _ = state.entries.insert(
        key,
        Entry {
            slot: Slot::Queued(handle.clone()),
            tree: Arc::clone(tree),
            bytes,
            used: clock,
        },
    );
    state.bytes += bytes;
    state.queue.push(key);
    if state.idle == 0 && state.workers < pool.max_workers && spawn_worker() {
        state.workers += 1;
    }
    drop(state);
    pool.work.notify_one();
    true
}

/// Evicts the least recently used finished rasters until `bytes` more fit.
fn make_room(state: &mut State, bytes: usize) -> bool {
    while state.bytes + bytes > MAX_BYTES || state.entries.len() >= MAX_ENTRIES {
        let oldest = state
            .entries
            .iter()
            .filter(|(_, entry)| matches!(entry.slot, Slot::Ready(_)))
            .min_by_key(|(_, entry)| entry.used)
            .map(|(key, _)| *key);
        let Some(key) = oldest else {
            return false;
        };
        if let Some(entry) = state.entries.remove(&key) {
            state.bytes -= entry.bytes;
        }
    }
    true
}

/// The raster for `key`: finished by a worker, waited for while a worker
/// draws it, or drawn here when it is queued or unknown to the pool.
pub(crate) fn obtain(
    key: RasterKey,
    handle: &svg::Handle,
    tree: &usvg::Tree,
    size: Size<u32>,
) -> Option<Raster> {
    let color = key.3;
    let key = key_of(key, tree);
    let pool = pool();
    let mut state = pool.lock();
    loop {
        state.clock += 1;
        let clock = state.clock;
        let Some(entry) = state.entries.get_mut(&key) else {
            drop(state);
            return rasterize(handle, tree, size, color).map(Arc::new);
        };
        entry.used = clock;
        match &entry.slot {
            Slot::Ready(raster) => {
                let raster = Arc::clone(raster);
                state.activity = Instant::now();
                log::debug!("SVG raster {}x{} ready", size.width, size.height);
                return Some(raster);
            }
            Slot::Running => {
                log::debug!("SVG raster {}x{} waited for", size.width, size.height);
                state = pool
                    .done
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            Slot::Queued(_) => {
                let Slot::Queued(handle) = std::mem::replace(&mut entry.slot, Slot::Running) else {
                    unreachable!()
                };
                let tree = Arc::clone(&entry.tree);
                state.queue.retain(|queued| *queued != key);
                drop(state);
                log::debug!(
                    "SVG raster {}x{} taken from the queue",
                    size.width,
                    size.height
                );
                let raster = rasterize(&handle, &tree, size, color).map(Arc::new);
                finish(pool, key, raster.clone());
                return raster;
            }
        }
    }
}

/// Publishes the result of a running job and wakes its waiters.
fn finish(pool: &Pool, key: Key, raster: Option<Raster>) {
    let mut state = pool.lock();
    let keep = state.workers > 0;
    if let Some(entry) = state.entries.get_mut(&key) {
        match raster {
            Some(raster) if keep => entry.slot = Slot::Ready(raster),
            _ => {
                if let Some(entry) = state.entries.remove(&key) {
                    state.bytes -= entry.bytes;
                }
            }
        }
    }
    state.activity = Instant::now();
    drop(state);
    pool.done.notify_all();
}

fn spawn_worker() -> bool {
    std::thread::Builder::new()
        .name("iced-svg-raster".into())
        .spawn(work)
        .is_ok()
}

fn work() {
    let pool = pool();
    let mut state = pool.lock();
    loop {
        if let Some(key) = state.queue.pop() {
            let Some(entry) = state.entries.get_mut(&key) else {
                continue;
            };
            let Slot::Queued(handle) = std::mem::replace(&mut entry.slot, Slot::Running) else {
                continue;
            };
            let tree = Arc::clone(&entry.tree);
            drop(state);
            let ((_, width, height, color), _) = key;
            let raster = rasterize(&handle, &tree, Size::new(width, height), color).map(Arc::new);
            finish(pool, key, raster);
            state = pool.lock();
            continue;
        }
        let remaining = IDLE.saturating_sub(state.activity.elapsed());
        if remaining.is_zero() {
            state.workers -= 1;
            if state.workers == 0 {
                let mut released = 0;
                state.entries.retain(|_, entry| {
                    let ready = matches!(entry.slot, Slot::Ready(_));
                    if ready {
                        released += entry.bytes;
                    }
                    !ready
                });
                state.bytes -= released;
            }
            return;
        }
        state.idle += 1;
        state = pool
            .work
            .wait_timeout(state, remaining)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        state.idle -= 1;
    }
}

/// Counts of the pool's workers, entries and charged bytes.
#[cfg(test)]
pub(crate) fn usage() -> (usize, usize, usize) {
    let state = pool().lock();
    (state.workers, state.entries.len(), state.bytes)
}

#[cfg(test)]
pub(crate) fn is_ready(key: RasterKey, tree: &usvg::Tree) -> bool {
    pool()
        .lock()
        .entries
        .get(&key_of(key, tree))
        .is_some_and(|entry| matches!(entry.slot, Slot::Ready(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(svg: &str) -> Arc<usvg::Tree> {
        Arc::new(usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap())
    }

    fn blurred(seed: u32) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360"><defs><filter id="soft"><feGaussianBlur stdDeviation="5"/></filter></defs><rect width="640" height="360" fill="#2a4"/><rect x="{seed}" y="40" width="300" height="200" rx="16" fill="#123" opacity="0.4" filter="url(#soft)"/></svg>"##
        )
    }

    fn wait_ready(key: RasterKey, tree: &usvg::Tree) {
        let start = Instant::now();
        while !is_ready(key, tree) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "worker never finished"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    // One test, because the pool is shared by the whole process.
    #[test]
    fn pool_matches_synchronous_rasters_and_releases_everything_when_idle() {
        let handle = svg::Handle::from_memory(blurred(40).into_bytes());
        let tree = parse(&blurred(40));
        for (size, color) in [
            (Size::new(640, 360), None),
            (Size::new(1280, 720), Some([20, 40, 60, 128])),
        ] {
            let key = (handle.id(), size.width, size.height, color);
            assert!(submit(key, &handle, &tree));
            wait_ready(key, &tree);
            let pooled = obtain(key, &handle, &tree, size).unwrap();
            let direct = rasterize(&handle, &tree, size, color).unwrap();
            assert!(*pooled == direct, "worker raster differs at {size:?}");
        }

        // A queued job the caller reaches first is drawn by the caller.
        let other = parse(&blurred(90));
        let key = (handle.id(), 777, 333, None);
        assert!(submit(key, &handle, &other));
        let taken = obtain(key, &handle, &other, Size::new(777, 333)).unwrap();
        assert!(*taken == rasterize(&handle, &other, Size::new(777, 333), None).unwrap());

        // A large raster within the entry limit finishes and is kept for the
        // frame that draws it.
        let large = (handle.id(), 2048, 2304, None);
        assert!(submit(large, &handle, &tree));
        wait_ready(large, &tree);
        assert_eq!(
            obtain(large, &handle, &tree, Size::new(2048, 2304))
                .unwrap()
                .len(),
            2048 * 2304 * 4
        );
        let (workers, entries, bytes) = usage();
        assert!(workers >= 1 && entries >= 1 && bytes >= 2048 * 2304 * 4);
        assert!(bytes <= MAX_BYTES);

        // A raster over the entry limit is never queued, and still drawn.
        let oversized = (handle.id(), 4096, 2048, None);
        assert!(!submit(oversized, &handle, &tree));
        assert_eq!(
            obtain(oversized, &handle, &tree, Size::new(4096, 2048))
                .unwrap()
                .len(),
            4096 * 2048 * 4
        );

        // A source replaced under the same handle never reuses older pixels.
        let replaced = parse(&blurred(200));
        let key = (handle.id(), 640, 360, None);
        assert!(
            *obtain(key, &handle, &replaced, Size::new(640, 360)).unwrap()
                == rasterize(&handle, &replaced, Size::new(640, 360), None).unwrap()
        );

        let start = Instant::now();
        while usage() != (0, 0, 0) {
            assert!(start.elapsed() < IDLE * 20, "idle pool kept {:?}", usage());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn cheap_unfiltered_icons_stay_on_the_caller() {
        let icon = parse(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><path d="M2 2h12v12H2z"/></svg>"#,
        );
        assert!(!is_expensive(&icon, Size::new(64, 64)));
        assert!(is_expensive(&icon, Size::new(256, 256)));
        assert!(is_expensive(&parse(&blurred(0)), Size::new(16, 16)));
    }
}
