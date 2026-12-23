//! A scripted session over a serial port.

use crate::receiver::{DEFAULT_BUFFER_LIMIT, Receiver};
use crate::{Error, Match, Pattern};
use alloc::string::ToString;
use core::time::Duration;
use nanoflash_layout::transport::{Clock, SerialPort, TransportError};

/// The size of the buffer of one read.
const READ_SIZE: usize = 4096;
/// The longest wait of one read. A shorter wait than the time limit lets the session look at the
/// clock often, and keeps a very large time limit away from the port.
const MAXIMUM_READ: Duration = Duration::from_millis(250);
/// How many reads in a row may return no data without the clock moving, before the session
/// stops with [`Error::ClockStopped`].
const MAXIMUM_STALLED_READS: u32 = 1000;
/// The same limit when the last read returned data. It is larger, because a clock with a coarse
/// resolution can stay the same for many reads of a fast port.
const MAXIMUM_STALLED_DATA_READS: u32 = 10_000;

/// The options of a [`Session`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SessionOptions {
    /// The most bytes of received text that the session keeps. The default is
    /// [`DEFAULT_BUFFER_LIMIT`]. See [`Receiver`] for what happens to older text.
    pub buffer_limit: usize,
}

impl Default for SessionOptions {
    fn default() -> Self {
        SessionOptions {
            buffer_limit: DEFAULT_BUFFER_LIMIT,
        }
    }
}

impl SessionOptions {
    /// The options with another maximum size of the buffer.
    #[must_use]
    pub fn with_buffer_limit(mut self, buffer_limit: usize) -> Self {
        self.buffer_limit = buffer_limit;
        self
    }
}

/// A scripted session: send text to a device and wait for what it answers.
///
/// A session owns its port and reads it only inside [`Session::expect`] and
/// [`Session::answer_when_quiet`]. Between two calls the port is not read, so the operating
/// system or the browser keeps what the device sends. The next call reads it. Every wait is
/// bounded by a time limit that the clock measures, also when the device sends text that does not
/// match.
pub struct Session<P, C> {
    port: P,
    clock: C,
    receiver: Receiver,
    stalled: u32,
}

impl<P: SerialPort, C: Clock> Session<P, C> {
    /// A session over `port`, with the default options. `clock` measures every time limit.
    pub fn new(port: P, clock: C) -> Self {
        Self::with_options(port, clock, &SessionOptions::default())
    }

    /// A session over `port` with `options`.
    pub fn with_options(port: P, clock: C, options: &SessionOptions) -> Self {
        let receiver = Receiver::new(options.buffer_limit, clock.now());
        Session {
            port,
            clock,
            receiver,
            stalled: 0,
        }
    }

    /// Ends the session and gives the port back. The text that was received and not matched is
    /// lost.
    pub fn into_port(self) -> P {
        self.port
    }

    /// The port, for what a session does not do, such as setting the baud rate.
    pub fn port_mut(&mut self) -> &mut P {
        &mut self.port
    }

    /// The bytes that were received and not matched yet.
    pub fn received(&self) -> &[u8] {
        self.receiver.bytes()
    }

    /// How many bytes the session dropped because its buffer was full.
    pub fn dropped(&self) -> u64 {
        self.receiver.dropped()
    }

    /// Sends `text` to the device, as UTF-8.
    pub async fn send(&mut self, text: &str) -> Result<(), Error> {
        self.send_bytes(text.as_bytes()).await
    }

    /// Sends `bytes` to the device.
    pub async fn send_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        match self.port.write(bytes).await {
            Ok(()) => Ok(()),
            Err(error) => Err(self.failure(&error, None)),
        }
    }

    /// Waits until `pattern` matches the received text, for at most `timeout`.
    ///
    /// The match is the first one in the text that waits. The text up to its end leaves the
    /// buffer: the next call starts after the match. The result holds the text before the match
    /// and the match itself.
    ///
    /// # Errors
    ///
    /// [`Error::Timeout`] when `timeout` passes first, with the end of the text that did not
    /// match, and [`Error::Disconnected`] when the device leaves.
    pub async fn expect(&mut self, pattern: &Pattern, timeout: Duration) -> Result<Match, Error> {
        let deadline = self.clock.now().saturating_add(timeout);
        // A search is needed only when new bytes came, except the first one.
        let mut search = true;
        loop {
            if search && let Some(found) = self.receiver.find(pattern) {
                return Ok(found);
            }
            let now = self.clock.now();
            if now >= deadline {
                return Err(self.timeout(pattern, timeout));
            }
            let limit = deadline.saturating_sub(now).min(MAXIMUM_READ);
            search = self.fill(limit, Some(pattern)).await?;
        }
    }

    /// Waits until the device has sent nothing for `quiet`, then sends `answer` if the last text
    /// of the device is a prompt that `pattern` matches. Waits for at most `timeout`.
    ///
    /// Use it when the device may still send text that you cannot tell the end of, such as the
    /// boot messages of a board: an answer sent early is lost or answers a prompt that is no
    /// longer there. The rules are:
    ///
    /// - The session sends nothing while the device is not quiet. The quiet time counts from the
    ///   latest of the start of the call (a [`Session::send`] is always before it) and the last
    ///   byte. The session answers only after a read that returned no data, so a text that waits
    ///   in the port is read first. Time between two calls is never quiet time.
    /// - The prompt is the last match of `pattern` in the text that waits, and only white space may
    ///   follow it. If the device printed anything else after the prompt, the prompt is stale and
    ///   the session waits for the device to print one again.
    /// - The session answers once. All the text that waited leaves the buffer, so the same
    ///   prompt is not answered again and an earlier prompt in that text is not answered at all.
    ///
    /// The result holds the text before the prompt and the prompt. `quiet` must be longer than the
    /// longest pause of the device while it is not at its prompt: a device that prints its prompt
    /// again after a longer pause gets one answer for each prompt that the session found.
    ///
    /// # Errors
    ///
    /// [`Error::Timeout`] when `timeout` passes before an answer is sent, and
    /// [`Error::Disconnected`] when the device leaves.
    pub async fn answer_when_quiet(
        &mut self,
        pattern: &Pattern,
        answer: &str,
        quiet: Duration,
        timeout: Duration,
    ) -> Result<Match, Error> {
        let start = self.clock.now();
        self.receiver.restart_quiet(start);
        let deadline = start.saturating_add(timeout);
        // Only a read that returned no data shows that the port holds nothing more.
        let mut drained = false;
        loop {
            let now = self.clock.now();
            if drained && let Some(found) = self.receiver.prompt(pattern, quiet, now) {
                self.send(answer).await?;
                return Ok(found);
            }
            if now >= deadline {
                return Err(self.timeout(pattern, timeout));
            }
            let left = deadline.saturating_sub(now);
            let remaining_quiet = quiet.saturating_sub(self.receiver.quiet_for(now));
            // While the device is not quiet yet, wake up when it would be. After that, wait for
            // new text: the prompt that is missing can only come with it. When no read found the
            // port empty yet, only look at the text that waits.
            let limit = match (remaining_quiet.is_zero(), drained) {
                (false, _) => left.min(remaining_quiet),
                (true, true) => left,
                (true, false) => Duration::ZERO,
            };
            drained = !self.fill(limit.min(MAXIMUM_READ), Some(pattern)).await?;
        }
    }

    /// Reads once, for at most `limit`, and keeps what arrives. Returns whether bytes arrived.
    async fn fill(
        &mut self,
        limit: Duration,
        waiting_for: Option<&Pattern>,
    ) -> Result<bool, Error> {
        let mut buffer = [0u8; READ_SIZE];
        let before = self.clock.now();
        let count = match self.port.read(&mut buffer, limit).await {
            Ok(count) => count,
            Err(error) => return Err(self.failure(&error, waiting_for)),
        };
        let now = self.clock.now();
        if now > before {
            self.stalled = 0;
        } else {
            self.stalled = self.stalled.saturating_add(1);
            let most = if count == 0 {
                MAXIMUM_STALLED_READS
            } else {
                MAXIMUM_STALLED_DATA_READS
            };
            if self.stalled >= most {
                return Err(Error::ClockStopped {
                    reads: self.stalled,
                });
            }
        }
        if count == 0 {
            return Ok(false);
        }
        self.receiver
            .push(buffer.get(..count).unwrap_or_default(), now)?;
        Ok(true)
    }

    fn timeout(&self, pattern: &Pattern, timeout: Duration) -> Error {
        Error::Timeout {
            pattern: pattern.as_str().to_string(),
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            received: self.receiver.excerpt(),
        }
    }

    fn failure(&self, error: &TransportError, waiting_for: Option<&Pattern>) -> Error {
        match error {
            TransportError::Disconnected => Error::Disconnected {
                waiting_for: waiting_for.map(|pattern| pattern.as_str().to_string()),
                received: self.receiver.excerpt(),
            },
            other => Error::Transport {
                message: other.to_string(),
            },
        }
    }
}
