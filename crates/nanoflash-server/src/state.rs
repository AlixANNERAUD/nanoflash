//! What the handlers and the workers of the server share.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Lock `mutex`. A task that panicked while it held the lock leaves its data as it was: the
/// data of the server stay valid after each step, so the lock is not poisoned for the others.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
