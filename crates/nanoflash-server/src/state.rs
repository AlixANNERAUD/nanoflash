//! What the handlers and the workers of the server share.

use crate::configuration::Configuration;
use crate::store::Store;
use crate::worker::TargetQueue;
use bytes::Bytes;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::watch;

/// The configuration, the queue of each target, the runs and what the server needs to stop.
pub struct State {
    pub configuration: Configuration,
    /// The queue of each target, at the index of the target in the configuration.
    pub targets: Vec<TargetQueue>,
    /// The runs that the server knows.
    pub store: Store,
    /// The directory of the runs, below the state directory.
    pub runs_directory: PathBuf,
    /// Becomes `true` when the server stops.
    pub shutdown: watch::Receiver<bool>,
    /// The runs that the workers run, so that the server waits for them when it stops.
    pub running: Arc<Counter>,
    /// The OpenAPI document, written once when the server starts.
    pub document: Bytes,
}

/// A number of running tasks.
#[derive(Default)]
pub struct Counter(AtomicUsize);

/// One running task of a [`Counter`].
pub struct Running(Arc<Counter>);

impl Counter {
    pub fn enter(self: &Arc<Self>) -> Running {
        self.0.fetch_add(1, Ordering::AcqRel);
        Running(Arc::clone(self))
    }

    pub fn count(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Lock `mutex`. A task that panicked while it held the lock leaves its data as it was: the
/// data of the server stay valid after each step, so the lock is not poisoned for the others.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
