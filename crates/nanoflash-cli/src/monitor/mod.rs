//! The serial monitor: shows what a board writes, sends what the user types and follows the
//! board when it leaves and comes back.

pub mod console;
pub mod defmt;
pub mod end;
pub mod lines;
pub mod ports;
pub mod script;

use defmt::{DefmtDecoder, DefmtFrame, Piece};
use end::{EndConditions, Ending, Matcher, Timer};
use lines::{Line, LineSplitter, MALFORMED_TEXT, Record, defmt_summary, defmt_text, json_line};
use nanoflash::Error;
use nanoflash::transport::{Duration, SerialPort, Signals, TransportError};
use ports::{MonitorPorts, MonitorTarget};
use script::{Cause, Driver, Poll};
use std::rc::Rc;
use std::time::{Instant, SystemTime};

/// How long one read waits for the device. The monitor looks at the input at least this often.
pub const READ_TIMEOUT: Duration = Duration::from_millis(20);
/// How long the monitor waits for a device that left, by default.
pub const RECONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The pause between two tries to open the device again.
pub const RECONNECT_INTERVAL: Duration = Duration::from_millis(250);
/// A replayed session fails after this many empty reads in a row with no input.
pub const REPLAY_IDLE_READS: u32 = 100;
/// How long the device must send no byte before the monitor gives out the unfinished line, with
/// `--json` and `--raw`. In a replayed session, the pause is a wait of the transcript for input
/// or a `! timeout` step: see `Stream::idle`.
pub const IDLE_FLUSH: Duration = Duration::from_millis(100);
/// How long a part of a line may wait, from its first byte, before the monitor gives it out
/// although the device goes on sending bytes, with `--json` and `--raw`.
pub const MAXIMUM_PART_AGE: Duration = Duration::from_millis(200);
/// The size of the read buffer.
const BUFFER_SIZE: usize = 4096;
/// The most input that the monitor keeps while no port is open, in bytes.
const PENDING_INPUT_LIMIT: usize = 64 * 1024;

/// What the user did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// Nothing.
    Nothing,
    /// Bytes to send to the device.
    Send(Vec<u8>),
    /// Stop the monitor.
    Quit,
}

/// The terminal side of the monitor.
pub trait Console {
    /// Takes the input that is ready. Must not wait.
    fn input(&mut self) -> Input;
    /// Whether no input can ever come again: the source is closed and everything it gave was
    /// taken.
    fn input_closed(&self) -> bool;
    /// Shows bytes of the device, or a line of JSON.
    fn output(&mut self, bytes: &[u8]) -> std::io::Result<()>;
    /// Shows a note for the user, on standard error.
    fn note(&mut self, text: &str);
}

/// The options of a monitor.
#[derive(Debug, Clone)]
pub struct MonitorOptions {
    /// The baud rate of the port.
    pub baud_rate: u32,
    /// Print JSON lines instead of the raw output.
    pub json: bool,
    /// The input goes to the device unchanged (`--raw`). With `json`, the monitor gives out the
    /// unfinished line as a `line` record with `"complete": false` when the device sends no byte
    /// for [`IDLE_FLUSH`] or when the first byte of the line waits for [`MAXIMUM_PART_AGE`], so
    /// that a prompt shows before its line ending. Without `json`, it changes nothing: the human
    /// output already shows every byte at once.
    pub raw: bool,
    /// The state of DTR and RTS after each open.
    pub signals: Signals,
    /// How long to wait for a device that left.
    pub reconnect_timeout: Duration,
    /// The texts and the time limit that end the run.
    pub end: EndConditions,
}

/// The result of waiting for a port.
enum Opened<Port> {
    Port(Port),
    Quit,
}

pub(crate) fn output_error(error: std::io::Error) -> Error {
    TransportError::Io {
        message: format!("standard output: {error}"),
    }
    .into()
}

/// Shows an event: a JSON line in JSON mode, else a note.
fn emit(
    console: &mut dyn Console,
    options: &MonitorOptions,
    record: &Record<'_>,
    note: &str,
) -> Result<(), Error> {
    if options.json {
        let line = json_line(SystemTime::now(), record);
        console.output(line.as_bytes()).map_err(output_error)
    } else {
        console.note(note);
        Ok(())
    }
}

/// What the monitor shows of the bytes of a device: the lines of text and, with a decoder, the
/// defmt frames among them.
struct Stream {
    /// Splits the text into lines for the JSON records and for the end conditions.
    splitter: LineSplitter,
    defmt: Option<DefmtDecoder>,
    /// Whether the last byte shown, in human mode, ended a line.
    at_line_start: bool,
    /// Checks each line against the end conditions.
    matcher: Matcher,
    /// Whether the lines are checked, so the splitter runs in human mode too.
    watching: bool,
    /// The parts of the current line that an idle flush showed. They are not checked when they
    /// are shown: the end conditions check the whole line, when it ends. The text of at most
    /// [`lines::MAXIMUM_LINE`] bytes of the device, because the splitter cuts a line at that
    /// size. Bytes that are not UTF-8 become longer when they are decoded, so the text can be up
    /// to 3 times longer.
    shown: String,
    /// When the device last sent a byte. Set only when the idle flush is on.
    last_bytes: Option<Duration>,
    /// When the first byte of the part that waits in the splitter came. Set only when the idle
    /// flush is on.
    part_since: Option<Duration>,
    /// The text that the script of `--expect` has not read yet: the text of the device, and the
    /// summary of each defmt frame on a line of its own. Kept only when there is a script.
    observed: Option<Vec<u8>>,
}

impl Stream {
    fn new(defmt: Option<DefmtDecoder>, end: &EndConditions) -> Self {
        Stream {
            splitter: LineSplitter::new(),
            defmt,
            at_line_start: true,
            matcher: Matcher::new(end),
            watching: end.watches_lines(),
            shown: String::new(),
            last_bytes: None,
            part_since: None,
            observed: end.script.as_ref().map(|_| Vec::new()),
        }
    }

    /// The text that the script has not read yet.
    fn take_observed(&mut self) -> Vec<u8> {
        self.observed
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Whether a line decided the run.
    fn decided(&self) -> bool {
        self.matcher.decision().is_some()
    }

    /// Shows the bytes that the device sent.
    fn push(
        &mut self,
        bytes: &[u8],
        console: &mut dyn Console,
        options: &MonitorOptions,
    ) -> Result<(), Error> {
        if options.json && options.raw {
            self.last_bytes = Some(options.end.clock.now());
        }
        match self.defmt.as_mut() {
            Some(decoder) => {
                let pieces = decoder.push(bytes);
                self.show(pieces, console, options)
            }
            None => self.text(bytes, console, options),
        }
    }

    /// Shows what is left when the device leaves or the monitor ends: a byte that may have
    /// started a frame, a frame that did not end, and, in JSON mode, the unfinished line.
    fn finish(&mut self, console: &mut dyn Console, options: &MonitorOptions) -> Result<(), Error> {
        if let Some(decoder) = self.defmt.as_mut() {
            let pieces = decoder.finish();
            self.show(pieces, console, options)?;
        }
        self.flush_line(console, options)
    }

    fn show(
        &mut self,
        pieces: Vec<Piece>,
        console: &mut dyn Console,
        options: &MonitorOptions,
    ) -> Result<(), Error> {
        for piece in pieces {
            match piece {
                Piece::Text(bytes) => self.text(&bytes, console, options)?,
                Piece::Frame(frame) if options.json => {
                    self.flush_line(console, options)?;
                    self.matcher.check(&defmt_summary(&frame));
                    self.observe_frame(&frame);
                    let text = json_line(SystemTime::now(), &Record::Defmt(&frame));
                    console.output(text.as_bytes()).map_err(output_error)?;
                }
                Piece::Malformed if options.json => {
                    self.flush_line(console, options)?;
                    let text = json_line(SystemTime::now(), &Record::MalformedDefmt);
                    console.output(text.as_bytes()).map_err(output_error)?;
                }
                Piece::Frame(frame) => {
                    // A line of text that a frame interrupts is complete: check it first.
                    self.flush_line(console, options)?;
                    self.matcher.check(&defmt_summary(&frame));
                    self.observe_frame(&frame);
                    self.own_line(&defmt_text(&frame), console)?
                }
                Piece::Malformed => self.own_line(MALFORMED_TEXT, console)?,
            }
        }
        Ok(())
    }

    /// Gives the script the summary of a defmt frame, as a line of text.
    fn observe_frame(&mut self, frame: &DefmtFrame) {
        if let Some(observed) = self.observed.as_mut() {
            observed.extend_from_slice(defmt_summary(frame).as_bytes());
            observed.push(b'\n');
        }
    }

    /// Shows text of the device.
    fn text(
        &mut self,
        bytes: &[u8],
        console: &mut dyn Console,
        options: &MonitorOptions,
    ) -> Result<(), Error> {
        if let Some(observed) = self.observed.as_mut() {
            observed.extend_from_slice(bytes);
        }
        if options.json || self.watching {
            let waited = self.splitter.has_pending();
            let lines = self.splitter.push(bytes);
            // The part that waits now started with these bytes, unless it started before and no
            // line ended in them.
            let continued = waited && lines.is_empty();
            for line in lines {
                self.check_line(&line);
                if options.json {
                    let text = json_line(SystemTime::now(), &Record::Line(&line));
                    console.output(text.as_bytes()).map_err(output_error)?;
                }
            }
            if !self.splitter.has_pending() {
                self.part_since = None;
            } else if !continued {
                self.part_since = self.last_bytes;
            }
        }
        if options.json {
            Ok(())
        } else {
            if let Some(last) = bytes.last() {
                self.at_line_start = *last == b'\n';
            }
            console.output(bytes).map_err(output_error)
        }
    }

    /// Shows `text`, which ends with a newline, after a line break if a line is open.
    fn own_line(&mut self, text: &str, console: &mut dyn Console) -> Result<(), Error> {
        if !self.at_line_start {
            console.output(b"\n").map_err(output_error)?;
        }
        self.at_line_start = true;
        console.output(text.as_bytes()).map_err(output_error)
    }

    /// Ends the unfinished line: checks it against the end conditions and, in JSON mode, shows
    /// it.
    fn flush_line(
        &mut self,
        console: &mut dyn Console,
        options: &MonitorOptions,
    ) -> Result<(), Error> {
        self.part_since = None;
        if options.json || self.watching {
            match self.splitter.flush() {
                Some(line) => {
                    self.check_line(&line);
                    if options.json {
                        let text = json_line(SystemTime::now(), &Record::Line(&line));
                        console.output(text.as_bytes()).map_err(output_error)?;
                    }
                }
                // An idle flush showed the whole line already: only the check is left.
                None if !self.shown.is_empty() => {
                    let whole = std::mem::take(&mut self.shown);
                    self.matcher.check(&whole);
                }
                None => {}
            }
        }
        Ok(())
    }

    /// Checks a line of the splitter against the end conditions. It checks the whole line: the
    /// parts that an idle flush showed before, then `line`.
    fn check_line(&mut self, line: &Line) {
        if self.shown.is_empty() {
            self.matcher.check_line(line);
            return;
        }
        let mut whole = std::mem::take(&mut self.shown);
        whole.push_str(&line.text);
        // A pause fell between a carriage return and its line feed.
        if line.complete && line.text.is_empty() && whole.ends_with('\r') {
            whole.pop();
        }
        self.matcher.check(&whole);
    }

    /// Shows the unfinished line as an incomplete `line` record when the device sent no byte for
    /// [`IDLE_FLUSH`], or when its first byte came [`MAXIMUM_PART_AGE`] ago: a device that sends
    /// a byte every 50 ms never has a pause. Does nothing without `--json` and `--raw`.
    ///
    /// The time comes from the clock of the end conditions, so that a test can set it. With
    /// `waiting`, the monitor reads a replayed session whose transcript waits for input or
    /// reaches a `! timeout` step: the pause is a state of the replay, not of the clock, because
    /// a replay must not depend on how fast the reads come. The part is due at once.
    ///
    /// The end conditions do not check the part: they check the whole line when it ends.
    fn idle(
        &mut self,
        console: &mut dyn Console,
        options: &MonitorOptions,
        waiting: bool,
    ) -> Result<(), Error> {
        if !(options.json && options.raw) || !self.splitter.has_pending() {
            return Ok(());
        }
        if !waiting {
            let now = options.end.clock.now();
            let passed = |since: Option<Duration>, limit: Duration| {
                since.is_some_and(|at| now.saturating_sub(at) >= limit)
            };
            if !passed(self.last_bytes, IDLE_FLUSH) && !passed(self.part_since, MAXIMUM_PART_AGE) {
                return Ok(());
            }
        }
        if let Some(line) = self.splitter.flush_idle() {
            if self.watching {
                self.shown.push_str(&line.text);
            }
            let text = json_line(SystemTime::now(), &Record::Line(&line));
            console.output(text.as_bytes()).map_err(output_error)?;
        }
        // Bytes of an unfinished character can stay: they start the next part.
        self.part_since = if self.splitter.has_pending() {
            self.last_bytes
        } else {
            None
        };
        Ok(())
    }
}

/// Opens the port of `target`. Tries once at least, then until `options.reconnect_timeout`
/// has passed or the time limit of the run has passed. Looks at the input between two tries,
/// and adds the input to send to `pending`: the device gets it when its port is open. When the
/// input that waits would pass [`PENDING_INPUT_LIMIT`], the monitor drops all the input that
/// arrives until the port is open, with one note. The device then gets the input that was kept,
/// and the input that arrives after the port is open.
///
/// A run needs its device: the time limit that passes while no port is open is an error, as
/// the reconnect timeout is, and never a pass.
///
/// When the time has passed, the error is the last one that is not "not found" or "gone": a
/// device that is there but cannot be opened (no permission) must not look like a missing one.
async fn open_within<P: MonitorPorts>(
    ports: &mut P,
    target: &MonitorTarget,
    options: &MonitorOptions,
    console: &mut dyn Console,
    timer: &Timer<'_>,
    pending: &mut Vec<u8>,
) -> Result<Opened<P::Port>, Error> {
    let start = Instant::now();
    let mut cause = None;
    let mut dropping = false;
    loop {
        match ports.open_target(target, options.baud_rate).await {
            Ok(port) => return Ok(Opened::Port(port)),
            // A transcript that diverged cannot recover.
            Err(error @ TransportError::Replay { .. }) => return Err(error.into()),
            Err(TransportError::NotFound { .. } | TransportError::Disconnected) => {}
            Err(error) => cause = Some(error),
        }
        if start.elapsed() >= options.reconnect_timeout || timer.expired() {
            return Err(cause
                .unwrap_or_else(|| TransportError::NotFound {
                    filter: target.to_string(),
                })
                .into());
        }
        match console.input() {
            Input::Send(bytes)
                if !dropping
                    && pending.len().saturating_add(bytes.len()) <= PENDING_INPUT_LIMIT =>
            {
                pending.extend_from_slice(&bytes);
            }
            Input::Send(_) if dropping => {}
            Input::Send(_) => {
                dropping = true;
                console.note(&format!(
                    "no port is open and the input that waits would pass {PENDING_INPUT_LIMIT} bytes: the input is dropped until the port is open"
                ));
            }
            Input::Quit => return Ok(Opened::Quit),
            Input::Nothing => {}
        }
        std::thread::sleep(RECONNECT_INTERVAL);
    }
}

/// Sets the lines of a new port and reports it.
async fn start<P: MonitorPorts>(
    ports: &P,
    port: &mut P::Port,
    target: &MonitorTarget,
    options: &MonitorOptions,
    console: &mut dyn Console,
) -> Result<(), Error> {
    let name = ports.name(port, target);
    if let Err(error) = port.set_signals(options.signals).await {
        console.note(&format!("could not set DTR and RTS on {name}: {error}"));
    }
    emit(
        console,
        options,
        &Record::Connected(&name),
        &format!("connected to {name}"),
    )
}

/// Writes `bytes` to the port. Returns `true` when the device left.
async fn send<Port: SerialPort>(port: &mut Port, bytes: &[u8]) -> Result<bool, Error> {
    match port.write(bytes).await {
        Ok(()) => Ok(false),
        Err(TransportError::Disconnected) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

/// What the script wants after a poll.
enum Scripted {
    /// The script goes on.
    Going,
    /// The device left while the script sent bytes.
    Lost,
    /// The script ended the run.
    Ended(Ending),
}

/// Tells the script about a read of `count` bytes and runs the steps that can run. The bytes
/// that a step sends go to the port, and then a `sent` record tells their step and their number,
/// not their content: a script may hold a password.
async fn drive<Port: SerialPort>(
    driver: &mut Driver<'_>,
    stream: &mut Stream,
    count: usize,
    port: &mut Port,
    now: &dyn Fn() -> Duration,
    console: &mut dyn Console,
    options: &MonitorOptions,
) -> Result<Scripted, Error> {
    let observed = stream.take_observed();
    if count == 0 && observed.is_empty() {
        driver.idle();
    } else {
        driver
            .received(&observed, now())
            .map_err(|error| TransportError::Io {
                message: error.to_string(),
            })?;
    }
    loop {
        match driver.poll(now()) {
            Poll::Wait => return Ok(Scripted::Going),
            Poll::Passed => return Ok(Scripted::Ended(Ending::ScriptPassed)),
            Poll::TimedOut(stopped) => {
                return Ok(Scripted::Ended(Ending::ScriptStopped(stopped)));
            }
            Poll::Send { step, bytes } => {
                if send(port, &bytes).await? {
                    return Ok(Scripted::Lost);
                }
                driver.sent(now());
                emit(
                    console,
                    options,
                    &Record::Sent {
                        step,
                        bytes: bytes.len(),
                    },
                    &format!("sent {} bytes for step {step}", bytes.len()),
                )?;
            }
        }
    }
}

/// The ending of a script when a replayed session is used up. The last read counts as time, so
/// a step that ends at that time ends as in a run on a device. A step that would send bytes
/// cannot, because the session is over: the replay ended during it.
fn replay_end_of_script(
    driver: &mut Driver<'_>,
    now: Duration,
    options: &MonitorOptions,
) -> Ending {
    driver.idle();
    match driver.poll(now) {
        Poll::Passed => Ending::ScriptPassed,
        Poll::TimedOut(stopped) => Ending::ScriptStopped(stopped),
        Poll::Wait | Poll::Send { .. } => {
            let cause = match options.end.timeout {
                Some(limit) if now >= limit => Cause::Run(limit),
                _ => Cause::ReplayEnd,
            };
            Ending::ScriptStopped(Box::new(driver.stopped(cause)))
        }
    }
}

/// Ends the monitor: shows what is left of the stream, then, when the user gave end conditions,
/// the result.
///
/// A line that the stream decided, or one that its last flush decides, comes before `fallback`.
///
/// The result is the last output. A replayed session with end conditions must be used up when
/// the run ends: when it is not, that is the error, and no result is shown.
fn conclude<P: MonitorPorts>(
    ports: &P,
    stream: &mut Stream,
    console: &mut dyn Console,
    options: &MonitorOptions,
    fallback: Ending,
) -> Result<Ending, Error> {
    stream.finish(console, options)?;
    let ending = match stream.matcher.take_decision() {
        Some(decision) => Ending::from(decision),
        None => fallback,
    };
    if options.end.is_set() {
        if let Some(Err(error)) = ports.replay() {
            return Err(error.into());
        }
        let note = options.end.describe(&ending);
        emit(console, options, &Record::Ended(&ending), &note)?;
    }
    Ok(ending)
}

/// Follows the output of a port until the user quits, an end condition ends the run, the device
/// does not come back, or a replayed session ends.
///
/// `port` is the port that is already open, if there is one. The monitor sets `DTR` and `RTS`
/// on it too. When the device leaves, the monitor opens `target` again for at most
/// `options.reconnect_timeout`. The wait is bounded: every read waits at most [`READ_TIMEOUT`].
///
/// With `defmt`, the frames among the text of the device are decoded. The decoder ends its
/// stream each time the device leaves, so that half a frame of the old connection does not hide
/// the text of the new one.
///
/// With a script, a device that leaves and comes back discards the text and the quiet time of the
/// old connection. The step that runs stays, and its time limit counts from its start, so the
/// time without a port counts too.
///
/// The end conditions of `options.end` end the run: a line with a `fail_on` text, a line with
/// the `until` text, the time limit counted from the start of this function, or the end of a
/// replayed session. A run with end conditions shows its result last. The monitor reads the
/// time limit after each read of an open port, so a run with a time limit that has a port reads
/// at least once. The time limit passes the run only while a port is open: when it passes
/// while the monitor waits for a device, the run fails with the error of the wait.
pub async fn monitor<P: MonitorPorts>(
    ports: &mut P,
    port: Option<P::Port>,
    target: &MonitorTarget,
    options: &MonitorOptions,
    console: &mut dyn Console,
    defmt: Option<DefmtDecoder>,
) -> Result<Ending, Error> {
    let timer = Timer::start(&options.end);
    let mut stream = Stream::new(defmt, &options.end);
    // Input that waits for the port: the input read while no port is open, and, in a replayed
    // session, the input that waits for an empty read (a replay must not depend on how fast the
    // reads come).
    let mut pending: Vec<u8> = Vec::new();
    let mut port = match port {
        Some(port) => port,
        None => match open_within(ports, target, options, console, &timer, &mut pending).await? {
            Opened::Port(port) => port,
            Opened::Quit => {
                return conclude(&*ports, &mut stream, console, options, options.end.quit());
            }
        },
    };
    start(ports, &mut port, target, options, console).await?;
    let mut buffer = [0u8; BUFFER_SIZE];
    let mut empty_reads: u32 = 0;
    let mut last_input = Instant::now();
    let replaying = ports.replay().is_some();
    // The time of the script. A replayed session has no clock: each empty read is one read
    // time, so that a script behaves in a replay as it does on a device.
    let mut replayed = Duration::ZERO;
    // The script starts now: the flash and the wait for the port are not part of its first step.
    // The clock can have run for a long time before.
    let start_of_script = if replaying {
        Duration::ZERO
    } else {
        options.end.clock.now()
    };
    let mut driver = options
        .end
        .script
        .as_ref()
        .map(|script| Driver::new(script, start_of_script));
    loop {
        let mut lost = false;
        // The number of bytes of the last read.
        let mut read = 0;
        match port.read(&mut buffer, READ_TIMEOUT).await {
            Ok(count) if count > 0 => {
                empty_reads = 0;
                read = count;
                let received = buffer.get(..count).unwrap_or_default();
                stream.push(received, console, options)?;
                // A line that decided the run ends it before any input is sent. The decision
                // comes before the ending that is given here.
                if stream.decided() {
                    return conclude(&*ports, &mut stream, console, options, Ending::Stopped);
                }
                // A device that sends a byte often has no pause: its part of a line must not
                // wait for the line end. A replay has no clock: it gives out the part at an
                // empty read.
                if ports.replay().is_none() {
                    stream.idle(console, options, false)?;
                }
                // A device that never stops sending must not hide the input.
                if last_input.elapsed() >= READ_TIMEOUT {
                    last_input = Instant::now();
                    let input = if pending.is_empty() || ports.replay().is_some() {
                        console.input()
                    } else {
                        Input::Send(std::mem::take(&mut pending))
                    };
                    match input {
                        // A real device that never pauses still gets the input.
                        Input::Send(bytes) if ports.replay().is_none() => {
                            lost = send(&mut port, &bytes).await?;
                        }
                        Input::Send(bytes) => pending.extend_from_slice(&bytes),
                        Input::Quit => {
                            return conclude(
                                &*ports,
                                &mut stream,
                                console,
                                options,
                                options.end.quit(),
                            );
                        }
                        Input::Nothing => {}
                    }
                }
            }
            Ok(_) => {
                replayed = replayed.saturating_add(READ_TIMEOUT);
                if let Some(Ok(())) = ports.replay() {
                    let ending = match driver.as_mut() {
                        Some(driver) => replay_end_of_script(driver, replayed, options),
                        None => options.end.replay_end(),
                    };
                    return conclude(&*ports, &mut stream, console, options, ending);
                }
                empty_reads = empty_reads.saturating_add(1);
                stream.idle(console, options, ports.replay().is_some())?;
                last_input = Instant::now();
                let input = if pending.is_empty() {
                    console.input()
                } else {
                    Input::Send(std::mem::take(&mut pending))
                };
                match input {
                    Input::Send(bytes) => {
                        empty_reads = 0;
                        lost = send(&mut port, &bytes).await?;
                    }
                    Input::Quit => {
                        return conclude(
                            &*ports,
                            &mut stream,
                            console,
                            options,
                            options.end.quit(),
                        );
                    }
                    Input::Nothing => {
                        if let Some(Err(error)) = ports.replay()
                            && empty_reads >= REPLAY_IDLE_READS
                            && console.input_closed()
                        {
                            return Err(error.into());
                        }
                    }
                }
                // A replayed read does not wait: pause, so that a replay that waits for the
                // input does not use a whole processor.
                if ports.replay().is_some() {
                    std::thread::sleep(READ_TIMEOUT);
                }
            }
            Err(TransportError::Disconnected) => lost = true,
            Err(error) => return Err(error.into()),
        }
        if !lost && let Some(driver) = driver.as_mut() {
            let clock = Rc::clone(&options.end.clock);
            let now = move || if replaying { replayed } else { clock.now() };
            match drive(driver, &mut stream, read, &mut port, &now, console, options).await? {
                Scripted::Going => {}
                Scripted::Lost => lost = true,
                // A line that the stream decided is read first: `fail_on` wins.
                Scripted::Ended(ending) => {
                    return conclude(&*ports, &mut stream, console, options, ending);
                }
            }
            // A replay has no clock: with a script, the time limit counts replayed time too.
            if !lost
                && replaying
                && let Some(limit) = options.end.timeout
                && replayed >= limit
            {
                let ending = Ending::ScriptStopped(Box::new(driver.stopped(Cause::Run(limit))));
                return conclude(&*ports, &mut stream, console, options, ending);
            }
        }
        // A device that left has not lasted the whole time: the wait for it decides. A replayed
        // script has its own time (above).
        if !lost && !(replaying && driver.is_some()) && timer.expired() {
            let ending = match (&driver, options.end.timeout) {
                (Some(driver), Some(limit)) => {
                    Ending::ScriptStopped(Box::new(driver.stopped(Cause::Run(limit))))
                }
                _ => options.end.time_limit(),
            };
            return conclude(&*ports, &mut stream, console, options, ending);
        }
        if lost {
            stream.finish(console, options)?;
            // The unfinished line of the old connection may decide the run.
            if stream.decided() {
                return conclude(&*ports, &mut stream, console, options, Ending::Stopped);
            }
            emit(console, options, &Record::Disconnected, "the device left")?;
            console.note(&format!(
                "the device left; waiting up to {} s for {target}",
                options.reconnect_timeout.as_secs()
            ));
            // The kernel keeps the name of a device while a file is open on it: close the port
            // that left, or the device comes back under another name.
            drop(port);
            // Input that waited for the old device is not for the new one. Input read during the
            // wait is for the new one.
            pending.clear();
            port = match open_within(ports, target, options, console, &timer, &mut pending).await? {
                Opened::Port(port) => port,
                Opened::Quit => {
                    return conclude(&*ports, &mut stream, console, options, options.end.quit());
                }
            };
            start(ports, &mut port, target, options, console).await?;
            empty_reads = 0;
            if let Some(driver) = driver.as_mut() {
                // Text of the old connection that the script did not read is not for the new one.
                stream.take_observed();
                driver.reconnected(if replaying {
                    replayed
                } else {
                    options.end.clock.now()
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanoflash::testing::{TimedPort, Transcript, VirtualClock, replay};
    use nanoflash::transport::{Clock as _, DeviceFilter, PortProvider, UsbIdentity};
    use pollster::block_on;
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    struct ScriptedConsole {
        inputs: VecDeque<Input>,
        output: Vec<u8>,
        notes: Vec<String>,
    }

    impl ScriptedConsole {
        fn new(inputs: Vec<Input>) -> Self {
            ScriptedConsole {
                inputs: inputs.into(),
                output: Vec::new(),
                notes: Vec::new(),
            }
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.output).into_owned()
        }
    }

    impl Console for ScriptedConsole {
        fn input(&mut self) -> Input {
            self.inputs.pop_front().unwrap_or(Input::Nothing)
        }
        fn input_closed(&self) -> bool {
            self.inputs.is_empty()
        }
        fn output(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.output.extend_from_slice(bytes);
            Ok(())
        }
        fn note(&mut self, text: &str) {
            self.notes.push(text.to_string());
        }
    }

    fn arduino() -> MonitorTarget {
        MonitorTarget::Devices(vec![DeviceFilter {
            vendor: 0x2341,
            product: Some(0x805a),
            serial_number: None,
        }])
    }

    fn options(json: bool, dtr: bool, rts: bool) -> MonitorOptions {
        MonitorOptions {
            baud_rate: 115_200,
            json,
            raw: false,
            signals: Signals { dtr, rts },
            reconnect_timeout: Duration::ZERO,
            end: EndConditions::default(),
        }
    }

    #[test]
    fn replayed_output_is_passed_through() {
        let transcript = Transcript::parse(
            "! identity 2341:805a\n! signals dtr=1 rts=0\n< \"boot\\r\\n\"\n> \"ping\\n\"\n< \"pong\\r\\n\"",
        )
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![Input::Send(b"ping\n".to_vec())]);
        block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &options(false, true, false),
            &mut console,
            None,
        ))
        .unwrap();
        assert_eq!(console.text(), "boot\r\npong\r\n");
        assert_eq!(console.notes, vec!["connected to 2341:805a"]);
    }

    #[test]
    fn the_device_is_opened_again_after_it_left() {
        let transcript = Transcript::parse(
            "! identity 2341:805a\n! signals dtr=1 rts=0\n< \"a\\n\"\n! disconnect\n! reopen 2341:805a\n! signals dtr=1 rts=0\n< \"b\\n\"",
        )
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![]);
        block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &options(true, true, false),
            &mut console,
            None,
        ))
        .unwrap();
        let records: Vec<String> = console
            .text()
            .lines()
            .map(|line| {
                let value: serde_json::Value = serde_json::from_str(line).unwrap();
                match value.get("event").and_then(|event| event.as_str()) {
                    Some(event) => event.to_string(),
                    None => format!("line {}", value["line"].as_str().unwrap()),
                }
            })
            .collect();
        assert_eq!(
            records,
            ["connected", "line a", "disconnected", "connected", "line b"]
        );
    }

    #[test]
    fn quit_flushes_the_unfinished_line() {
        let transcript =
            Transcript::parse("! identity 2341:805a\n! signals dtr=0 rts=0\n< \"partial\"\n> 01")
                .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![Input::Nothing, Input::Quit]);
        block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &options(true, false, false),
            &mut console,
            None,
        ))
        .unwrap();
        let last = console.text().lines().last().unwrap().to_string();
        let value: serde_json::Value = serde_json::from_str(&last).unwrap();
        assert_eq!(value["line"], "partial");
        assert_eq!(value["complete"], false);
    }

    #[test]
    fn a_replay_that_expects_more_fails() {
        let transcript = Transcript::parse(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n< \"a\\n\"\n> \"never\\n\"",
        )
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![]);
        let error = block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &options(false, false, false),
            &mut console,
            None,
        ))
        .unwrap_err();
        assert!(error.to_string().contains("transcript line 4"), "{error}");
    }

    #[test]
    fn input_read_while_the_port_is_closed_reaches_the_new_port() {
        // The first open after the disconnection fails: the monitor reads the input before it
        // tries again, and the line must reach the port that opens.
        let transcript = Transcript::parse(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n< \"a\\n\"\n! disconnect\n! open-fails not-found\n! reopen 2341:805a\n! signals dtr=0 rts=0\n> \"x\\n\"\n< \"b\\n\"",
        )
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![Input::Send(b"x\n".to_vec())]);
        let options = MonitorOptions {
            reconnect_timeout: Duration::from_secs(5),
            ..options(true, false, false)
        };
        block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &options,
            &mut console,
            None,
        ))
        .unwrap();
        assert!(
            console.text().contains("\"line\":\"b\""),
            "{}",
            console.text()
        );
    }

    #[test]
    fn reconnection_is_bounded() {
        let transcript = Transcript::parse(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n< \"a\\n\"\n! disconnect\n! open-fails not-found",
        )
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![]);
        let error = block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &options(true, false, false),
            &mut console,
            None,
        ))
        .unwrap_err();
        assert!(error.to_string().contains("2341:805a"), "{error}");
        assert!(console.text().contains("\"event\":\"disconnected\""));
    }

    /// A provider whose every open fails with `error`.
    struct FailingPorts {
        error: TransportError,
        tries: u32,
    }

    impl PortProvider for FailingPorts {
        type Port = StubbornPort;

        async fn open(
            &mut self,
            _filter: &DeviceFilter,
            _baud_rate: u32,
            _timeout: Duration,
        ) -> Result<StubbornPort, TransportError> {
            Err(self.error.clone())
        }
    }

    impl MonitorPorts for FailingPorts {
        async fn open_target(
            &mut self,
            _target: &MonitorTarget,
            _baud_rate: u32,
        ) -> Result<StubbornPort, TransportError> {
            self.tries += 1;
            Err(self.error.clone())
        }

        fn name(&self, _port: &StubbornPort, target: &MonitorTarget) -> String {
            target.to_string()
        }
    }

    #[test]
    fn the_cause_of_a_failed_open_is_reported() {
        let denied = TransportError::Io {
            message: "/dev/ttyACM0: Permission denied".to_string(),
        };
        let mut ports = FailingPorts {
            error: denied.clone(),
            tries: 0,
        };
        let mut console = ScriptedConsole::new(vec![]);
        let error = block_on(monitor(
            &mut ports,
            None,
            &arduino(),
            &options(false, false, false),
            &mut console,
            None,
        ))
        .unwrap_err();
        assert_eq!(error, Error::from(denied));
        assert!(error.to_string().contains("Permission denied"), "{error}");
    }

    #[test]
    fn the_input_kept_while_no_port_is_open_is_bounded() {
        let mut ports = FailingPorts {
            error: TransportError::NotFound {
                filter: "2341:805a".to_string(),
            },
            tries: 0,
        };
        // The first two parts leave room for one byte. The third part does not fit and is
        // dropped. The fourth part would fit, but it is dropped too: the device gets no gap. The
        // quit ends the wait, so the test does not depend on the time that the tries take.
        let mut console = ScriptedConsole::new(vec![
            Input::Send(vec![b'a'; PENDING_INPUT_LIMIT - 2]),
            Input::Send(b"b".to_vec()),
            Input::Send(b"cc".to_vec()),
            Input::Send(b"d".to_vec()),
            Input::Quit,
        ]);
        let options = MonitorOptions {
            reconnect_timeout: Duration::from_secs(60),
            ..options(false, false, false)
        };
        let end = EndConditions::default();
        let timer = Timer::start(&end);
        let mut pending = Vec::new();
        let result = block_on(open_within(
            &mut ports,
            &arduino(),
            &options,
            &mut console,
            &timer,
            &mut pending,
        ));
        assert!(matches!(result, Ok(Opened::Quit)));
        assert_eq!(pending.len(), PENDING_INPUT_LIMIT - 1);
        assert_eq!(pending.last(), Some(&b'b'));
        let drops = console
            .notes
            .iter()
            .filter(|note| note.contains("dropped"))
            .count();
        assert_eq!(drops, 1, "{:?}", console.notes);
    }

    #[test]
    fn a_device_that_is_not_there_is_named_by_its_filter() {
        let mut ports = FailingPorts {
            error: TransportError::NotFound {
                filter: "any".to_string(),
            },
            tries: 0,
        };
        let mut console = ScriptedConsole::new(vec![]);
        let error = block_on(monitor(
            &mut ports,
            None,
            &arduino(),
            &options(false, false, false),
            &mut console,
            None,
        ))
        .unwrap_err();
        assert_eq!(ports.tries, 1);
        assert!(error.to_string().contains("2341:805a"), "{error}");
    }

    /// A port that sends one chunk and refuses to set the signals.
    struct StubbornPort {
        chunk: Option<Vec<u8>>,
    }

    impl SerialPort for StubbornPort {
        async fn read(
            &mut self,
            buffer: &mut [u8],
            _timeout: Duration,
        ) -> Result<usize, TransportError> {
            let Some(chunk) = self.chunk.take() else {
                return Ok(0);
            };
            let count = chunk.len().min(buffer.len());
            buffer[..count].copy_from_slice(&chunk[..count]);
            Ok(count)
        }
        async fn write(&mut self, _data: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_baud_rate(&mut self, _baud_rate: u32) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_signals(&mut self, _signals: Signals) -> Result<(), TransportError> {
            Err(TransportError::Io {
                message: "no modem lines".into(),
            })
        }
        async fn sleep(&mut self, _duration: Duration) {}
        fn identity(&self) -> Option<UsbIdentity> {
            None
        }
    }

    struct StubbornPorts;

    impl PortProvider for StubbornPorts {
        type Port = StubbornPort;
        async fn open(
            &mut self,
            filter: &DeviceFilter,
            _baud_rate: u32,
            _timeout: Duration,
        ) -> Result<StubbornPort, TransportError> {
            Err(TransportError::NotFound {
                filter: filter.to_string(),
            })
        }
    }

    impl MonitorPorts for StubbornPorts {
        async fn open_target(
            &mut self,
            target: &MonitorTarget,
            _baud_rate: u32,
        ) -> Result<StubbornPort, TransportError> {
            Err(TransportError::NotFound {
                filter: target.to_string(),
            })
        }
        fn name(&self, _port: &StubbornPort, _target: &MonitorTarget) -> String {
            "stubborn".into()
        }
    }

    #[test]
    fn signals_errors_are_only_noted() {
        let mut ports = StubbornPorts;
        let port = StubbornPort {
            chunk: Some(b"hello\n".to_vec()),
        };
        let mut console = ScriptedConsole::new(vec![Input::Nothing, Input::Quit]);
        block_on(monitor(
            &mut ports,
            Some(port),
            &arduino(),
            &options(false, true, true),
            &mut console,
            None,
        ))
        .unwrap();
        assert!(
            console
                .notes
                .iter()
                .any(|note| note.contains("could not set DTR and RTS on stubborn")),
            "{:?}",
            console.notes
        );
        assert_eq!(console.text(), "hello\n");
    }

    /// A console whose output is slow, like a loaded terminal.
    struct SlowConsole {
        inner: ScriptedConsole,
    }

    impl Console for SlowConsole {
        fn input(&mut self) -> Input {
            self.inner.input()
        }
        fn input_closed(&self) -> bool {
            self.inner.input_closed()
        }
        fn output(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            std::thread::sleep(Duration::from_millis(25));
            self.inner.output(bytes)
        }
        fn note(&mut self, text: &str) {
            self.inner.note(text);
        }
    }

    #[test]
    fn replayed_input_waits_for_an_empty_read_whatever_the_speed() {
        let transcript = Transcript::parse(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n< \"a\"\n< \"b\"\n> \"x\"",
        )
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = SlowConsole {
            inner: ScriptedConsole::new(vec![Input::Send(b"x".to_vec())]),
        };
        block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &options(false, false, false),
            &mut console,
            None,
        ))
        .unwrap();
        assert_eq!(console.inner.text(), "ab");
    }

    #[test]
    fn a_transcript_that_diverges_stops_the_reconnection_at_once() {
        let transcript = Transcript::parse(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n< \"a\\n\"\n! disconnect\n! reopen 303a:1001",
        )
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![]);
        let mut settings = options(false, false, false);
        settings.reconnect_timeout = Duration::from_secs(30);
        let start = Instant::now();
        let error = block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &settings,
            &mut console,
            None,
        ))
        .unwrap_err();
        assert!(error.to_string().contains("transcript line 5"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn quit_ends_the_wait_for_the_device() {
        let transcript = Transcript::parse(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n< \"a\\n\"\n! disconnect\n! open-fails not-found",
        )
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![Input::Quit]);
        let mut settings = options(true, false, false);
        settings.reconnect_timeout = Duration::from_secs(30);
        block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &settings,
            &mut console,
            None,
        ))
        .unwrap();
        assert!(console.text().contains("\"event\":\"disconnected\""));
    }

    /// A port that counts its drops and fails a read or a write with `Disconnected`.
    struct LeavingPort {
        dropped: Rc<Cell<bool>>,
        fail_read: bool,
    }

    impl Drop for LeavingPort {
        fn drop(&mut self) {
            self.dropped.set(true);
        }
    }

    impl SerialPort for LeavingPort {
        async fn read(
            &mut self,
            _buffer: &mut [u8],
            _timeout: Duration,
        ) -> Result<usize, TransportError> {
            if self.fail_read {
                Err(TransportError::Disconnected)
            } else {
                Ok(0)
            }
        }
        async fn write(&mut self, _data: &[u8]) -> Result<(), TransportError> {
            Err(TransportError::Disconnected)
        }
        async fn set_baud_rate(&mut self, _baud_rate: u32) -> Result<(), TransportError> {
            Ok(())
        }
        async fn set_signals(&mut self, _signals: Signals) -> Result<(), TransportError> {
            Ok(())
        }
        async fn sleep(&mut self, _duration: Duration) {}
        fn identity(&self) -> Option<UsbIdentity> {
            None
        }
    }

    /// Provider that notes whether the old port was dropped when the monitor opens again.
    struct LeavingPorts {
        dropped: Rc<Cell<bool>>,
        old_port_was_open: Rc<Cell<Option<bool>>>,
    }

    impl PortProvider for LeavingPorts {
        type Port = LeavingPort;
        async fn open(
            &mut self,
            filter: &DeviceFilter,
            _baud_rate: u32,
            _timeout: Duration,
        ) -> Result<LeavingPort, TransportError> {
            Err(TransportError::NotFound {
                filter: filter.to_string(),
            })
        }
    }

    impl MonitorPorts for LeavingPorts {
        async fn open_target(
            &mut self,
            target: &MonitorTarget,
            _baud_rate: u32,
        ) -> Result<LeavingPort, TransportError> {
            self.old_port_was_open.set(Some(!self.dropped.get()));
            Err(TransportError::NotFound {
                filter: target.to_string(),
            })
        }
        fn name(&self, _port: &LeavingPort, _target: &MonitorTarget) -> String {
            "leaving".into()
        }
    }

    fn leaving(fail_read: bool) -> (LeavingPorts, LeavingPort, Rc<Cell<Option<bool>>>) {
        let dropped = Rc::new(Cell::new(false));
        let seen = Rc::new(Cell::new(None));
        (
            LeavingPorts {
                dropped: Rc::clone(&dropped),
                old_port_was_open: Rc::clone(&seen),
            },
            LeavingPort { dropped, fail_read },
            seen,
        )
    }

    #[test]
    fn the_old_port_is_closed_before_waiting_for_the_device() {
        // The kernel keeps the name of a device while a file is open on it.
        let (mut ports, port, seen) = leaving(true);
        let mut console = ScriptedConsole::new(vec![]);
        let error = block_on(monitor(
            &mut ports,
            Some(port),
            &arduino(),
            &options(false, false, false),
            &mut console,
            None,
        ))
        .unwrap_err();
        assert!(error.to_string().contains("2341:805a"), "{error}");
        assert_eq!(seen.get(), Some(false), "the old port was still open");
    }

    #[test]
    fn a_write_to_a_device_that_left_starts_the_reconnection() {
        let (mut ports, port, seen) = leaving(false);
        let mut console = ScriptedConsole::new(vec![Input::Send(b"x".to_vec())]);
        let error = block_on(monitor(
            &mut ports,
            Some(port),
            &arduino(),
            &options(true, false, false),
            &mut console,
            None,
        ))
        .unwrap_err();
        assert!(error.to_string().contains("2341:805a"), "{error}");
        assert_eq!(seen.get(), Some(false));
        assert!(console.text().contains("\"event\":\"disconnected\""));
    }

    const DEFMT_ELF: &[u8] = include_bytes!("../../tests/images/defmt.elf");

    /// The decoder of the fixture: one statement, `temperature {=u8}`.
    fn defmt() -> Option<DefmtDecoder> {
        DefmtDecoder::new(DEFMT_ELF).unwrap()
    }

    /// Replays `transcript` and returns what the console showed.
    fn replayed_text(transcript: &str, json: bool, decoder: Option<DefmtDecoder>) -> String {
        let transcript = Transcript::parse(&format!(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n{transcript}"
        ))
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![]);
        block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &options(json, false, false),
            &mut console,
            decoder,
        ))
        .unwrap();
        console.text()
    }

    /// The kind of each JSON line: the event, `line <text>` or `defmt <message>`.
    fn kinds(output: &str) -> Vec<String> {
        output
            .lines()
            .map(|line| {
                let value: serde_json::Value = serde_json::from_str(line).unwrap();
                if let Some(event) = value["event"].as_str() {
                    event.to_string()
                } else if let Some(text) = value["line"].as_str() {
                    format!("line {text}")
                } else {
                    format!("defmt {}", value["defmt"]["message"].as_str().unwrap())
                }
            })
            .collect()
    }

    #[test]
    fn defmt_frames_print_on_their_own_line() {
        let output = replayed_text(
            "< \"boot\\r\\n\" ff 00 01 15 7a 00 \"after\\r\\n\"",
            false,
            defmt(),
        );
        assert_eq!(output, "boot\r\n[INFO ] temperature 21\nafter\r\n");
    }

    #[test]
    fn a_frame_after_an_unfinished_line_starts_a_new_line() {
        let output = replayed_text("< \"abc\" ff 00 01 15 7a 00 \"def\\n\"", false, defmt());
        assert_eq!(output, "abc\n[INFO ] temperature 21\ndef\n");
    }

    #[test]
    fn malformed_frames_are_marked() {
        let output = replayed_text("< ff 00 01 02 03 00 \"ok\\n\"", false, defmt());
        assert_eq!(output, "[MALFORMED defmt frame]\nok\n");
    }

    #[test]
    fn without_a_decoder_the_frames_are_text() {
        let output = replayed_text("< \"a\" ff 00 \"b\\n\"", false, None);
        // The console text is decoded lossily: the byte `ff` is not UTF-8.
        assert_eq!(output, "a\u{fffd}\0b\n");
    }

    #[test]
    fn defmt_frames_are_json_records_among_lines() {
        let output = replayed_text(
            "< \"boot\\r\\n\" ff 00 01 15 7a 00 \"after\\r\\n\"",
            true,
            defmt(),
        );
        assert_eq!(
            kinds(&output),
            [
                "connected",
                "line boot",
                "defmt temperature 21",
                "line after"
            ]
        );
    }

    #[test]
    fn an_unfinished_line_is_emitted_before_a_frame() {
        let output = replayed_text("< \"abc\" ff 00 01 15 7a 00 \"def\\n\"", true, defmt());
        assert_eq!(
            kinds(&output),
            ["connected", "line abc", "defmt temperature 21", "line def"]
        );
        let value: serde_json::Value =
            serde_json::from_str(output.lines().nth(1).unwrap()).unwrap();
        assert_eq!(value["complete"], false);
    }

    #[test]
    fn a_frame_that_the_device_did_not_finish_is_malformed_when_it_leaves() {
        // The old connection ends inside a frame: the text of the new one must not be swallowed.
        let output = replayed_text(
            "< ff 00 01\n! disconnect\n! reopen 2341:805a\n! signals dtr=0 rts=0\n< \"b\\n\"",
            true,
            defmt(),
        );
        assert_eq!(
            kinds(&output),
            [
                "connected",
                "malformed_defmt_frame",
                "disconnected",
                "connected",
                "line b"
            ]
        );
    }

    // The end conditions.

    /// A clock that gives the times of a script, then the last one again.
    #[derive(Debug)]
    struct ScriptedClock {
        times: std::cell::RefCell<VecDeque<Duration>>,
        last: Cell<Duration>,
    }

    impl ScriptedClock {
        fn new(milliseconds: &[u64]) -> Rc<ScriptedClock> {
            Rc::new(ScriptedClock {
                times: std::cell::RefCell::new(
                    milliseconds
                        .iter()
                        .map(|time| Duration::from_millis(*time))
                        .collect(),
                ),
                last: Cell::new(Duration::ZERO),
            })
        }
    }

    impl nanoflash::transport::Clock for ScriptedClock {
        fn now(&self) -> Duration {
            if let Some(time) = self.times.borrow_mut().pop_front() {
                self.last.set(time);
            }
            self.last.get()
        }
    }

    /// End conditions with a time limit of `limit` milliseconds on `clock`.
    fn conditions(
        until: Option<&str>,
        fail_on: &[&str],
        limit: Option<u64>,
        clock: Rc<dyn nanoflash::transport::Clock>,
    ) -> EndConditions {
        EndConditions {
            until: until.map(String::from),
            fail_on: fail_on.iter().map(ToString::to_string).collect(),
            timeout: limit.map(Duration::from_millis),
            script: None,
            clock,
        }
    }

    /// End conditions without a time limit.
    fn texts(until: Option<&str>, fail_on: &[&str]) -> EndConditions {
        conditions(until, fail_on, None, ScriptedClock::new(&[]))
    }

    fn found(text: &str, line: &str) -> Found {
        Found {
            text: text.to_string(),
            line: line.to_string(),
        }
    }

    use end::Found;

    /// Replays `transcript` with `end`. Returns the ending and what the console showed.
    fn ended(
        transcript: &str,
        end: EndConditions,
        json: bool,
        decoder: Option<DefmtDecoder>,
    ) -> (Ending, String, Vec<String>) {
        let transcript = Transcript::parse(&format!(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n{transcript}"
        ))
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![]);
        let mut settings = options(json, false, false);
        settings.end = end;
        let ending = block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &settings,
            &mut console,
            decoder,
        ))
        .unwrap();
        (ending, console.text(), console.notes)
    }

    #[test]
    fn without_end_conditions_a_replay_stops_without_a_result() {
        let (ending, text, notes) = ended("< \"a\\n\"", EndConditions::default(), false, None);
        assert_eq!(ending, Ending::Stopped);
        assert_eq!(text, "a\n");
        assert_eq!(notes, ["connected to 2341:805a"]);
    }

    #[test]
    fn the_until_text_passes_the_run() {
        let (ending, text, notes) = ended(
            "< \"boot\\r\\n\"\n< \"all tests passed (3)\\r\\n\"",
            texts(Some("all tests passed"), &["panicked"]),
            false,
            None,
        );
        assert_eq!(
            ending,
            Ending::Passed(Some(found("all tests passed", "all tests passed (3)")))
        );
        assert_eq!(text, "boot\r\nall tests passed (3)\r\n");
        assert_eq!(
            notes.last().unwrap(),
            "result: passed, found \"all tests passed\""
        );
    }

    #[test]
    fn a_fail_on_text_fails_the_run() {
        let (ending, text, notes) = ended(
            "< \"boot\\r\\n\"\n< \"thread main panicked at src/main.rs\\r\\n\"",
            texts(Some("all tests passed"), &["error", "panicked"]),
            false,
            None,
        );
        assert_eq!(
            ending,
            Ending::Failed(found("panicked", "thread main panicked at src/main.rs"))
        );
        assert_eq!(text, "boot\r\nthread main panicked at src/main.rs\r\n");
        assert_eq!(notes.last().unwrap(), "result: failed, found \"panicked\"");
    }

    #[test]
    fn fail_on_comes_before_until_on_the_same_line() {
        let (ending, _, _) = ended(
            "< \"all tests passed, 1 error\\n\"",
            texts(Some("all tests passed"), &["error"]),
            false,
            None,
        );
        assert_eq!(
            ending,
            Ending::Failed(found("error", "all tests passed, 1 error"))
        );
    }

    #[test]
    fn a_text_that_a_read_splits_is_found() {
        let (ending, _, _) = ended(
            "< \"all tests pa\"\n< \"ssed\\n\"",
            texts(Some("all tests passed"), &[]),
            false,
            None,
        );
        assert_eq!(
            ending,
            Ending::Passed(Some(found("all tests passed", "all tests passed")))
        );
    }

    #[test]
    fn a_text_is_not_a_pattern() {
        let (ending, _, _) = ended("< \"abc\\n\"", texts(Some("a.c"), &[]), false, None);
        // The replay ends before the text appears: the time ran out.
        assert_eq!(ending, Ending::TimedOutAtReplayEnd);
        let (ending, _, _) = ended("< \"a.c\\n\"", texts(Some("a.c"), &[]), false, None);
        assert_eq!(ending, Ending::Passed(Some(found("a.c", "a.c"))));
    }

    #[test]
    fn an_unfinished_line_is_checked_when_the_replay_ends() {
        let (ending, _, _) = ended(
            "< \"all tests passed\"",
            texts(Some("all tests passed"), &[]),
            false,
            None,
        );
        assert_eq!(
            ending,
            Ending::Passed(Some(found("all tests passed", "all tests passed")))
        );
    }

    #[test]
    fn a_replay_that_ends_is_the_end_of_the_time() {
        let (ending, _, notes) = ended(
            "< \"boot\\n\"",
            texts(Some("all tests passed"), &["panicked"]),
            false,
            None,
        );
        assert_eq!(ending, Ending::TimedOutAtReplayEnd);
        assert_eq!(
            notes.last().unwrap(),
            "result: timed-out, did not find \"all tests passed\" before the replay ended"
        );
        // The result says that the replay ended, also when a time limit is set.
        let clock = ScriptedClock::new(&[]);
        let (ending, _, notes) = ended(
            "< \"boot\\n\"",
            conditions(None, &["panicked"], Some(600_000), clock),
            false,
            None,
        );
        assert_eq!(ending, Ending::PassedAtReplayEnd);
        assert_eq!(notes.last().unwrap(), "result: passed, the replay ended");
    }

    #[test]
    fn a_replay_that_is_not_used_up_is_an_error_and_shows_no_result() {
        // The run ends on the first line, and the transcript has a second one.
        let transcript = Transcript::parse(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n< \"test one\\n\"\n< \"test two\\n\"",
        )
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![]);
        let mut settings = options(true, false, false);
        settings.end = texts(None, &["test one"]);
        let error = block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &settings,
            &mut console,
            None,
        ))
        .unwrap_err();
        assert!(
            error.to_string().contains("the session ended before"),
            "{error}"
        );
        assert!(!console.text().contains("\"event\":\"result\""));
    }

    /// Runs the port of `StubbornPort` that sends `chunk`, then nothing, with `end`.
    fn idle(
        chunk: &str,
        end: EndConditions,
        json: bool,
        inputs: Vec<Input>,
    ) -> (Ending, String, Vec<String>) {
        let mut ports = StubbornPorts;
        let port = StubbornPort {
            chunk: Some(chunk.as_bytes().to_vec()),
        };
        let mut console = ScriptedConsole::new(inputs);
        let mut settings = options(json, false, false);
        settings.end = end;
        let ending = block_on(monitor(
            &mut ports,
            Some(port),
            &arduino(),
            &settings,
            &mut console,
            None,
        ))
        .unwrap();
        (ending, console.text(), console.notes)
    }

    #[test]
    fn the_time_limit_fails_a_run_that_waits_for_a_text() {
        // The clock gives 0 at the start and after the first reads, then 2 s.
        let clock = ScriptedClock::new(&[0, 0, 0, 2000]);
        let (ending, text, notes) = idle(
            "booting\n",
            conditions(Some("all tests passed"), &["panicked"], Some(1000), clock),
            false,
            vec![],
        );
        assert_eq!(ending, Ending::TimedOut);
        assert_eq!(text, "booting\n");
        assert_eq!(
            notes.last().unwrap(),
            "result: timed-out, did not find \"all tests passed\" within 1 s"
        );
    }

    #[test]
    fn the_time_limit_passes_a_run_without_an_until_text() {
        let clock = ScriptedClock::new(&[0, 0, 0, 2000]);
        let (ending, text, notes) = idle(
            "fine\n",
            conditions(None, &["panicked"], Some(1000), clock),
            false,
            vec![],
        );
        assert_eq!(ending, Ending::Passed(None));
        assert_eq!(text, "fine\n");
        assert_eq!(
            notes.last().unwrap(),
            "result: passed, the time limit of 1 s passed"
        );
    }

    #[test]
    fn the_time_limit_is_read_after_the_first_read() {
        // The limit has passed at once, but the first chunk still comes through.
        let clock = ScriptedClock::new(&[0, 5000]);
        let (ending, text, _) = idle(
            "all tests passed\n",
            conditions(Some("all tests passed"), &[], Some(1000), clock),
            false,
            vec![],
        );
        assert!(matches!(ending, Ending::Passed(Some(_))), "{ending:?}");
        assert_eq!(text, "all tests passed\n");
    }

    #[test]
    fn a_line_before_the_time_limit_wins_over_the_limit() {
        let clock = ScriptedClock::new(&[0, 5000]);
        let (ending, _, _) = idle(
            "panicked\n",
            conditions(None, &["panicked"], Some(1000), clock),
            false,
            vec![],
        );
        assert_eq!(ending, Ending::Failed(found("panicked", "panicked")));
    }

    #[test]
    fn an_unfinished_line_is_checked_when_the_time_limit_passes() {
        let clock = ScriptedClock::new(&[0, 0, 5000]);
        let (ending, _, _) = idle(
            "all tests passed",
            conditions(Some("all tests passed"), &[], Some(1000), clock),
            false,
            vec![],
        );
        assert_eq!(
            ending,
            Ending::Passed(Some(found("all tests passed", "all tests passed")))
        );
    }

    #[test]
    fn a_quit_before_the_end_is_not_a_pass() {
        let quit = || vec![Input::Nothing, Input::Quit];
        let (ending, _, notes) = idle("a\n", texts(Some("done"), &[]), false, quit());
        assert_eq!(ending, Ending::Interrupted);
        assert_eq!(
            notes.last().unwrap(),
            "result: interrupted, the run was not complete"
        );
        let clock: Rc<dyn nanoflash::transport::Clock> = ScriptedClock::new(&[]);
        let (ending, _, _) = idle(
            "a\n",
            conditions(None, &["x"], Some(60_000), clock),
            false,
            quit(),
        );
        assert_eq!(ending, Ending::Interrupted);
        // A stop is no evidence, even when the run only waits for failure texts: a supervisor
        // that kills the command looks like a quit.
        let (ending, _, _) = idle("a\n", texts(None, &["panicked"]), false, quit());
        assert_eq!(ending, Ending::Interrupted);
        // Without end conditions, nothing is reported.
        let (ending, _, notes) = idle("a\n", EndConditions::default(), false, quit());
        assert_eq!(ending, Ending::Stopped);
        assert!(!notes.iter().any(|note| note.starts_with("result")));
    }

    #[test]
    fn a_device_that_does_not_come_back_is_an_error_with_end_conditions() {
        let transcript = Transcript::parse(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n< \"a\\n\"\n! disconnect\n! open-fails not-found",
        )
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(vec![]);
        let mut settings = options(true, false, false);
        settings.end = texts(Some("done"), &["panicked"]);
        let error = block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &settings,
            &mut console,
            None,
        ))
        .unwrap_err();
        assert!(error.to_string().contains("2341:805a"), "{error}");
        let text = console.text();
        let last = text.lines().last().unwrap();
        assert!(last.contains("\"event\":\"disconnected\""), "{last}");
        assert!(!text.contains("\"event\":\"result\""));
    }

    /// Runs the monitor on `ports` with a port or none, a reconnect timeout of 30 s and `end`.
    /// Returns the error and what the console showed.
    fn failed_wait<P: MonitorPorts>(
        ports: &mut P,
        port: Option<P::Port>,
        end: EndConditions,
    ) -> (Error, String) {
        let mut console = ScriptedConsole::new(vec![]);
        let mut settings = options(true, false, false);
        settings.reconnect_timeout = Duration::from_secs(30);
        settings.end = end;
        let started = Instant::now();
        let error = block_on(monitor(
            ports,
            port,
            &arduino(),
            &settings,
            &mut console,
            None,
        ))
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        (error, console.text())
    }

    #[test]
    fn the_time_limit_while_the_device_is_away_is_an_error_not_a_pass() {
        // The clock gives 0 at the start and after the first read, then 10 s during the wait.
        for (until, fail_on) in [(None, &["panicked"][..]), (Some("done"), &[][..])] {
            let transcript = Transcript::parse(
                "! identity 2341:805a\n! signals dtr=0 rts=0\n< \"a\\n\"\n! disconnect\n! open-fails not-found",
            )
            .unwrap();
            let (port, mut provider) = replay(transcript);
            let end = conditions(
                until,
                fail_on,
                Some(1000),
                ScriptedClock::new(&[0, 0, 10_000]),
            );
            let (error, output) = failed_wait(&mut provider, Some(port), end);
            assert!(error.to_string().contains("2341:805a"), "{error}");
            assert_eq!(kinds(&output), ["connected", "line a", "disconnected"]);
        }
    }

    #[test]
    fn a_device_that_left_when_the_limit_passed_is_not_a_pass() {
        // The read fails and the limit has passed in the same turn: the wait decides.
        let (mut ports, port, seen) = leaving(true);
        let end = conditions(
            None,
            &["panicked"],
            Some(1000),
            ScriptedClock::new(&[0, 10_000]),
        );
        let (error, output) = failed_wait(&mut ports, Some(port), end);
        assert!(error.to_string().contains("2341:805a"), "{error}");
        assert_eq!(seen.get(), Some(false));
        assert_eq!(kinds(&output), ["connected", "disconnected"]);
    }

    #[test]
    fn the_time_limit_before_the_first_open_is_an_error_not_a_pass() {
        let mut ports = FailingPorts {
            error: TransportError::NotFound {
                filter: "any".to_string(),
            },
            tries: 0,
        };
        let end = conditions(
            None,
            &["panicked"],
            Some(1000),
            ScriptedClock::new(&[0, 10_000]),
        );
        let (error, output) = failed_wait(&mut ports, None, end);
        assert_eq!(ports.tries, 1);
        assert!(error.to_string().contains("2341:805a"), "{error}");
        assert!(output.is_empty(), "{output}");
    }

    #[test]
    fn the_result_is_the_last_json_record() {
        let (ending, text, notes) = ended(
            "< \"boot\\n\"\n< \"all tests passed\\n\"",
            texts(Some("all tests passed"), &["panicked"]),
            true,
            None,
        );
        assert!(matches!(ending, Ending::Passed(Some(_))));
        assert_eq!(
            kinds(&text),
            ["connected", "line boot", "line all tests passed", "result"]
        );
        let last: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(last["result"], "passed");
        assert_eq!(last["matched"], "all tests passed");
        assert_eq!(last["line"], "all tests passed");
        assert!(last["timestamp"].as_str().unwrap().ends_with('Z'));
        // In JSON mode the notes are not the result.
        assert_eq!(notes, Vec::<String>::new());
    }

    #[test]
    fn a_failure_is_a_json_result_too() {
        let (_, text, _) = ended(
            "< \"panicked\\n\"",
            texts(Some("done"), &["panicked"]),
            true,
            None,
        );
        let last: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(last["event"], "result");
        assert_eq!(last["result"], "failed");
        assert_eq!(last["matched"], "panicked");
        let (_, text, _) = ended("< \"boot\\n\"", texts(Some("done"), &[]), true, None);
        let last: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(last["result"], "timed-out");
        assert!(last.get("matched").is_none());
        assert!(last.get("line").is_none());
    }

    #[test]
    fn defmt_frames_are_checked_with_their_level_and_message() {
        let frame = "< \"boot\\r\\n\" ff 00 01 15 7a 00 \"after\\r\\n\"";
        let (ending, text, _) = ended(frame, texts(Some("temperature 21"), &[]), false, defmt());
        assert_eq!(
            ending,
            Ending::Passed(Some(found("temperature 21", "[INFO ] temperature 21")))
        );
        // The read that holds the frame is shown whole.
        assert_eq!(text, "boot\r\n[INFO ] temperature 21\nafter\r\n");
        let (ending, _, _) = ended(frame, texts(None, &["[INFO ]"]), true, defmt());
        assert_eq!(
            ending,
            Ending::Failed(found("[INFO ]", "[INFO ] temperature 21"))
        );
        // The location of the statement is not part of the line.
        let (ending, _, _) = ended(frame, texts(None, &["fixture"]), false, defmt());
        assert_eq!(ending, Ending::PassedAtReplayEnd);
    }

    #[test]
    fn a_line_that_a_frame_interrupts_is_checked() {
        let (ending, _, _) = ended(
            "< \"all tests passed\" ff 00 01 15 7a 00",
            texts(Some("all tests passed"), &[]),
            false,
            defmt(),
        );
        assert!(matches!(ending, Ending::Passed(Some(_))), "{ending:?}");
    }

    // The idle flush of `--json` with `--raw`.

    /// Replays `transcript` in JSON mode with `raw`, `end` and the input `inputs`. Returns the
    /// ending and what the console showed. The replay gives out a waiting part when the
    /// transcript waits for input, so no test here depends on a clock.
    fn session(
        transcript: &str,
        raw: bool,
        end: EndConditions,
        inputs: Vec<Input>,
        decoder: Option<DefmtDecoder>,
    ) -> (Ending, String) {
        let transcript = Transcript::parse(&format!(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n{transcript}"
        ))
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(inputs);
        let mut settings = options(true, false, false);
        settings.raw = raw;
        settings.end = end;
        let ending = block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &settings,
            &mut console,
            decoder,
        ))
        .unwrap();
        (ending, console.text())
    }

    /// The `complete` member of the record `line` of each JSON line, `true` when it has none.
    fn completeness(output: &str) -> Vec<bool> {
        output
            .lines()
            .map(|line| {
                let value: serde_json::Value = serde_json::from_str(line).unwrap();
                value["complete"].as_bool().unwrap_or(true)
            })
            .collect()
    }

    /// A device that prints a prompt without a line feed, hears `ls`, and answers with lines.
    const PROMPT: &str = "< \"$ \"\n> \"ls\\n\"\n< \"ls\\r\\n\"\n< \"a b\\r\\n\"";

    /// The same, without the last line: a run that an end condition ends has no step left.
    const SHORT_PROMPT: &str = "< \"$ \"\n> \"ls\\n\"\n< \"ls\\r\\n\"";

    fn typed_ls() -> Vec<Input> {
        vec![Input::Send(b"ls\n".to_vec())]
    }

    #[test]
    fn a_replay_gives_out_the_part_when_the_transcript_waits_for_input() {
        let (ending, output) = session(PROMPT, true, EndConditions::default(), typed_ls(), None);
        assert_eq!(ending, Ending::Stopped);
        assert_eq!(
            kinds(&output),
            ["connected", "line $ ", "line ls", "line a b"]
        );
        assert_eq!(completeness(&output), [true, false, true, true]);
    }

    #[test]
    fn the_replay_does_not_depend_on_the_clock() {
        // A clock that never moves, and one that is far ahead: the records are the same.
        for time in [0, 1_000_000] {
            let clock = ManualClock::new();
            clock.set(time);
            let (_, output) = session(
                PROMPT,
                true,
                conditions(None, &[], None, clock),
                typed_ls(),
                None,
            );
            assert_eq!(completeness(&output), [true, false, true, true]);
        }
    }

    #[test]
    fn without_raw_nothing_changes() {
        let (_, output) = session(PROMPT, false, EndConditions::default(), typed_ls(), None);
        assert_eq!(kinds(&output), ["connected", "line $ ls", "line a b"]);
        assert_eq!(completeness(&output), [true, true, true]);
    }

    #[test]
    fn raw_without_json_shows_every_byte_at_once() {
        let transcript = Transcript::parse(&format!(
            "! identity 2341:805a\n! signals dtr=0 rts=0\n{PROMPT}"
        ))
        .unwrap();
        let (port, mut provider) = replay(transcript);
        let mut console = ScriptedConsole::new(typed_ls());
        let mut settings = options(false, false, false);
        settings.raw = true;
        block_on(monitor(
            &mut provider,
            Some(port),
            &arduino(),
            &settings,
            &mut console,
            None,
        ))
        .unwrap();
        assert_eq!(console.text(), "$ ls\r\na b\r\n");
    }

    #[test]
    fn a_text_that_an_idle_flush_splits_is_found_in_the_whole_line() {
        let (ending, output) = session(
            SHORT_PROMPT,
            true,
            texts(Some("$ ls"), &[]),
            typed_ls(),
            None,
        );
        assert_eq!(ending, Ending::Passed(Some(found("$ ls", "$ ls"))));
        // The run ends with the line that finishes the text: its records are the two parts, the
        // result is the last.
        assert_eq!(
            kinds(&output),
            ["connected", "line $ ", "line ls", "result"]
        );
        let last: serde_json::Value = serde_json::from_str(output.lines().last().unwrap()).unwrap();
        assert_eq!(last["line"], "$ ls");
    }

    #[test]
    fn a_fail_on_text_that_an_idle_flush_splits_is_found() {
        let (ending, _) = session(
            SHORT_PROMPT,
            true,
            texts(Some("a b"), &["$ ls"]),
            typed_ls(),
            None,
        );
        assert_eq!(ending, Ending::Failed(found("$ ls", "$ ls")));
    }

    #[test]
    fn a_part_is_not_checked_alone() {
        // The part `$ ` has no line end: as without the idle flush, the line is checked when it
        // ends, and the whole line `$ ls` contains the text.
        let (ending, output) =
            session(SHORT_PROMPT, true, texts(Some("$ "), &[]), typed_ls(), None);
        assert_eq!(ending, Ending::Passed(Some(found("$ ", "$ ls"))));
        assert_eq!(
            kinds(&output),
            ["connected", "line $ ", "line ls", "result"]
        );
    }

    #[test]
    fn a_line_feed_after_a_pause_that_follows_a_carriage_return_ends_the_line() {
        let (ending, output) = session(
            "< \"done\\r\"\n> \"x\"\n< \"\\n\"",
            true,
            texts(Some("done"), &[]),
            vec![Input::Send(b"x".to_vec())],
            None,
        );
        // The check does not see the carriage return.
        assert_eq!(ending, Ending::Passed(Some(found("done", "done"))));
        assert_eq!(completeness(&output), [true, false, true, true]);
    }

    #[test]
    fn a_part_before_a_frame_is_checked_with_its_line() {
        // The part is shown at the pause, then a defmt frame interrupts the line.
        let (ending, output) = session(
            "< \"all tests passed\"\n> \"x\"\n< ff 00 01 15 7a 00",
            true,
            texts(Some("all tests passed"), &[]),
            vec![Input::Send(b"x".to_vec())],
            defmt(),
        );
        assert_eq!(
            ending,
            Ending::Passed(Some(found("all tests passed", "all tests passed")))
        );
        assert_eq!(kinds(&output)[..2], ["connected", "line all tests passed"]);
        assert!(!completeness(&output)[1]);
    }

    #[test]
    fn a_part_before_a_disconnection_is_checked_and_ends_the_run() {
        // The line has no end and the device leaves. The line that the device left unfinished is
        // checked when it leaves, as without the idle flush, and it decides the run: the run ends
        // before it shows the event `disconnected`.
        let (ending, output) = session(
            "< \"$ \"\n> \"x\"\n! disconnect",
            true,
            texts(Some("$ "), &[]),
            vec![Input::Send(b"x".to_vec())],
            None,
        );
        assert_eq!(ending, Ending::Passed(Some(found("$ ", "$ "))));
        assert_eq!(kinds(&output), ["connected", "line $ ", "result"]);
        assert_eq!(completeness(&output), [true, false, true]);
    }

    #[test]
    fn the_event_disconnected_comes_after_a_part_and_ends_the_line() {
        let (_, output) = session(
            concat!(
                "< \"$ \"\n> \"x\"\n! disconnect\n! reopen 2341:805a\n",
                "! signals dtr=0 rts=0\n< \"ok\\n\""
            ),
            true,
            EndConditions::default(),
            vec![Input::Send(b"x".to_vec())],
            None,
        );
        assert_eq!(
            kinds(&output),
            [
                "connected",
                "line $ ",
                "disconnected",
                "connected",
                "line ok"
            ]
        );
        // The line after the new connection starts a new line: it has no part of the old one.
        assert_eq!(completeness(&output), [true, false, true, true, true]);
    }

    #[test]
    fn the_parts_of_a_long_line_are_bounded() {
        // The part that the pause gives out has one byte less than the longest line. The next
        // byte completes the size: the splitter cuts the line there, and the end conditions see
        // at most the longest line, as without the idle flush. The text `aab` is across the cut.
        let hexadecimal = vec!["61"; lines::MAXIMUM_LINE - 1].join(" ");
        let (ending, output) = session(
            &format!("< {hexadecimal}\n> \"x\"\n< \"ab\\n\""),
            true,
            texts(Some("aab"), &[]),
            vec![Input::Send(b"x".to_vec())],
            None,
        );
        assert_eq!(ending, Ending::TimedOutAtReplayEnd);
        assert_eq!(completeness(&output), [true, false, false, true, true]);
    }

    // The clock of the idle flush, without a port.

    /// A clock that the test sets. The monitor reads it as often as it needs.
    #[derive(Debug)]
    struct ManualClock {
        now: Cell<Duration>,
    }

    impl ManualClock {
        fn new() -> Rc<ManualClock> {
            Rc::new(ManualClock {
                now: Cell::new(Duration::ZERO),
            })
        }

        fn set(&self, milliseconds: u64) {
            self.now.set(Duration::from_millis(milliseconds));
        }
    }

    impl nanoflash::transport::Clock for ManualClock {
        fn now(&self) -> Duration {
            self.now.get()
        }
    }

    /// What a test needs to feed a stream at chosen times.
    struct Bench {
        clock: Rc<ManualClock>,
        options: MonitorOptions,
        console: ScriptedConsole,
        stream: Stream,
    }

    impl Bench {
        fn new(until: Option<&str>) -> Self {
            let clock = ManualClock::new();
            let mut options = options(true, false, false);
            options.raw = true;
            options.end = conditions(until, &[], None, clock.clone());
            let stream = Stream::new(None, &options.end);
            Bench {
                clock,
                options,
                console: ScriptedConsole::new(vec![]),
                stream,
            }
        }

        /// At `milliseconds`, the device sends `bytes` and the monitor checks the pause, as the
        /// loop of `monitor` does after a read.
        fn receive(&mut self, milliseconds: u64, bytes: &[u8]) {
            self.clock.set(milliseconds);
            self.stream
                .push(bytes, &mut self.console, &self.options)
                .unwrap();
            self.stream
                .idle(&mut self.console, &self.options, false)
                .unwrap();
        }

        /// At `milliseconds`, a read finds nothing.
        fn wait(&mut self, milliseconds: u64) {
            self.clock.set(milliseconds);
            self.stream
                .idle(&mut self.console, &self.options, false)
                .unwrap();
        }

        /// The records so far, as `text` and `complete`.
        fn records(&self) -> Vec<(String, bool)> {
            self.console
                .text()
                .lines()
                .map(|line| {
                    let value: serde_json::Value = serde_json::from_str(line).unwrap();
                    (
                        value["line"].as_str().unwrap().to_string(),
                        value["complete"].as_bool().unwrap_or(true),
                    )
                })
                .collect()
        }
    }

    fn part(text: &str) -> (String, bool) {
        (text.to_string(), false)
    }

    #[test]
    fn a_silence_of_100_milliseconds_gives_out_the_part() {
        let mut bench = Bench::new(None);
        bench.receive(1000, b"$ ");
        bench.wait(1099);
        assert_eq!(bench.records(), []);
        bench.wait(1100);
        assert_eq!(bench.records(), [part("$ ")]);
        // The part is cleared: a later pause gives out nothing, and new bytes start a new part.
        bench.wait(5000);
        bench.receive(5001, b"ls");
        bench.wait(5101);
        assert_eq!(bench.records(), [part("$ "), part("ls")]);
    }

    #[test]
    fn a_device_that_never_pauses_gets_its_part_out_after_200_milliseconds() {
        let mut bench = Bench::new(None);
        // A byte every 50 ms: the silence is never 100 ms.
        for (at, byte) in [(0, b'a'), (50, b'b'), (100, b'c'), (150, b'd')] {
            bench.receive(at, &[byte]);
            assert_eq!(bench.records(), [], "at {at} ms");
        }
        bench.receive(200, b"e");
        assert_eq!(bench.records(), [part("abcde")]);
        // The age counts from the first byte of the next part.
        for (at, byte) in [(250, b'f'), (300, b'g'), (350, b'h'), (400, b'i')] {
            bench.receive(at, &[byte]);
        }
        assert_eq!(bench.records(), [part("abcde")]);
        bench.receive(450, b"j");
        assert_eq!(bench.records(), [part("abcde"), part("fghij")]);
        bench.receive(451, b"\n");
        assert_eq!(bench.records().last(), Some(&("".to_string(), true)));
    }

    #[test]
    fn a_line_that_ends_starts_the_age_again() {
        let mut bench = Bench::new(None);
        bench.receive(0, b"a");
        bench.receive(150, b"b\nc");
        // `c` came at 150 ms: it is 50 ms old at 200 ms.
        bench.receive(199, b"d");
        bench.receive(200, b"e");
        assert_eq!(bench.records(), [("ab".to_string(), true)]);
        bench.receive(350, b"f");
        assert_eq!(bench.records(), [("ab".to_string(), true), part("cdef")]);
    }

    #[test]
    fn a_character_of_several_bytes_is_not_split_by_a_pause() {
        let mut bench = Bench::new(Some("\u{e9}"));
        bench.receive(0, b"a\xc3");
        bench.wait(100);
        assert_eq!(bench.records(), [part("a")]);
        assert!(!bench.stream.decided());
        // Only the first byte of the character waits: a later pause gives out nothing.
        bench.wait(300);
        assert_eq!(bench.records(), [part("a")]);
        bench.receive(301, b"\xa9\n");
        assert_eq!(bench.records(), [part("a"), ("\u{e9}".to_string(), true)]);
        // The end condition sees the whole line.
        assert!(bench.stream.decided());
    }

    #[test]
    fn a_part_that_ends_in_a_character_gives_out_all_the_characters_before() {
        let mut bench = Bench::new(None);
        bench.receive(0, "a\u{e9}\u{20ac}".as_bytes());
        bench.wait(100);
        assert_eq!(bench.records(), [part("a\u{e9}\u{20ac}")]);
    }

    // A script on a port that is not a replay: it has its own clock.

    type Writes = Rc<std::cell::RefCell<Vec<(Duration, Vec<u8>)>>>;

    /// A `TimedPort` whose writes stay visible after the monitor dropped the port.
    struct RecordingPort {
        port: TimedPort,
        clock: VirtualClock,
        writes: Writes,
    }

    impl SerialPort for RecordingPort {
        async fn read(
            &mut self,
            buffer: &mut [u8],
            timeout: Duration,
        ) -> Result<usize, TransportError> {
            self.port.read(buffer, timeout).await
        }
        async fn write(&mut self, data: &[u8]) -> Result<(), TransportError> {
            self.writes
                .borrow_mut()
                .push((self.clock.now(), data.to_vec()));
            self.port.write(data).await
        }
        async fn set_baud_rate(&mut self, baud_rate: u32) -> Result<(), TransportError> {
            self.port.set_baud_rate(baud_rate).await
        }
        async fn set_signals(&mut self, signals: Signals) -> Result<(), TransportError> {
            self.port.set_signals(signals).await
        }
        async fn sleep(&mut self, duration: Duration) {
            self.port.sleep(duration).await;
        }
        fn identity(&self) -> Option<UsbIdentity> {
            None
        }
    }

    /// The ports of the devices that the monitor opens, one after the other.
    struct TimedPorts {
        ports: VecDeque<RecordingPort>,
    }

    impl PortProvider for TimedPorts {
        type Port = RecordingPort;
        async fn open(
            &mut self,
            filter: &DeviceFilter,
            _: u32,
            _: Duration,
        ) -> Result<RecordingPort, TransportError> {
            self.ports.pop_front().ok_or(TransportError::NotFound {
                filter: filter.to_string(),
            })
        }
    }

    impl MonitorPorts for TimedPorts {
        async fn open_target(
            &mut self,
            _: &MonitorTarget,
            baud_rate: u32,
        ) -> Result<RecordingPort, TransportError> {
            let any = DeviceFilter {
                vendor: 0,
                product: None,
                serial_number: None,
            };
            PortProvider::open(self, &any, baud_rate, Duration::ZERO).await
        }

        fn name(&self, _: &RecordingPort, _: &MonitorTarget) -> String {
            "fake".to_string()
        }
    }

    /// Runs `script` over `ports`. Gives the ending and what the script wrote.
    fn scripted(
        script: &str,
        clock: &VirtualClock,
        ports: Vec<TimedPort>,
    ) -> (Ending, Vec<(Duration, Vec<u8>)>) {
        let writes = Writes::default();
        let mut ports = TimedPorts {
            ports: ports
                .into_iter()
                .map(|port| RecordingPort {
                    port,
                    clock: clock.clone(),
                    writes: Rc::clone(&writes),
                })
                .collect(),
        };
        let mut options = options(false, false, false);
        options.end.clock = Rc::new(clock.clone());
        options.end.script = Some(script::parse(script).unwrap());
        let first = ports.ports.pop_front();
        let ending = block_on(monitor(
            &mut ports,
            first,
            &arduino(),
            &options,
            &mut ScriptedConsole::new(vec![]),
            None,
        ))
        .unwrap();
        let writes = writes.borrow().clone();
        (ending, writes)
    }

    #[test]
    fn the_time_before_the_monitor_does_not_count_against_the_first_step() {
        let clock = VirtualClock::new();
        // The flash took 15 s.
        clock.advance(Duration::from_secs(15));
        let port =
            TimedPort::new(clock.clone()).send_at(Duration::from_millis(15_500), b"ready\r\n");
        let (ending, _) = scripted("expect 'ready'\n", &clock, vec![port]);
        assert_eq!(ending, Ending::ScriptPassed);
    }

    #[test]
    fn a_prompt_of_the_old_connection_is_not_answered_on_the_new_one() {
        let clock = VirtualClock::new();
        let first = TimedPort::new(clock.clone())
            .send_at(Duration::from_millis(100), b"login: ")
            .leave_at(Duration::from_millis(200));
        let second = TimedPort::new(clock.clone())
            .send_at(Duration::from_millis(1500), b"booting\r\n")
            .send_at(Duration::from_millis(3000), b"login: ");
        let (ending, writes) = scripted(
            "answer 'login: ' send \"root\\r\" quiet 500ms timeout 10s\n",
            &clock,
            vec![first, second],
        );
        assert_eq!(ending, Ending::ScriptPassed);
        assert_eq!(writes, [(Duration::from_millis(3500), b"root\r".to_vec())]);
    }
}
