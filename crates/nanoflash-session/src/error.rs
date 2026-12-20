//! The errors of a session.

use alloc::string::String;
use serde::Serialize;

/// What can go wrong in a session.
///
/// The text of every variant names the pattern and shows the last received text, so that a
/// failed script tells what the device did instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Error {
    /// The text is not a valid regular expression, or it is too large.
    #[error("the pattern \"{pattern}\" is not a valid regular expression: {message}")]
    Pattern {
        /// The text of the pattern.
        pattern: String,
        /// Why the engine refused it.
        message: String,
    },
    /// The time limit passed before the pattern matched.
    #[error(
        "timed out after {timeout_ms} ms waiting for the pattern \"{pattern}\"; the last received text was {received:?}"
    )]
    Timeout {
        /// The text of the pattern.
        pattern: String,
        /// The time limit, in milliseconds.
        timeout_ms: u64,
        /// The end of the text that was received and not matched, at most
        /// [`EXCERPT_LIMIT`](crate::EXCERPT_LIMIT) bytes. It starts with `...` when it is cut.
        received: String,
    },
    /// The device left.
    #[error(
        "the device disconnected{}; the last received text was {received:?}",
        waiting(.waiting_for)
    )]
    Disconnected {
        /// The text of the pattern that the session waited for, when it waited for one.
        waiting_for: Option<String>,
        /// The end of the text that was received and not matched, as in [`Error::Timeout`].
        received: String,
    },
    /// The port failed in another way.
    #[error("transport error: {message}")]
    Transport {
        /// What the port reported.
        message: String,
    },
    /// The clock did not move while the port returned from many reads in a row. A port that does
    /// not wait for its time limit, or a clock that does not run, would otherwise make the wait
    /// endless.
    #[error("the clock did not move during {reads} reads")]
    ClockStopped {
        /// The number of reads.
        reads: u32,
    },
    /// The buffer of received text cannot grow.
    #[error("cannot reserve {bytes} bytes for the received text")]
    OutOfMemory {
        /// The number of bytes that the buffer asked for.
        bytes: u64,
    },
}

/// ` while waiting for the pattern "..."`, or nothing.
fn waiting(pattern: &Option<String>) -> String {
    match pattern {
        Some(pattern) => alloc::format!(" while waiting for the pattern \"{pattern}\""),
        None => String::new(),
    }
}
