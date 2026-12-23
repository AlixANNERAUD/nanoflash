//! The text that a device sent, kept in a bounded buffer, and the rules that find a match in it.
//!
//! The [`Receiver`] does no input or output and reads no clock: its caller gives it the bytes and
//! the time. The command of `nanoflash` uses it inside the loop of the monitor, and [`Session`]
//! uses it over a port.
//!
//! [`Session`]: crate::Session

use crate::Error;
use crate::pattern::{Match, Pattern};
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

/// The default maximum size of the buffer, in bytes.
pub const DEFAULT_BUFFER_LIMIT: usize = 64 * 1024;
/// The smallest maximum size of the buffer, in bytes. A smaller value is raised to this one.
pub const MINIMUM_BUFFER_LIMIT: usize = 1024;
/// The largest maximum size of the buffer, in bytes. A larger value is lowered to this one.
pub const MAXIMUM_BUFFER_LIMIT: usize = 16 * 1024 * 1024;
/// The most bytes of received text that an error shows.
pub const EXCERPT_LIMIT: usize = 512;

/// The bytes that a device sent and that no match has taken yet.
///
/// The buffer has at most the limit of the receiver, in bytes. When more bytes come, the receiver
/// drops the oldest bytes first and counts them in [`Receiver::dropped`]. A pattern is searched
/// in all the bytes that wait, each time that bytes arrive, so a match is missed only when it
/// starts in dropped bytes: when it is longer than the limit minus the size of one push.
#[derive(Debug)]
pub struct Receiver {
    bytes: Vec<u8>,
    limit: usize,
    dropped: u64,
    /// The start of the quiet time: the last byte, or a later restart.
    quiet_since: Duration,
}

impl Receiver {
    /// An empty receiver. `limit` is the most bytes that it keeps, between
    /// [`MINIMUM_BUFFER_LIMIT`] and [`MAXIMUM_BUFFER_LIMIT`]. `now` is the time of the clock: a
    /// receiver that got no byte yet counts its quiet time from it.
    pub fn new(limit: usize, now: Duration) -> Receiver {
        Receiver {
            bytes: Vec::new(),
            limit: limit.clamp(MINIMUM_BUFFER_LIMIT, MAXIMUM_BUFFER_LIMIT),
            dropped: 0,
            quiet_since: now,
        }
    }

    /// Adds `bytes`, received at `now`. A push of no bytes changes nothing, so it does not end a
    /// quiet time. Only the last bytes of `bytes` that fit in the limit are copied.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`] when the buffer cannot grow. The new bytes are then lost.
    pub fn push(&mut self, bytes: &[u8], now: Duration) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.restart_quiet(now);
        let skipped = bytes.len().saturating_sub(self.limit);
        let kept = bytes.get(skipped..).unwrap_or_default();
        let excess = (self.bytes.len().saturating_add(kept.len())).saturating_sub(self.limit);
        self.bytes.drain(..excess.min(self.bytes.len()));
        self.dropped = self
            .dropped
            .saturating_add(skipped as u64)
            .saturating_add(excess as u64);
        self.bytes
            .try_reserve(kept.len())
            .map_err(|_| Error::OutOfMemory {
                bytes: kept.len() as u64,
            })?;
        self.bytes.extend_from_slice(kept);
        Ok(())
    }

    /// Starts the quiet time again at `now`. Use it after a send and at the start of a wait, so
    /// that only the silence that was observed after that time counts.
    pub fn restart_quiet(&mut self, now: Duration) {
        self.quiet_since = self.quiet_since.max(now);
    }

    /// Drops the bytes that wait, such as the text of a connection that ended.
    pub fn clear(&mut self) {
        self.bytes.clear();
    }

    /// The bytes that wait.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// How many bytes the receiver dropped because it passed its limit.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// How long the device has sent nothing, at `now`.
    pub fn quiet_for(&self, now: Duration) -> Duration {
        now.saturating_sub(self.quiet_since)
    }

    /// The first match of `pattern` in the bytes that wait. The match and the bytes before it
    /// leave the buffer; the bytes after it stay for the next search.
    pub fn find(&mut self, pattern: &Pattern) -> Option<Match> {
        let hit = pattern.first(&self.bytes)?;
        let found = Match::from_hit(&self.bytes, &hit);
        self.bytes.drain(..hit.end.min(self.bytes.len()));
        Some(found)
    }

    /// The prompt that `pattern` finds, when the device has been quiet for `quiet` at `now`.
    ///
    /// The prompt is the last match of `pattern` in the bytes that wait. It counts only when
    /// nothing but ASCII white space follows it: other bytes after the prompt mean that the
    /// device went on, so the prompt is stale. When there is a prompt, all the bytes that wait
    /// leave the buffer, so the same prompt cannot be found again and an earlier prompt in the
    /// same bytes is never answered. [`Match::before`] holds the text before the prompt, earlier
    /// prompts included.
    pub fn prompt(&mut self, pattern: &Pattern, quiet: Duration, now: Duration) -> Option<Match> {
        if self.quiet_for(now) < quiet {
            return None;
        }
        let hit = pattern.last(&self.bytes)?;
        let after = self.bytes.get(hit.end..)?;
        if !after.iter().all(u8::is_ascii_whitespace) {
            return None;
        }
        let found = Match::from_hit(&self.bytes, &hit);
        self.bytes.clear();
        Some(found)
    }

    /// The end of the text that waits, for an error message: at most [`EXCERPT_LIMIT`] bytes,
    /// starting with `...` when the text is longer.
    pub fn excerpt(&self) -> String {
        match self
            .bytes
            .len()
            .checked_sub(EXCERPT_LIMIT)
            .filter(|n| *n > 0)
        {
            Some(cut) => {
                let mut excerpt = String::from("...");
                excerpt.push_str(&String::from_utf8_lossy(
                    self.bytes.get(cut..).unwrap_or_default(),
                ));
                excerpt
            }
            None => String::from_utf8_lossy(&self.bytes).into_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Duration = Duration::ZERO;

    fn ms(count: u64) -> Duration {
        Duration::from_millis(count)
    }

    fn pattern(text: &str) -> Pattern {
        Pattern::new(text).unwrap()
    }

    fn receiver_with(text: &str) -> Receiver {
        let mut receiver = Receiver::new(DEFAULT_BUFFER_LIMIT, START);
        receiver.push(text.as_bytes(), START).unwrap();
        receiver
    }

    #[test]
    fn a_match_takes_the_text_up_to_its_end() {
        let mut receiver = receiver_with("boot ok\r\nlogin: \r\nrest");
        let found = receiver.find(&pattern("login: ")).unwrap();
        assert_eq!(found.before, "boot ok\r\n");
        assert_eq!(found.matched, "login: ");
        assert_eq!(receiver.bytes(), b"\r\nrest");
        assert!(receiver.find(&pattern("login: ")).is_none());
    }

    #[test]
    fn the_first_match_is_taken() {
        let mut receiver = receiver_with("a1 a2 a3");
        assert_eq!(receiver.find(&pattern(r"a\d")).unwrap().matched, "a1");
        assert_eq!(receiver.find(&pattern(r"a\d")).unwrap().matched, "a2");
    }

    #[test]
    fn the_oldest_bytes_are_dropped_and_counted() {
        let mut receiver = Receiver::new(1, START);
        // The limit is raised to the minimum.
        receiver.push(&[b'a'; MINIMUM_BUFFER_LIMIT], START).unwrap();
        assert_eq!(receiver.dropped(), 0);
        receiver.push(b"0123456789", START).unwrap();
        assert_eq!(receiver.bytes().len(), MINIMUM_BUFFER_LIMIT);
        assert_eq!(receiver.dropped(), 10);
        assert!(receiver.bytes().ends_with(b"0123456789"));
    }

    #[test]
    fn the_limit_is_bounded_at_both_ends() {
        let small = Receiver::new(0, START);
        assert_eq!(small.limit, MINIMUM_BUFFER_LIMIT);
        let large = Receiver::new(usize::MAX, START);
        assert_eq!(large.limit, MAXIMUM_BUFFER_LIMIT);
    }

    #[test]
    fn bytes_that_are_not_utf8_become_replacement_characters() {
        let mut receiver = Receiver::new(DEFAULT_BUFFER_LIMIT, START);
        receiver.push(b"ab\xffcd", START).unwrap();
        let found = receiver.find(&pattern("cd")).unwrap();
        assert_eq!(found.before, "ab\u{fffd}");
    }

    #[test]
    fn a_match_can_span_two_pushes() {
        let mut receiver = receiver_with("log");
        assert!(receiver.find(&pattern("login")).is_none());
        receiver.push(b"in: ", ms(5)).unwrap();
        assert_eq!(receiver.find(&pattern("login")).unwrap().before, "");
    }

    #[test]
    fn the_excerpt_is_bounded() {
        let receiver = receiver_with("short");
        assert_eq!(receiver.excerpt(), "short");
        let long = "x".repeat(EXCERPT_LIMIT * 3) + "end";
        let excerpt = receiver_with(&long).excerpt();
        assert_eq!(excerpt.len(), EXCERPT_LIMIT + 3);
        assert!(excerpt.starts_with("...x"));
        assert!(excerpt.ends_with("xend"));
    }

    #[test]
    fn quiet_time_counts_from_the_last_push_with_bytes() {
        let mut receiver = Receiver::new(DEFAULT_BUFFER_LIMIT, ms(10));
        assert_eq!(receiver.quiet_for(ms(40)), ms(30));
        receiver.push(b"x", ms(50)).unwrap();
        receiver.push(b"", ms(90)).unwrap();
        assert_eq!(receiver.quiet_for(ms(100)), ms(50));
        // A time before the last byte is a quiet time of zero.
        assert_eq!(receiver.quiet_for(ms(20)), Duration::ZERO);
    }

    #[test]
    fn a_prompt_needs_the_quiet_time() {
        let mut receiver = receiver_with("login: ");
        let login = pattern("login: ");
        assert!(receiver.prompt(&login, ms(500), ms(499)).is_none());
        assert!(receiver.prompt(&login, ms(500), ms(500)).is_some());
    }

    #[test]
    fn the_last_prompt_wins_and_everything_leaves() {
        let mut receiver = receiver_with("login: login: ");
        let found = receiver.prompt(&pattern("login: "), ms(0), ms(0)).unwrap();
        assert_eq!(found.before, "login: ");
        assert!(receiver.bytes().is_empty());
        assert!(receiver.prompt(&pattern("login: "), ms(0), ms(0)).is_none());
    }

    #[test]
    fn a_prompt_with_text_after_it_is_stale() {
        let mut receiver = receiver_with("login: starting services\r\n");
        assert!(receiver.prompt(&pattern("login: "), ms(0), ms(0)).is_none());
        // The text stays: a later prompt is found after it.
        receiver.push(b"login: ", ms(1)).unwrap();
        assert!(receiver.prompt(&pattern("login: "), ms(0), ms(1)).is_some());
    }

    #[test]
    fn only_white_space_may_follow_a_prompt() {
        let mut receiver = receiver_with("Press Enter\r\n \t");
        assert!(
            receiver
                .prompt(&pattern("Press Enter"), ms(0), ms(0))
                .is_some()
        );
    }
}
