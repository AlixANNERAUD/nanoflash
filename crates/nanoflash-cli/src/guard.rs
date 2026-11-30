//! Turns a panic of a dependency into a value, without a message on the standard error stream.

use std::cell::Cell;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Once;

// The dependencies that read files from the user, such as espflash and defmt-decoder, index them
// in places and can panic on a malformed one. `guarded` turns such a panic into a value. It needs
// unwinding.
#[cfg(panic = "abort")]
compile_error!("nanoflash-cli needs panic = \"unwind\": it catches the panics of its dependencies");

thread_local! {
    /// Whether this thread is inside a call that [`guarded`] watches.
    static GUARDED: Cell<bool> = const { Cell::new(false) };
}

static HOOK: Once = Once::new();

/// Runs `body` and turns a panic into `None`, without a message on the standard error stream.
///
/// The panic hook is global. It is installed once, and it hides only the panics of threads that
/// are inside `guarded`. Other threads, such as parallel tests, keep the previous hook.
///
/// Only a panic is caught. A process abort, such as the failure of a memory allocation or a stack
/// overflow, is not.
pub(crate) fn guarded<T>(body: impl FnOnce() -> T) -> Option<T> {
    HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |information| {
            if !GUARDED.with(Cell::get) {
                previous(information);
            }
        }));
    });
    GUARDED.with(|flag| flag.set(true));
    let result = panic::catch_unwind(AssertUnwindSafe(body));
    GUARDED.with(|flag| flag.set(false));
    result.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_turns_a_panic_into_none() {
        assert_eq!(guarded(|| 1), Some(1));
        assert_eq!(guarded(|| -> u8 { panic!("test") }), None);
        // The flag is reset, so the next call still works.
        assert_eq!(guarded(|| 2), Some(2));
    }
}
