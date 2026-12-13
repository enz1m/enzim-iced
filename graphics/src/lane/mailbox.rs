// Modified by enzUI contributors. See FORK.md.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, TryLockError, mpsc};

pub(super) const CAPACITY: usize = 8;

pub(super) trait Message {
    fn barrier(&self) -> bool;
    fn supersedes(&self, previous: &Self) -> bool;
    fn revision(&self) -> Option<u64> {
        None
    }
}

/// Bounded publication traffic for one lane, including nonblocking-reader contention.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Statistics {
    /// Pending messages, never greater than the mailbox capacity.
    pub queued: u64,
    /// Largest observed pending population.
    pub high_water: u64,
    /// Obsolete updates removed before the worker consumed them.
    pub superseded: u64,
    /// Scene revisions rejected because a newer revision was already accepted.
    pub stale: u64,
    /// Sends refused because ownership barriers filled the bounded queue.
    pub full: u64,
    /// Active receives that skipped a publisher-held lock instead of waiting.
    pub contended: u64,
}

#[derive(Default)]
struct Counters {
    queued: AtomicU64,
    high_water: AtomicU64,
    superseded: AtomicU64,
    stale: AtomicU64,
    full: AtomicU64,
    contended: AtomicU64,
}

impl Counters {
    fn snapshot(&self) -> Statistics {
        Statistics {
            queued: self.queued.load(Ordering::Relaxed),
            high_water: self.high_water.load(Ordering::Relaxed),
            superseded: self.superseded.load(Ordering::Relaxed),
            stale: self.stale.load(Ordering::Relaxed),
            full: self.full.load(Ordering::Relaxed),
            contended: self.contended.load(Ordering::Relaxed),
        }
    }
}

struct State<T> {
    queue: VecDeque<T>,
    revision: Option<u64>,
    closed: bool,
}

struct Shared<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
    counters: Counters,
}

pub(super) struct Sender<T>(Arc<Shared<T>>);
pub(super) struct Receiver<T>(Arc<Shared<T>>);

pub(super) fn channel<T: Message>() -> (Sender<T>, Receiver<T>) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            queue: VecDeque::with_capacity(CAPACITY),
            revision: None,
            closed: false,
        }),
        ready: Condvar::new(),
        counters: Counters::default(),
    });
    (Sender(shared.clone()), Receiver(shared))
}

impl<T: Message> Sender<T> {
    pub(super) fn send(&self, message: T) -> Result<(), mpsc::SendError<T>> {
        let Ok(mut state) = self.0.state.lock() else {
            return Err(mpsc::SendError(message));
        };
        if state.closed {
            return Err(mpsc::SendError(message));
        }
        if message
            .revision()
            .zip(state.revision)
            .is_some_and(|(next, current)| next < current)
        {
            let _ = self.0.counters.stale.fetch_add(1, Ordering::Relaxed);
            drop(state);
            drop(message);
            return Ok(());
        }
        let mut retired = Vec::new();
        if !message.barrier() {
            let start = state
                .queue
                .iter()
                .rposition(Message::barrier)
                .map_or(0, |index| index + 1);
            for index in (start..state.queue.len()).rev() {
                if message.supersedes(&state.queue[index]) {
                    retired.push(state.queue.remove(index).expect("in-bounds pending update"));
                }
            }
        }
        if state.queue.len() == CAPACITY {
            let _ = self.0.counters.full.fetch_add(1, Ordering::Relaxed);
            drop(state);
            drop(retired);
            return Err(mpsc::SendError(message));
        }
        if let Some(revision) = message.revision() {
            state.revision = Some(revision);
        }
        state.queue.push_back(message);
        let count = state.queue.len() as u64;
        self.0.counters.queued.store(count, Ordering::Relaxed);
        let _ = self
            .0
            .counters
            .high_water
            .fetch_max(count, Ordering::Relaxed);
        let _ = self
            .0
            .counters
            .superseded
            .fetch_add(retired.len() as u64, Ordering::Relaxed);
        drop(state);
        self.0.ready.notify_one();
        // Releasing a scene can destroy renderer resources; never do that under the publication lock.
        drop(retired);
        Ok(())
    }

    pub(super) fn statistics(&self) -> Statistics {
        self.0.counters.snapshot()
    }
}

impl<T> Sender<T> {
    pub(super) fn close(&self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.closed = true;
        }
        self.0.ready.notify_all();
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        self.close();
    }
}

impl<T> Receiver<T> {
    pub(super) fn recv(&self) -> Result<T, mpsc::RecvError> {
        let mut state = self.0.state.lock().map_err(|_| mpsc::RecvError)?;
        loop {
            if let Some(value) = state.queue.pop_front() {
                self.0
                    .counters
                    .queued
                    .store(state.queue.len() as u64, Ordering::Relaxed);
                return Ok(value);
            }
            if state.closed {
                return Err(mpsc::RecvError);
            }
            state = self.0.ready.wait(state).map_err(|_| mpsc::RecvError)?;
        }
    }

    /// Waits until a message is pending, the channel closes, or `deadline`
    /// passes, without taking the message. True when the caller should drain.
    pub(super) fn wait_until(&self, deadline: std::time::Instant) -> bool {
        let Ok(mut state) = self.0.state.lock() else {
            return true;
        };
        loop {
            if !state.queue.is_empty() || state.closed {
                return true;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            state = match self.0.ready.wait_timeout(state, remaining) {
                Ok((state, _)) => state,
                Err(_) => return true,
            };
        }
    }

    pub(super) fn try_recv(&self) -> Result<T, mpsc::TryRecvError> {
        let mut state = match self.0.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => {
                let _ = self.0.counters.contended.fetch_add(1, Ordering::Relaxed);
                return Err(mpsc::TryRecvError::Empty);
            }
            Err(TryLockError::Poisoned(_)) => return Err(mpsc::TryRecvError::Disconnected),
        };
        if let Some(value) = state.queue.pop_front() {
            self.0
                .counters
                .queued
                .store(state.queue.len() as u64, Ordering::Relaxed);
            Ok(value)
        } else if state.closed {
            Err(mpsc::TryRecvError::Disconnected)
        } else {
            Err(mpsc::TryRecvError::Empty)
        }
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.closed = true;
        }
    }
}
