//! `nanoflash run --remote`: runs an image on a board of a hardware test server.
//!
//! The command sends the image to the server with `POST <address>/targets/<name>/runs`. The
//! server answers with the run, a resource that has an identifier. The command then reads the
//! output of the run with `GET <address>/runs/<identifier>/output?follow=true`: the server
//! flashes a board, watches it and streams one JSON record per line. The command prints the
//! records as `nanoflash run` prints what it sees on a local board, and it exits with the exit
//! code that the last record, `server-result`, holds. `GET <address>/targets` lists the targets
//! of the server.
//!
//! Every request has the header `Authorization: Bearer <token>`. The token comes from the
//! environment variable `NANOFLASH_TOKEN`. A command-line argument would show the token to every
//! user of the machine.
//!
//! The functions of this module take the HTTP client and the sleep as parameters, so that the
//! tests need no socket and no wait. The tests of the command with a fake server are in
//! `tests/remote.rs`.

mod client;
mod follow;
mod input;
mod terminal;

use crate::device::{FlashSummary, summary_text};
use crate::monitor::console::add_carriage_returns;
use crate::monitor::defmt::DefmtFrame;
use crate::monitor::end::{EndArguments, EndConditions, Ending, Found, parse_duration};
use crate::monitor::lines::{MALFORMED_TEXT, Record, defmt_text, json_line};
use crate::output::{Failure, Mode, render};
use client::{Method, Request, Response};
use input::{ByteSource, Bytes, InputForwarder, Lines};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, ErrorKind, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

/// The media type of one JSON document.
const JSON: &str = "application/json";
/// The media type of the records of a run: one JSON object for each line.
const NDJSON: &str = "application/x-ndjson";

/// The environment variable that holds the token of the server.
pub const TOKEN_VARIABLE: &str = "NANOFLASH_TOKEN";

/// How long the command lets a run last when `--timeout` is absent. The server has its own
/// limit; this one only keeps a stuck connection from lasting for ever.
const DEFAULT_RUN_LIMIT: Duration = Duration::from_secs(60 * 60);
/// What the command adds to the time of the run. A run can wait in the queue of the server before
/// it starts, and the flash needs a few minutes. The default `queue-wait` of the server is 15
/// minutes, so the margin is 20 minutes.
const RESPONSE_MARGIN: Duration = Duration::from_secs(20 * 60);
/// How long the list of the targets can take.
const LIST_LIMIT: Duration = Duration::from_secs(30);
/// How many times the command sends a request that the server answers with 503. The option
/// `--queue-wait` bounds the time, and this bounds the count when `Retry-After` is 0.
const MAXIMUM_ATTEMPTS: u32 = 100;
/// How long the handler of a signal can take to end the command. See `interrupted`.
const SIGNAL_LIMIT: Duration = Duration::from_secs(3);
/// How long the request that cancels the run can take: the connection, the TLS handshake and the
/// request on a slow link. It is part of `SIGNAL_LIMIT`: the handler still needs time to write
/// the result, and the watchdog ends the command at `SIGNAL_LIMIT`, so `CANCEL_LIMIT` stays
/// shorter.
const CANCEL_LIMIT: Duration = Duration::from_secs(2);
/// How long the command waits before it sends again, when the server gives no `Retry-After`.
const DEFAULT_RETRY_WAIT: Duration = Duration::from_secs(5);
/// The shortest wait before the command sends again. A `Retry-After` of 0 would make the command
/// send up to `MAXIMUM_ATTEMPTS` requests at once, each with the whole image.
const MINIMUM_RETRY_WAIT: Duration = Duration::from_secs(1);
/// The longest record of the stream, in bytes, without its line ending (`\n` or `\r\n`).
const MAXIMUM_RECORD: u64 = 1024 * 1024;
/// How much of the body of an error response, or of the list of targets, the command reads.
const MAXIMUM_BODY: u64 = 1024 * 1024;
/// How many characters of a body that is not JSON an error message shows.
const MAXIMUM_DETAIL: usize = 200;

/// What `nanoflash run --remote` needs.
pub struct RemoteArguments<'a> {
    /// The address of the server, `http://` or `https://`, without the path of a request.
    pub address: &'a str,
    /// The name of the target that runs the image.
    pub target: Option<&'a str>,
    /// Print the targets of the server and do nothing else.
    pub list_targets: bool,
    /// The image to run.
    pub image: Option<&'a Path>,
    /// The end conditions, as the user wrote them. The local run checks the same text with the
    /// same code, so a text is valid on both paths or on neither.
    pub end: EndArguments<'a>,
    /// The longest total time to wait for a place in a full queue, such as `5m`; by default no
    /// wait.
    pub queue_wait: Option<&'a str>,
    /// Send the keys of the terminal, or the bytes of standard input, unchanged: the server starts
    /// the command of the run with `--raw`.
    pub raw: bool,
    /// Print JSON.
    pub json: bool,
}

/// What stops the command.
#[derive(Debug)]
struct Fault {
    /// The exit code: 1 when the request is wrong, 2 when the server or the connection fails.
    code: u8,
    /// `input` or `device`: the class of the error, as in the JSON of the other commands.
    class: &'static str,
    /// `input` or `remote`.
    kind: &'static str,
    /// The HTTP status, when the server answered one.
    status: Option<u16>,
    /// The message.
    message: String,
    /// Standard output is closed: nothing is printed.
    silent: bool,
}

impl Fault {
    /// A request that the user must change: an argument, the token or the image.
    fn input(message: impl Into<String>) -> Fault {
        Fault {
            code: 1,
            class: "input",
            kind: "input",
            status: None,
            message: message.into(),
            silent: false,
        }
    }

    /// A failure of the server, of the connection or of the board behind it.
    fn device(message: impl Into<String>) -> Fault {
        Fault {
            code: 2,
            class: "device",
            kind: "remote",
            status: None,
            message: message.into(),
            silent: false,
        }
    }

    /// Standard output closed: the command ends without a message.
    fn closed() -> Fault {
        Fault {
            silent: true,
            ..Fault::input(String::new())
        }
    }

    /// The error as the objects of the error records of the other commands.
    fn objects(&self) -> Vec<Value> {
        let mut object = json!({"kind": self.kind, "class": self.class, "message": self.message});
        if let (Some(status), Value::Object(map)) = (self.status, &mut object) {
            map.insert("status".into(), json!(status));
        }
        vec![object]
    }
}

/// What the printer and the handler of a signal share. One lock holds the state of the output
/// and of the run, so that the handler sees both in one step. The exit code for a signal is
/// outside the lock: the watchdog of the handler must read it when the lock is held by a thread
/// that is blocked in a write.
#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    /// The exit code that the command ends with when the watchdog of the handler must end it, or
    /// `NO_CODE` for the code of the ending of the handler. The command sets it before each write
    /// that can block, to the code that the output already written says: the code of the result
    /// of the run, of the server or of the failure.
    code: AtomicU16,
    /// The address that cancels the run on the server. The command sets it once, when the server
    /// has created the run. The handler of a signal sends the cancel there.
    run: OnceLock<String>,
    /// The command has finished (see `State::finished`). The flag is outside the lock, so that
    /// the handler of a signal and the forwarder of the input can read it while a write holds
    /// the lock.
    ended: AtomicBool,
    /// The handler of a signal has started. From then on the handler decides how the command
    /// ends: a record of the server that comes while the cancel is on its way does not finish
    /// the run and does not give a result. Without this, the `server-result` of the cancelled
    /// run (137) could win over the `interrupted` result and the exit code 6.
    interrupting: AtomicBool,
    /// The command writes no text of its own: the mode is JSON lines. A note from another thread
    /// then writes nothing, as the notes of the follower do not.
    quiet: AtomicBool,
    /// The terminal is in raw mode and standard output is that terminal: a line feed does not
    /// return the cursor to the first column, so the command writes a carriage return before it.
    raw_output: AtomicBool,
    /// The terminal is in raw mode and standard error is that terminal: a note ends with a
    /// carriage return and a line feed.
    raw_error: AtomicBool,
}

/// The value of `Shared::code` when no code was set.
const NO_CODE: u16 = u16::MAX;

/// The state that the lock of `Shared` guards.
#[derive(Debug)]
struct State {
    /// Whether the last byte of standard output ended a line.
    at_line_start: bool,
    /// The run is over: the result is printed, or the command is about to fail or to return. The
    /// handler of a signal then prints nothing and leaves the exit code to the command.
    finished: bool,
    /// The exit code of the result that the run reported (the record `result`), when the
    /// command has shown it. The server sends `server-result` only after the command ended and
    /// its output is read, so a signal can arrive between the two records. The result is then
    /// printed: the handler adds none and ends the command with this code.
    result: Option<u8>,
    /// Whether the last byte that the command showed was a carriage return, for the translation
    /// of the line feeds of a raw terminal (see `Shared::raw_output`).
    after_carriage_return: bool,
}

impl Shared {
    fn new() -> Arc<Shared> {
        Arc::new(Shared {
            state: Mutex::new(State {
                at_line_start: true,
                finished: false,
                result: None,
                after_carriage_return: false,
            }),
            code: AtomicU16::new(NO_CODE),
            run: OnceLock::new(),
            ended: AtomicBool::new(false),
            interrupting: AtomicBool::new(false),
            quiet: AtomicBool::new(false),
            raw_output: AtomicBool::new(false),
            raw_error: AtomicBool::new(false),
        })
    }

    /// The end of a note on standard error: a raw terminal needs the carriage return.
    fn error_ending(&self) -> &'static str {
        if self.raw_error.load(Ordering::SeqCst) {
            "\r\n"
        } else {
            "\n"
        }
    }

    /// The line ending that the command writes to standard output of its own, outside the lines
    /// of the device: a raw terminal needs the carriage return.
    fn output_ending(&self) -> &'static str {
        if self.raw_output.load(Ordering::SeqCst) {
            "\r\n"
        } else {
            "\n"
        }
    }

    /// Sets the exit code for the watchdog of the handler. See `Shared::code`.
    fn set_code(&self, code: u8) {
        self.code.store(u16::from(code), Ordering::SeqCst);
    }

    /// Writes a line to `err` for a thread that is not the one of the printer, such as the
    /// forwarder of the input. The line goes under the lock, so it cannot land in the middle of a
    /// write of the printer. Nothing is written in the JSON mode, after the command has finished
    /// (the result is the last output) or while the handler of a signal decides.
    fn late_note(&self, text: &str, err: &mut dyn Write) {
        if self.quiet.load(Ordering::SeqCst) {
            return;
        }
        let state = locked(self);
        if state.finished || self.interrupting() {
            return;
        }
        let _ = write!(err, "{}{}", plain(text), self.error_ending());
    }

    /// Whether the handler of a signal has started.
    fn interrupting(&self) -> bool {
        self.interrupting.load(Ordering::SeqCst)
    }

    /// The exit code for the watchdog of the handler, when the command set one.
    fn code(&self) -> Option<u8> {
        u8::try_from(self.code.load(Ordering::SeqCst)).ok()
    }
}

/// Takes the lock. A thread that panicked while it held the lock leaves a state that is still
/// valid, so the lock is taken again.
fn locked(shared: &Shared) -> MutexGuard<'_, State> {
    shared.state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the write that the printer is about to do shows the result of the run after the
/// handler of a signal has started. The handler writes the one result, `interrupted`, so the
/// write is dropped. The caller holds the lock and asks once: a handler that starts after the
/// answer finds the result in the shared state and ends with its code.
fn drop_result(pending_result: &mut Option<u8>, shared: &Shared) -> bool {
    if pending_result.is_some() && shared.interrupting() {
        *pending_result = None;
        return true;
    }
    false
}

/// Where the command prints, and what it knows of what it printed.
struct Printer<'a> {
    mode: Mode,
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
    /// The state that the handler of a signal reads. Each write holds the lock, so the handler
    /// never writes in the middle of a write of the command.
    shared: Arc<Shared>,
    /// The exit code of the result of the run that the next write shows. The write records it in
    /// the shared state, in the same critical section, after it succeeds: a signal before that
    /// point prints `interrupted` and the command exits with 6, and a signal after it adds no
    /// second result. Without this, a signal between the record and the write exits with 0 and
    /// no result line.
    pending_result: Option<u8>,
    /// The end conditions of the run. The note of the result needs them: the record of the
    /// result holds the outcome, and the text of the note comes from the conditions.
    end: EndConditions,
}

impl<'a> Printer<'a> {
    fn new(mode: Mode, out: &'a mut dyn Write, err: &'a mut dyn Write) -> Self {
        let shared = Shared::new();
        shared
            .quiet
            .store(mode == Mode::JsonLines, Ordering::SeqCst);
        Printer {
            mode,
            out,
            err,
            shared,
            pending_result: None,
            end: EndConditions::default(),
        }
    }

    /// Writes `bytes` to standard output, and notes whether a line is open.
    fn write(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        let mut shared = locked(&self.shared);
        if drop_result(&mut self.pending_result, &self.shared) {
            return Ok(());
        }
        // A raw terminal does not move the cursor to the first column at a line feed. This holds
        // for the records of the JSON mode too, as it does for the local console. Raw output is
        // set only when standard output is a terminal.
        let shown;
        let written = if self.shared.raw_output.load(Ordering::SeqCst) {
            shown = add_carriage_returns(bytes, &mut shared.after_carriage_return);
            shown.as_slice()
        } else {
            bytes
        };
        match self.out.write_all(written).and_then(|()| self.out.flush()) {
            Ok(()) => {
                if let Some(last) = bytes.last() {
                    shared.at_line_start = *last == b'\n';
                }
                if let Some(code) = self.pending_result.take() {
                    shared.result = Some(code);
                }
                Ok(())
            }
            Err(error) if error.kind() == ErrorKind::BrokenPipe => Err(Fault::closed()),
            Err(error) => Err(Fault::device(format!(
                "cannot write standard output: {error}"
            ))),
        }
    }

    /// Writes a line to standard error. The text can come from the server, so the control
    /// characters of a terminal are replaced: see `plain`.
    fn note(&mut self, text: &str) {
        let mut shared = locked(&self.shared);
        if drop_result(&mut self.pending_result, &self.shared) {
            return;
        }
        let _ = write!(self.err, "{}{}", plain(text), self.shared.error_ending());
        if let Some(code) = self.pending_result.take() {
            shared.result = Some(code);
        }
    }

    /// Tells the handler of a signal that the run has a result, with its exit code. The command
    /// calls it just before it writes the record `result` of the run. The code goes to the
    /// watchdog at once, because the write can block. It goes to the state that the handler reads
    /// when the write is done: see `pending_result`.
    fn result_seen(&mut self, code: u8) {
        // After the handler of a signal has started, the result of the run is not shown, so the
        // watchdog must not take its code.
        if !self.shared.interrupting() {
            self.shared.set_code(code);
        }
        self.pending_result = Some(code);
    }

    /// Tells the handler of a signal that the run is over, and with which exit code the command
    /// ends. The command calls it before it writes the last record of the server, before it
    /// reports a failure and before it returns, so a signal after that point changes nothing,
    /// and the watchdog of a handler that waits for a blocked write ends the command with `code`.
    ///
    /// After the handler of a signal has started, the handler decides: the call changes nothing.
    fn finish(&self, code: u8) {
        if self.shared.interrupting() {
            return;
        }
        self.shared.set_code(code);
        locked(&self.shared).finished = true;
        self.shared.ended.store(true, Ordering::SeqCst);
    }

    /// Shows a line of the device. An incomplete line has no line ending, as in the monitor.
    fn device_line(&mut self, text: &str, complete: bool) -> Result<(), Fault> {
        let mut shown = text.to_string();
        if complete {
            shown.push('\n');
        }
        self.write(shown.as_bytes())
    }

    /// Shows `text`, which ends with a line ending, after a line break if a line is open, as the
    /// monitor shows a defmt frame.
    fn own_line(&mut self, text: &str) -> Result<(), Fault> {
        let mut shown = String::new();
        if !locked(&self.shared).at_line_start {
            shown.push('\n');
        }
        shown.push_str(text);
        self.write(shown.as_bytes())
    }

    /// Shows one record that the server passes through from `nanoflash run --json`, or that the
    /// server adds, as the text mode of the local command shows it. A record that the command
    /// does not know is left out, so that a server with new records still works.
    fn show(&mut self, record: &Value) -> Result<(), Fault> {
        if let Some(kind) = record.get("record").and_then(Value::as_str) {
            if kind == "server-log"
                && let Some(text) = record.get("text").and_then(Value::as_str)
            {
                self.note(text.trim_end_matches(['\r', '\n']));
            }
            return Ok(());
        }
        // The record `result` has the member `line` too, the line that decided: it is not a line
        // of the device.
        if record.get("event").and_then(Value::as_str) == Some("result") {
            let has_text = record.get("matched").and_then(Value::as_str).is_some();
            let note = match result_ending(record) {
                // A failure that no text decided, such as a failure of the device on the server.
                // `describe` would write `found ""`.
                Some(Ending::Failed(_)) if !has_text => "result: failed".to_string(),
                Some(ending) => self.end.describe(&ending),
                None => format!(
                    "result: {}",
                    record.get("result").and_then(Value::as_str).unwrap_or("?")
                ),
            };
            self.note(&note);
            return Ok(());
        }
        if let Some(text) = record.get("line").and_then(Value::as_str) {
            let complete = record.get("complete").and_then(Value::as_bool) != Some(false);
            return self.device_line(text, complete);
        }
        if let Some(frame) = record.get("defmt").and_then(defmt_frame) {
            return self.own_line(&defmt_text(&frame));
        }
        match record.get("event").and_then(Value::as_str) {
            Some("malformed_defmt_frame") => self.own_line(MALFORMED_TEXT),
            Some("connected") => {
                let port = record.get("port").and_then(Value::as_str).unwrap_or("?");
                self.note(&format!("connected to {port}"));
                Ok(())
            }
            Some("disconnected") => {
                self.note("the device left");
                Ok(())
            }
            Some("flashed") => self.flashed(record.get("report")),
            Some("error") => {
                let errors = record.get("errors").and_then(Value::as_array);
                for message in errors
                    .into_iter()
                    .flatten()
                    .filter_map(|error| error.get("message").and_then(Value::as_str))
                {
                    self.note(&format!("error: {message}"));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Shows the report of the flash: the warnings on standard error, then the sentences.
    fn flashed(&mut self, report: Option<&Value>) -> Result<(), Fault> {
        let Some(report) = report else {
            return Ok(());
        };
        let warnings = report.get("warnings").and_then(Value::as_array);
        for message in warnings
            .into_iter()
            .flatten()
            .filter_map(|warning| warning.get("message").and_then(Value::as_str))
        {
            self.note(&format!("warning: {message}"));
        }
        match flash_summary(report) {
            Some(summary) => self.own_line(&summary_text(&summary)),
            None => Ok(()),
        }
    }

    /// Prints a failure as the other commands do: on standard error, as one JSON document, or
    /// as the last line of the JSON lines.
    fn report(&mut self, fault: &Fault) {
        if fault.silent {
            return;
        }
        let objects = fault.objects();
        let _ = match self.mode {
            Mode::Human => {
                self.note(&format!("error: {}", fault.message));
                Ok(())
            }
            Mode::Json => self.write(render(&json!({"ok": false, "errors": objects})).as_bytes()),
            Mode::JsonLines => {
                self.write(json_line(SystemTime::now(), &Record::Error(&objects)).as_bytes())
            }
        };
    }
}

/// The ending that the record `result` of a run holds, so that `EndConditions::describe` writes
/// the same note as the local run. A record without a result is a run that no end condition
/// decided: `Ending::Stopped`. A word that the command does not know gives `None`.
fn result_ending(record: &Value) -> Option<Ending> {
    let found = || Found {
        text: record
            .get("matched")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        line: record
            .get("line")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };
    let has_match = record.get("matched").and_then(Value::as_str).is_some();
    match record.get("result") {
        None | Some(Value::Null) => Some(Ending::Stopped),
        Some(Value::String(word)) => match word.as_str() {
            "passed" => Some(Ending::Passed(has_match.then(found))),
            "failed" => Some(Ending::Failed(found())),
            "timed-out" => Some(Ending::TimedOut),
            "interrupted" => Some(Ending::Interrupted),
            _ => None,
        },
        Some(_) => None,
    }
}

/// The defmt frame of the member `defmt` of a record.
fn defmt_frame(value: &Value) -> Option<DefmtFrame> {
    let text = |member: &str| value.get(member).and_then(Value::as_str).map(String::from);
    let location = value.get("location");
    let from_location = |member: &str| {
        location
            .and_then(|location| location.get(member))
            .and_then(Value::as_str)
            .map(String::from)
    };
    Some(DefmtFrame {
        level: text("level"),
        message: text("message")?,
        device_timestamp: text("device_timestamp"),
        file: from_location("file"),
        line: location
            .and_then(|location| location.get("line"))
            .and_then(Value::as_u64)
            .and_then(|line| u32::try_from(line).ok()),
        module: from_location("module"),
    })
}

/// The members of the report of a flash that its sentences use.
fn flash_summary(report: &Value) -> Option<FlashSummary> {
    let chip = report.get("chip")?;
    let images = report
        .get("images")?
        .as_array()?
        .iter()
        .filter_map(|image| {
            Some((
                image.get("offset")?.as_u64()?,
                plain(image.get("label")?.as_str()?),
                image.get("size")?.as_u64()?,
            ))
        })
        .collect();
    // The names come from the server, and the sentences have line feeds of their own, so the
    // names are cleaned here and the sentences are not.
    Some(FlashSummary {
        board: plain(report.get("board")?.as_str()?),
        chip: plain(chip.get("chip")?.as_str()?),
        flash_size: chip.get("flash_size").and_then(Value::as_u64),
        secure_download_mode: chip
            .get("secure_download_mode")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        // The server runs `run`, which refuses a board with a USB device: no run has such a report.
        cannot_read_back: false,
        verified: report
            .get("verified")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        images,
    })
}

/// Whether a terminal or a reader can take `character` for something other than a letter of a
/// text: a control character of Unicode (C0, DEL and C1, so the line feed and the carriage
/// return too), a separator of lines or paragraphs (U+2028, U+2029) and a control of the
/// direction of the text (U+202A to U+202E and U+2066 to U+2069). The tab is not one of them.
fn is_unsafe(character: char) -> bool {
    match character {
        '\t' => false,
        '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => true,
        _ => character.is_control(),
    }
}

/// `text` from the server without the characters of `is_unsafe`, each one replaced with U+FFFD.
/// An escape sequence can move the cursor, change the title or write to the clipboard (OSC 52).
/// A line feed in the text of the server could start a line that looks like a line of the
/// command, such as `result: passed`. A control of the direction can reorder the text. The
/// command applies this to every text that the server writes: the notes, the error messages, the
/// result notes and the names of the targets. The lines of the device and the defmt frames stay as
/// the device wrote them, as on a local run, because the user chose that device.
fn plain(text: &str) -> String {
    text.chars()
        .map(|character| {
            if is_unsafe(character) {
                '\u{FFFD}'
            } else {
                character
            }
        })
        .collect()
}

/// A target of the server.
#[derive(Debug, Serialize, Deserialize)]
struct Target {
    name: String,
    busy: bool,
}

/// The characters that stay as they are in a path segment or a query value: the unreserved
/// characters of RFC 3986.
const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Percent-encodes `text` for a path segment or a query value.
fn percent_encode(text: &str) -> String {
    utf8_percent_encode(text, UNRESERVED).to_string()
}

/// The name of a target, checked. The server uses the same rule: letters, digits, `.`, `_` and
/// `-`, and not `.` or `..`. The name is a segment of the path of the request. A proxy that
/// normalises paths turns `/targets/../run` into another path of the server, and the token and
/// the image would go there.
fn target_name(name: Option<&str>) -> Result<&str, Fault> {
    let name = name.filter(|name| !name.is_empty()).ok_or_else(|| {
        Fault::input(
            "--remote needs --target, the name of a target of the server: --list-targets prints the targets",
        )
    })?;
    let allowed = |character: char| character.is_ascii_alphanumeric() || "._-".contains(character);
    if name == "." || name == ".." || !name.chars().all(allowed) {
        return Err(Fault::input(format!(
            "--target \"{}\" is not the name of a target: a name has letters, digits, \".\", \"_\" and \"-\", and is not \".\" or \"..\"",
            plain(name)
        )));
    }
    Ok(name)
}

/// The address of the server without a slash at its end. It must be an `http://` or `https://`
/// address with a host.
fn base_address(address: &str) -> Result<String, Fault> {
    let trimmed = address.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    let host = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"));
    match host {
        Some(host) if !host.is_empty() && !trimmed.contains(['?', '#']) => Ok(trimmed.to_string()),
        _ => Err(Fault::input(format!(
            "--remote needs an address that starts with http:// or https://, has a host and has no query, such as https://tests.example.com: got \"{address}\""
        ))),
    }
}

/// The token of the environment, checked.
fn bearer_token(value: Option<&str>) -> Result<String, Fault> {
    let token = value.map(str::trim).unwrap_or_default();
    if token.is_empty() {
        return Err(Fault::input(format!(
            "the environment variable {TOKEN_VARIABLE} is not set or is empty: --remote needs the token of the server in it"
        )));
    }
    // The text goes in a header. The message does not repeat it.
    if !token.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(Fault::input(format!(
            "the environment variable {TOKEN_VARIABLE} has a character that a header cannot hold: a token has no space, no control character and no non-ASCII character"
        )));
    }
    Ok(token.to_string())
}

/// The text of a duration for the query: whole seconds when it has no fraction, else
/// milliseconds. Every parser of the units `ms` and `s` reads it, whatever the user wrote
/// (`2 m` becomes `120s`).
fn duration_text(duration: Duration) -> String {
    let milliseconds = duration.as_millis();
    if milliseconds.is_multiple_of(1000) {
        format!("{}s", milliseconds / 1000)
    } else {
        format!("{milliseconds}ms")
    }
}

/// The message for a `--queue-wait` that `parse_duration` refuses. The parser writes for the time
/// limit of a run, so its hint for a zero ("the time limit must be longer") does not fit. A zero
/// wait is "no wait", which is what the command does when the option is absent.
fn queue_wait_message(message: &str) -> String {
    let hint = "the time limit must be longer";
    let message = message.replace(
        hint,
        "--queue-wait needs a wait longer than zero, or no option for no wait",
    );
    format!("--queue-wait: {message}")
}

/// The fault of an end condition that the command refuses.
fn end_fault(failure: Failure) -> Fault {
    match failure {
        Failure::Input(message) => Fault::input(message),
        _ => Fault::input("the end conditions are not valid"),
    }
}

/// The address of the request that creates a run on `target`, with the end conditions as its
/// query. With `raw`, the query has `raw=true`: a server of an older version refuses it, so
/// without `raw` the query has no such parameter.
fn creation_url(base: &str, end: &EndConditions, target: &str, raw: bool) -> String {
    let mut query = Vec::new();
    if let Some(text) = &end.until {
        query.push(format!("until={}", percent_encode(text)));
    }
    for text in &end.fail_on {
        query.push(format!("fail-on={}", percent_encode(text)));
    }
    if let Some(timeout) = end.timeout {
        query.push(format!("timeout={}", duration_text(timeout)));
    }
    if raw {
        query.push("raw=true".to_string());
    }
    let mut url = format!("{base}/targets/{}/runs", percent_encode(target));
    if !query.is_empty() {
        url.push('?');
        url.push_str(&query.join("&"));
    }
    url
}

/// How long the server asks the command to wait: the header `Retry-After` as a number of
/// seconds, and at least `MINIMUM_RETRY_WAIT`. The other form of the header, a date, is not
/// read.
fn retry_wait(header: Option<&str>) -> Duration {
    header
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map_or(DEFAULT_RETRY_WAIT, Duration::from_secs)
        .max(MINIMUM_RETRY_WAIT)
}

/// What the body of an error response says.
struct Problem {
    /// The message: the member `detail`, else the member `error`, else the start of the text. A
    /// server of the old interface answers with a body that has `error` and no `type`.
    detail: String,
    /// The body is a problem detail of the server (RFC 9457, with the member `type`).
    typed: bool,
    /// The last part of the `type` after the `#`, such as `queue-full`.
    slug: Option<String>,
}

impl Problem {
    /// Reads at most `MAXIMUM_BODY` bytes of `body`.
    fn read(body: impl Read) -> Problem {
        let mut bytes = Vec::new();
        let _ = body.take(MAXIMUM_BODY).read_to_end(&mut bytes);
        let text = String::from_utf8_lossy(&bytes);
        let mut problem = Problem {
            detail: String::new(),
            typed: false,
            slug: None,
        };
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) {
            let kind = map.get("type").and_then(Value::as_str);
            problem.typed = kind.is_some();
            problem.slug = kind
                .and_then(|kind| kind.rsplit_once('#'))
                .map(|(_, slug)| slug.to_string());
            for member in ["detail", "error"] {
                if let Some(Value::String(message)) = map.get(member) {
                    problem.detail.clone_from(message);
                    return problem;
                }
            }
        }
        let text: String = text.trim().chars().take(MAXIMUM_DETAIL).collect();
        problem.detail = if text.is_empty() {
            "the server gave no message".to_string()
        } else {
            text
        };
        problem
    }
}

/// The failure of a response that the command did not expect: the status and the message of the
/// server. A redirect and a refusal of the request are input errors. A status that can pass
/// (408), a failure of the server and an unexpected success status are device errors.
fn http_fault(response: Response) -> Fault {
    let status = response.status;
    let location = response.location.clone();
    fault_of(status, location, &Problem::read(response.body))
}

/// The failure for `status`, with the problem that the server wrote.
fn fault_of(status: u16, location: Option<String>, problem: &Problem) -> Fault {
    let detail = &problem.detail;
    let (code, what) = match status {
        300..=399 => (
            1,
            match location {
                Some(location) => format!(
                    "the server moved the request to {location}: give that address to --remote"
                ),
                None => "the server moved the request".to_string(),
            },
        ),
        400 => (1, "the server refused the parameters".to_string()),
        401 | 403 => (1, "the server refused the token".to_string()),
        404 => (
            1,
            "the server has no such target: --list-targets prints the targets".to_string(),
        ),
        413 => (
            1,
            "the server refused the image: it is too large".to_string(),
        ),
        // A status that says that the request may work later, or that the server failed.
        408 => (2, "the server gave up waiting for the request".to_string()),
        429 => (2, "the server asks for fewer requests".to_string()),
        // The server answers 503 for three problems. Only `queue-full` is a full queue. A body
        // without a slug is the old interface, which has no other 503, or a proxy (the type
        // `about:blank` of RFC 9457 means nothing more than the status).
        503 => (
            2,
            match problem.slug.as_deref() {
                None => "the queue of the server is full",
                Some("queue-full") => "the queue of the server is full",
                Some("server-stopping") => "the server is stopping",
                Some("server-failure") => "the server failed",
                _ => "the server is not available",
            }
            .to_string(),
        ),
        500.. => (2, "the server failed".to_string()),
        // The caller handles the success status that it expects. Another one is an answer that
        // the contract does not have: the command cannot tell what the server did with the
        // image.
        200..=299 => (
            2,
            "the server answered with a success status that the command does not expect here"
                .to_string(),
        ),
        _ => (1, "the server refused the request".to_string()),
    };
    Fault {
        code,
        class: if code == 1 { "input" } else { "device" },
        kind: "remote",
        status: Some(status),
        // A detail that only repeats the label adds nothing.
        message: if detail == &what {
            format!("{what} (HTTP {status})")
        } else {
            format!("{what} (HTTP {status}): {detail}")
        },
        silent: false,
    }
}

/// The failure of a creation that the server answered with 404. A server of the old interface
/// has no path for a run: its body has no `type`. A server of this interface answers 404 for an
/// unknown target, with a problem detail.
fn creation_fault(response: Response) -> Fault {
    let location = response.location.clone();
    let problem = Problem::read(response.body);
    if problem.typed {
        return fault_of(404, location, &problem);
    }
    Fault {
        status: Some(404),
        ..Fault::input("the server is older than this client: update nanoflash-server")
    }
}

/// The failure to reach the server.
fn connection_fault(address: &str, message: &str) -> Fault {
    Fault::device(format!("cannot reach the server at {address}: {message}"))
}

/// How a read of the output of a run ended.
#[derive(Debug)]
enum Streamed {
    /// The last record, `server-result`, came: the exit code of the run.
    Result(u8),
    /// The connection failed or closed before `server-result`, or in the middle of a record.
    Cut {
        /// Why the stream ended.
        reason: String,
        /// The stream gave at least one complete line, an empty keep-alive line included. The
        /// connection worked: a cut after it says nothing about the server being gone.
        alive: bool,
    },
}

/// Shows the records of the stream, and counts them in `received`. Returns the exit code of the
/// last record, `server-result`.
///
/// With JSON, each line is written as the server sent it. Without it, each record is shown as
/// the local command shows it. `received` counts the complete lines that are not empty: a
/// client that asks for the output again after a cut gives this count as `from`. An empty line is
/// a keep-alive line of the server: it is not a record. A last line without its line ending is
/// not complete: it is a cut, and it is not counted. A stream that ends without `server-result`
/// is a cut too: the command cannot tell whether the run ended.
fn stream(
    mut reader: impl BufRead,
    printer: &mut Printer<'_>,
    received: &mut u64,
) -> Result<Streamed, Fault> {
    let mut line = Vec::new();
    let mut alive = false;
    loop {
        line.clear();
        let count = match (&mut reader)
            // The limit and the longest line ending (2 bytes), and one more byte that shows a
            // record that is too long.
            .take(MAXIMUM_RECORD + 3)
            .read_until(b'\n', &mut line)
        {
            Ok(count) => count,
            Err(error) => {
                return Ok(Streamed::Cut {
                    reason: format!(
                        "the connection failed before the server sent its result: {error}"
                    ),
                    alive,
                });
            }
        };
        if count == 0 {
            return Ok(Streamed::Cut {
                reason: "the server closed the connection before it sent its result: the run may not have ended, check the server"
                    .to_string(),
                alive,
            });
        }
        let ending = if line.ends_with(b"\r\n") {
            2
        } else {
            usize::from(line.ends_with(b"\n"))
        };
        if (line.len() - ending) as u64 > MAXIMUM_RECORD {
            return Err(Fault::device(format!(
                "the server sent a record of more than {MAXIMUM_RECORD} bytes"
            )));
        }
        if ending == 0 {
            return Ok(Streamed::Cut {
                reason: "the server closed the connection in the middle of a record".to_string(),
                alive,
            });
        }
        alive = true;
        let content = line.trim_ascii_end();
        if content.is_empty() {
            continue;
        }
        // Check the line before it is written: a line that is not JSON must not reach standard
        // output, where the next line of a JSON consumer is the error record.
        let record: Value = serde_json::from_slice(content).map_err(|error| {
            Fault::device(format!("the server sent a line that is not JSON: {error}"))
        })?;
        *received = received.saturating_add(1);
        if record.get("event").and_then(Value::as_str) == Some("result") {
            // The run reports its result. A signal from here on prints no second result, and
            // the command ends with the exit code of this one, until `server-result` comes.
            let code = result_ending(&record).map_or(1, |ending| ending.exit_code());
            printer.result_seen(code);
        }
        let is_result = record.get("record").and_then(Value::as_str) == Some("server-result");
        if is_result {
            // The run is over for the server. A signal from here on must not add a second
            // result: the exit code is the one of the server.
            printer.finish(server_exit_code(&record).unwrap_or(2));
        }
        if printer.mode == Mode::JsonLines {
            let mut passed = content.to_vec();
            passed.push(b'\n');
            printer.write(&passed)?;
        }
        if is_result {
            return result_code(&record, printer).map(Streamed::Result);
        }
        if printer.mode != Mode::JsonLines {
            printer.show(&record)?;
        }
    }
}

/// The exit code of the record `server-result`, or `None` when the record has none. A code that
/// no exit status holds, such as -1 for a signal, is a failure: 1.
fn server_exit_code(record: &Value) -> Option<u8> {
    code_of(record.get("exit-code").and_then(Value::as_i64))
}

/// The exit code of the command for the exit code `code` of a run. A code that no exit status
/// holds, such as -1 for a signal, is a failure: 1.
fn code_of(code: Option<i64>) -> Option<u8> {
    code.map(|code| u8::try_from(code).unwrap_or(1))
}

/// The exit code of the record `server-result`.
fn result_code(record: &Value, printer: &mut Printer<'_>) -> Result<u8, Fault> {
    ending_code(
        record.get("exit-code").and_then(Value::as_i64),
        record.get("stopped-by").and_then(Value::as_str),
        record.get("timed-out-by-server").and_then(Value::as_bool) == Some(true),
        printer,
    )
}

/// The exit code of a run that ended on the server, from the values that the record
/// `server-result` or the run holds.
///
/// A run that never started has no exit code. The member `stopped-by` then says why, and the
/// command fails with exit code 2.
fn ending_code(
    exit_code: Option<i64>,
    stopped_by: Option<&str>,
    timed_out: bool,
    printer: &mut Printer<'_>,
) -> Result<u8, Fault> {
    let Some(code) = exit_code else {
        return Err(Fault::device(match stopped_by {
            Some("queue-wait") => {
                "the queue of the server is full: the run waited for the board for the queue-wait of the server and did not start"
            }
            Some("cancel") => "the run was cancelled on the server before it started",
            Some("shutdown") => "the server stopped before the run started",
            _ => {
                "the result of the server has no exit-code, so the command cannot tell whether the run succeeded"
            }
        }));
    };
    if printer.mode != Mode::JsonLines {
        // The command can end by itself and the server then stop reading its output: the exit
        // code is the one of the command, and the note tells that the output is not complete.
        match stopped_by {
            _ if timed_out || stopped_by == Some("deadline") => {
                printer.note("the server stopped the run at its time limit");
            }
            Some("output-limit") => printer.note(
                "the output of the run passed the maximum-output-size of the server: the server stopped the run and cut its output",
            ),
            Some("storage-failure") => printer.note(
                "the server could not write the output of the run: the server stopped the run and its output is not complete",
            ),
            _ => {}
        }
    }
    Ok(code_of(Some(code)).unwrap_or(1))
}

/// Gives the source of the standard input of a run, or `None` for a run without input.
type InputSource<'a> = dyn FnMut(&Arc<Shared>) -> Option<Box<dyn ByteSource>> + 'a;

/// The HTTP client and the sleep, as functions: the tests give others.
struct Services<'a> {
    /// Whether this build has the remote mode. The tests give `true`, whatever the build.
    available: bool,
    /// The value of `NANOFLASH_TOKEN`, when it is set.
    token: Option<String>,
    send: &'a mut dyn FnMut(&Request<'_>) -> Result<Response, String>,
    sleep: &'a mut dyn FnMut(Duration),
    /// Installs the handler of a signal. The command calls it once, just before the first
    /// request, so a signal while the command reads the image or checks its arguments has its
    /// usual effect.
    install: &'a mut dyn FnMut(Interrupt, Arc<Shared>),
    /// Gives the source of the standard input, when the server has created the run. The
    /// production code reads lines, bytes or the keys of a terminal (`standard_input`), and puts
    /// the terminal in raw mode for the keys. `None` forwards no input.
    input: &'a mut InputSource<'a>,
    /// Starts the forwarding of the standard input to the run. The command calls it once, when
    /// the server has created the run. The production code starts a thread that sends the bytes.
    forward_input: &'a mut dyn FnMut(InputForwarder),
}

/// What the command does when a signal ends it.
#[derive(Debug, Clone)]
struct Interrupt {
    /// How the run ends: `end.quit()`, which is `Interrupted` with an end condition and `Stopped`
    /// without.
    ending: Ending,
    /// The note of the result for the text mode.
    note: String,
    /// The local run tells a result only when an end condition is set.
    announce: bool,
}

/// Prints the targets of the server.
fn list_targets(
    base: &str,
    token: &str,
    services: &mut Services<'_>,
    printer: &mut Printer<'_>,
    address: &str,
) -> Result<(), Fault> {
    let url = format!("{base}/targets");
    let response = (services.send)(&Request {
        method: Method::Get,
        url: &url,
        token,
        body: None,
        accept: JSON,
        limit: LIST_LIMIT,
    })
    .map_err(|message| connection_fault(address, &message))?;
    if response.status != 200 {
        return Err(http_fault(response));
    }
    let mut bytes = Vec::new();
    response
        .body
        .take(MAXIMUM_BODY)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            Fault::device(format!("cannot read the targets of the server: {error}"))
        })?;
    let targets: Vec<Target> = serde_json::from_slice(&bytes).map_err(|error| {
        Fault::device(format!(
            "the list of targets of the server cannot be read: {error}"
        ))
    })?;
    if printer.mode == Mode::Json {
        return printer.write(render(&json!({"ok": true, "targets": targets})).as_bytes());
    }
    let mut text = String::new();
    let width = targets
        .iter()
        .map(|target| target.name.chars().count())
        .max()
        .unwrap_or(0);
    for target in &targets {
        let state = if target.busy { "busy" } else { "free" };
        let _ = writeln!(text, "{:<width$}  {state}", plain(&target.name));
    }
    if targets.is_empty() {
        text.push_str("the server has no targets\n");
    }
    printer.write(text.as_bytes())
}

/// Does what `arguments` ask for. Returns the exit code.
fn execute(
    arguments: &RemoteArguments<'_>,
    services: &mut Services<'_>,
    printer: &mut Printer<'_>,
) -> Result<u8, Fault> {
    if !services.available {
        return Err(Fault::input(
            "this build of nanoflash has no remote mode: build it with the cargo feature \"remote\"",
        ));
    }
    if arguments.list_targets {
        // The list needs none of these. The command refuses them, so that a run with a wrong
        // option is not a list that looks fine.
        let given: Vec<&str> = [
            ("--target", arguments.target.is_some()),
            ("--until", arguments.end.until.is_some()),
            ("--fail-on", !arguments.end.fail_on.is_empty()),
            ("--timeout", arguments.end.timeout.is_some()),
            ("--queue-wait", arguments.queue_wait.is_some()),
            ("--raw", arguments.raw),
        ]
        .into_iter()
        .filter_map(|(name, present)| present.then_some(name))
        .collect();
        if !given.is_empty() {
            return Err(Fault::input(format!(
                "--list-targets cannot be used with {}: the list takes no target, no end condition and no input",
                given.join(", ")
            )));
        }
    }
    let base = base_address(arguments.address)?;
    let token = bearer_token(services.token.as_deref())?;
    if arguments.list_targets {
        list_targets(&base, &token, services, printer, arguments.address)?;
        return Ok(0);
    }
    let target = target_name(arguments.target)?;
    let image_path = arguments
        .image
        .ok_or_else(|| Fault::input("--remote needs the image to run"))?;
    // The checks of the local run, before the network: the same text is valid on both paths.
    let end = EndConditions::from_arguments(arguments.end).map_err(end_fault)?;
    printer.end = end.clone();
    let queue_wait = arguments
        .queue_wait
        .map(|text| {
            parse_duration(text).map_err(|message| Fault::input(queue_wait_message(&message)))
        })
        .transpose()?
        .unwrap_or(Duration::ZERO);
    let image = std::fs::read(image_path)
        .map_err(|error| Fault::input(format!("cannot read {}: {error}", image_path.display())))?;
    let url = creation_url(&base, &end, target, arguments.raw);
    let limit = end
        .timeout
        .unwrap_or(DEFAULT_RUN_LIMIT)
        .saturating_add(RESPONSE_MARGIN);
    let ending = end.quit();
    (services.install)(
        Interrupt {
            note: end.describe(&ending),
            announce: end.is_set(),
            ending,
        },
        Arc::clone(&printer.shared),
    );
    let mut waited = Duration::ZERO;
    for _ in 0..MAXIMUM_ATTEMPTS {
        let response = (services.send)(&Request {
            method: Method::Post,
            url: &url,
            token: &token,
            body: Some(&image),
            accept: JSON,
            limit,
        })
        .map_err(|message| connection_fault(arguments.address, &message))?;
        match response.status {
            201 => {
                let run = follow::created(response, &base)?;
                // Set once: the command creates one run.
                let _ = printer.shared.run.set(run.cancel_url());
                if let Some(source) = (services.input)(&printer.shared) {
                    (services.forward_input)(InputForwarder {
                        url: run.input_url(),
                        run_url: run.run_url(),
                        token: token.clone(),
                        shared: Arc::clone(&printer.shared),
                        source,
                    });
                }
                let outcome = follow::follow(&run, &token, limit, services, printer);
                if outcome.is_err() {
                    cancel_after_failure(&run.cancel_url(), &token, services, printer);
                }
                return outcome;
            }
            404 => return Err(creation_fault(response)),
            // 503 is the full queue of the server, or a stop or a failure of the server. A proxy
            // in front of the server can answer 429. A full queue, a 503 without a problem type
            // (a proxy, or the old interface) and 429 mean "send again later". A server that
            // stops or fails does not get better with the same image: the command fails at once.
            503 | 429 => {
                let status = response.status;
                let wait = retry_wait(response.retry_after.as_deref());
                let location = response.location.clone();
                let problem = Problem::read(response.body);
                let later = status == 429
                    || problem.slug.is_none()
                    || problem.slug.as_deref() == Some("queue-full");
                // Without --queue-wait the command never sends again, even after a wait of 0.
                if !later || queue_wait.is_zero() || waited.saturating_add(wait) > queue_wait {
                    return Err(fault_of(status, location, &problem));
                }
                printer.note(&format!(
                    "{} (HTTP {status}): sending again in {} seconds, after {} of {} seconds of --queue-wait",
                    if status == 429 {
                        "the server asks for fewer requests"
                    } else {
                        "the queue of the server is full"
                    },
                    wait.as_secs(),
                    waited.as_secs(),
                    queue_wait.as_secs()
                ));
                (services.sleep)(wait);
                waited = waited.saturating_add(wait);
            }
            _ => return Err(http_fault(response)),
        }
    }
    Err(Fault::device(format!(
        "the queue of the server stayed full for {MAXIMUM_ATTEMPTS} tries"
    )))
}

/// Runs `execute` and prints its failure. Returns the exit code.
fn run(
    arguments: &RemoteArguments<'_>,
    services: &mut Services<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let mode = match (arguments.json, arguments.list_targets) {
        (false, _) => Mode::Human,
        (true, true) => Mode::Json,
        (true, false) => Mode::JsonLines,
    };
    let mut printer = Printer::new(mode, out, err);
    let outcome = execute(arguments, services, &mut printer);
    // Nothing more is the result of the run: a failure that the command reports now, or the code
    // that it returns, is final.
    printer.finish(match &outcome {
        Ok(code) => *code,
        Err(fault) => fault.code,
    });
    // A signal that arrived during the run: the handler ends the process with its own code, 6 or
    // the code of the result that the output already says. The command must not return first, or
    // its code (137 for a run that the cancel killed) would win. The handler ends within
    // `SIGNAL_LIMIT`, so the wait is bounded.
    if printer.shared.interrupting() {
        (services.sleep)(SIGNAL_LIMIT.saturating_mul(2));
    }
    match outcome {
        Ok(code) => code,
        Err(fault) => {
            printer.report(&fault);
            fault.code
        }
    }
}

/// The note for a cancel that the server did not confirm.
const CANCEL_FAILED_NOTE: &str =
    "the server did not confirm the cancel: the run ends at its time limit on the server";

/// Asks the server to cancel the run at `address`, after the command failed to follow the output
/// of the run: the run is not over, and without the cancel it goes on until its time limit and
/// holds the board. The command sends the cancel once, with the limit `CANCEL_LIMIT`.
///
/// Nothing is sent when the run is over (`ended`), or when the handler of a signal has started: it
/// sends the cancel. The answers `202` (the server took it), `409` (the run is over) and `404`
/// (the server has no such run) are done. Any other answer, and a failure of the connection, give
/// the note `CANCEL_FAILED_NOTE`, as the handler of a signal does. The note goes to standard error
/// in every mode: it is about the server, not a line of the run.
fn cancel_after_failure(
    address: &str,
    token: &str,
    services: &mut Services<'_>,
    printer: &mut Printer<'_>,
) {
    if printer.shared.ended.load(Ordering::SeqCst) || printer.shared.interrupting() {
        return;
    }
    let sent = (services.send)(&Request {
        method: Method::Post,
        url: address,
        token,
        body: None,
        accept: JSON,
        limit: CANCEL_LIMIT,
    });
    if !matches!(sent, Ok(response) if matches!(response.status, 202 | 404 | 409)) {
        printer.note(CANCEL_FAILED_NOTE);
    }
}

/// Asks the server to cancel the run at `address`. The server took it when it answers `202`, the
/// run is over already when it answers `409`, and the server no longer has the run when it
/// answers `404`: all three are a success.
fn cancel_run(address: &str, token: &str) -> bool {
    let sent = client::send(&Request {
        method: Method::Post,
        url: address,
        token,
        body: None,
        accept: JSON,
        limit: CANCEL_LIMIT,
    });
    matches!(sent, Ok(response) if matches!(response.status, 202 | 404 | 409))
}

/// What the command does when a signal arrives: SIGINT (Ctrl-C), SIGTERM or SIGHUP.
///
/// A run on the server blocks the command in a read of the connection, a sleep or the upload of
/// the image, so the handler ends the command itself. It tells the result as the local run does
/// and exits with the code of `EndConditions::quit`: 6 when an end condition is set, 0 when none
/// is. Before it takes the lock, it asks the server to cancel the run (`cancel`, with the address
/// in `Shared::run`, when the server has created the run). When the cancel fails, the run goes on
/// until its time limit on the server, and the handler says so on standard error. Without this
/// handler, the exit code is the one of the signal (130 for Ctrl-C), which looks
/// like a failure of the server or of the device.
///
/// The result must be the last thing on the output, and the only one. So the handler takes the
/// lock of the printer and keeps it until the process ends:
/// - when the command has finished (`finished`), the handler returns and the command ends with
///   its own code, which is the one of the server;
/// - when the run has reported its result but `server-result` has not come (`result`), the
///   handler prints nothing and exits with the code of that result;
/// - when a device line is open, the handler closes it first, as the local run does;
/// - then the handler writes the result, sets `finished` and calls `exit`.
///
/// The handler is bounded in time. A reader of standard output that stops (`| less`, a stalled
/// log reader) fills the pipe, and the main thread blocks inside a write while it holds the lock.
/// The handler would wait for the lock for ever, and the signal would do nothing. So a watchdog
/// thread starts with the handler. When the handler has not ended the command after `limit`,
/// whatever blocks (the lock, or a write of the handler), the watchdog calls `exit` and writes
/// nothing: a write would block on the same pipe. Its code is the one that the handler decided
/// on, else the one that the command set last, else the code of the ending.
///
/// `exit` does not return in the command. It is a parameter so that a test can watch the call,
/// and it is called at most once. `cancel` takes the address of the cancel and returns whether
/// the server took it: a test gives a function without a socket. The watchdog does not wait for
/// it: a request that takes longer than `limit` does not keep the command alive.
// The parameters are the writers, the functions that the tests replace and the limit. A struct
// for them would only rename the list.
#[allow(clippy::too_many_arguments)]
fn interrupted(
    shared: &Shared,
    interrupt: &Interrupt,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
    exit: &(dyn Fn(u8) + Sync),
    cancel: &(dyn Fn(&str) -> bool + Sync),
    limit: Duration,
) {
    let code = interrupt.ending.exit_code();
    // The endings of the lines depend on the terminal. Read them before the lock is taken.
    let (output_ending, error_ending) = (shared.output_ending(), shared.error_ending());
    let exited = &AtomicBool::new(false);
    let leave = |code: u8| {
        if !exited.swap(true, Ordering::SeqCst) {
            exit(code);
        }
    };
    // The code that the handler decided on, under the lock, before its first write. From then on
    // the output that it writes says this code, whatever the command sets in `shared.code` while
    // the handler waits for a blocked write: the watchdog uses `decided` first.
    let decided = AtomicU16::new(NO_CODE);
    let decided = &decided;
    let (ended, watching) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        // `Scope::spawn` panics when the system cannot start a thread, and the panic would end the
        // thread of the handler. Without a watchdog, the handler still works when no write blocks.
        // The lock is not free for the watchdog, so it reads two atomics. It uses the code that the
        // handler decided on, else the code that the command set last, else the ending.
        let _ = std::thread::Builder::new().spawn_scoped(scope, move || {
            if matches!(watching.recv_timeout(limit), Err(RecvTimeoutError::Timeout)) {
                // The watchdog claims the exit before it reads `decided`. The handler stores
                // `decided` before it reads `exited`. Both are `SeqCst`, so either the watchdog sees
                // the decision, or the handler sees the claim and writes nothing.
                if !exited.swap(true, Ordering::SeqCst) {
                    let decided = u8::try_from(decided.load(Ordering::SeqCst)).ok();
                    exit(decided.or_else(|| shared.code()).unwrap_or(code));
                }
            }
        });
        // The watchdog ends when this closure ends and drops the sender.
        let _ended = ended;
        // From here on, the handler decides how the command ends.
        shared.interrupting.store(true, Ordering::SeqCst);
        // The cancel goes before the lock: a main thread that is blocked in a write holds the
        // lock, and the server must still stop the run. It does not go when the command has
        // finished: the run is over.
        if !shared.ended.load(Ordering::SeqCst)
            && let Some(address) = shared.run.get()
            && !cancel(address)
        {
            let _ = write!(err, "{CANCEL_FAILED_NOTE}{error_ending}");
        }
        let mut shared = locked(shared);
        // The watchdog may have ended the command while this thread waited for the lock.
        if shared.finished || exited.load(Ordering::SeqCst) {
            return;
        }
        // The result of the run is printed. One result, always last: the command prints nothing
        // more and ends with the code of that result.
        if let Some(result) = shared.result {
            decided.store(u16::from(result), Ordering::SeqCst);
            shared.finished = true;
            leave(result);
            return;
        }
        // The handler writes `interrupted` next, or nothing. The code is decided now.
        decided.store(u16::from(code), Ordering::SeqCst);
        // The watchdog claimed the exit before it could see the decision: it exits with the code
        // that the command set, so the handler writes nothing that would contradict it.
        if exited.load(Ordering::SeqCst) {
            return;
        }
        if interrupt.announce {
            if json {
                let record = json_line(SystemTime::now(), &Record::Ended(&interrupt.ending));
                // The record ends with a line feed. A raw terminal needs the carriage return.
                let record = record.trim_end_matches('\n');
                let _ = out.write_all(record.as_bytes());
                let _ = out.write_all(output_ending.as_bytes());
                let _ = out.flush();
            } else {
                if !shared.at_line_start {
                    let _ = out.write_all(output_ending.as_bytes());
                    let _ = out.flush();
                    shared.at_line_start = true;
                }
                let _ = write!(err, "{}{error_ending}", plain(&interrupt.note));
            }
        }
        shared.finished = true;
        // The lock stays held while the process ends.
        leave(code);
    });
}

/// The source of the standard input of the run.
///
/// - Without `raw`: the lines of standard input.
/// - With `raw` and a pipe or a file: the bytes of standard input, as they come.
/// - With `raw` and a terminal: the keys. The terminal goes in raw mode here, and the command
///   restores it at its end (`terminal::Restore`) and in the handler of a signal. Raw mode starts
///   when the run exists, so that Ctrl-C is a signal during the upload and the wait for a place
///   in the queue, as in any command.
///
/// When raw mode cannot start, a note says so, no input is forwarded and the run goes on.
fn standard_input(
    raw: bool,
    shared: &Arc<Shared>,
    quit: Option<terminal::Quit>,
) -> Option<Box<dyn ByteSource>> {
    if !raw {
        return Some(Box::new(Lines::new(BufReader::new(io::stdin()))));
    }
    if !io::stdin().is_terminal() {
        return Some(Box::new(Bytes::new(io::stdin())));
    }
    match terminal::start(shared, quit) {
        Ok(keys) => Some(Box::new(keys)),
        Err(message) => {
            shared.late_note(
                &format!("{message}: the run goes on without input"),
                &mut io::stderr(),
            );
            None
        }
    }
}

/// `nanoflash run --remote`: runs the image on the server, or lists its targets. Prints on
/// standard output and standard error, and returns the exit code.
pub fn command(arguments: &RemoteArguments<'_>) -> ExitCode {
    let mut send = client::send;
    let mut sleep = std::thread::sleep;
    let json = arguments.json;
    let raw = arguments.raw;
    // A raw terminal goes back to its mode on every way out of this function, a panic included.
    // `terminal::restore` does nothing while the terminal is not in raw mode.
    let _restore = (raw && io::stdin().is_terminal()).then_some(terminal::Restore);
    // The handler of a signal, for the Ctrl-C key of a raw terminal: it is not a signal there.
    let quit: Arc<OnceLock<terminal::Quit>> = Arc::new(OnceLock::new());
    // The handler of a signal sends the cancel with this token.
    let cancel_token = bearer_token(std::env::var(TOKEN_VARIABLE).ok().as_deref()).ok();
    let mut forward_input = |forwarder: InputForwarder| {
        let shared = Arc::clone(&forwarder.shared);
        // A thread that cannot start leaves the input unforwarded. The run goes on.
        let _ = std::thread::Builder::new()
            .name("standard-input".to_string())
            .spawn(move || {
                // One client for the whole input: each line then reuses the connection, and
                // pays no new handshake.
                let client = client::Client::new(&forwarder.url);
                forwarder.forward(
                    &mut |request| client.send(request),
                    &mut std::thread::sleep,
                    &mut |text| shared.late_note(text, &mut io::stderr()),
                );
            });
    };
    let mut install = |interrupt: Interrupt, shared: Arc<Shared>| {
        // A second call of `set_handler` in one process fails: the first handler stays.
        let token = cancel_token.clone();
        let handler: terminal::Quit = Arc::new(move || {
            interrupted(
                &shared,
                &interrupt,
                json,
                &mut io::stdout(),
                &mut io::stderr(),
                // The process ends here without a drop: the terminal goes back first.
                &|code| {
                    terminal::restore();
                    std::process::exit(i32::from(code))
                },
                &|address| {
                    token
                        .as_deref()
                        .is_some_and(|token| cancel_run(address, token))
                },
                SIGNAL_LIMIT,
            );
        });
        let _ = quit.set(Arc::clone(&handler));
        let _ = ctrlc::set_handler(move || handler());
    };
    let mut input = |shared: &Arc<Shared>| standard_input(raw, shared, quit.get().cloned());
    let mut services = Services {
        available: client::AVAILABLE,
        token: std::env::var(TOKEN_VARIABLE).ok(),
        send: &mut send,
        sleep: &mut sleep,
        install: &mut install,
        input: &mut input,
        forward_input: &mut forward_input,
    };
    // No lock for the whole run: the handler of a signal writes to the same streams from
    // another thread, and a lock that the blocked main thread holds would stop it.
    let mut out = io::stdout();
    let mut err = io::stderr();
    ExitCode::from(run(arguments, &mut services, &mut out, &mut err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::end::{Ending, Found};
    use nanoflash::backend::ChipInformation;
    use nanoflash::flash::{FlashReport, WrittenImage};
    use nanoflash::manifest::Protocol;
    use std::fs;

    /// A response with a body that the test gives.
    fn response(status: u16, body: &str) -> Response {
        Response {
            status,
            retry_after: None,
            location: None,
            body: Box::new(io::Cursor::new(body.as_bytes().to_vec())),
        }
    }

    /// The answer of the creation of a run: 201 and the run, in the state `queued`.
    fn created(identifier: &str) -> Response {
        response(
            201,
            &json!({"identifier": identifier, "target": "board-1", "state": "queued"}).to_string(),
        )
    }

    /// The responses of a run that streams `stream`: its creation, then its output.
    fn run_responses(stream: &str) -> Vec<Result<Response, String>> {
        vec![Ok(created("r1")), Ok(response(200, stream))]
    }

    /// `super::stream` for a test that reads a whole stream: a cut is a failure of the device.
    fn stream(reader: impl BufRead, printer: &mut Printer<'_>) -> Result<u8, Fault> {
        let mut received = 0;
        match super::stream(reader, printer, &mut received)? {
            Streamed::Result(code) => Ok(code),
            Streamed::Cut { reason, .. } => Err(Fault::device(reason)),
        }
    }

    /// What a test run printed.
    #[derive(Default)]
    struct Printed {
        out: Vec<u8>,
        err: Vec<u8>,
    }

    impl Printed {
        fn out(&self) -> String {
            String::from_utf8_lossy(&self.out).into_owned()
        }

        fn err(&self) -> String {
            String::from_utf8_lossy(&self.err).into_owned()
        }
    }

    fn arguments<'a>(address: &'a str, image: Option<&'a Path>) -> RemoteArguments<'a> {
        RemoteArguments {
            address,
            target: Some("board-1"),
            list_targets: false,
            image,
            end: EndArguments::default(),
            queue_wait: None,
            raw: false,
            json: false,
        }
    }

    /// A scratch directory under `target`, removed when dropped.
    fn scratch() -> tempfile::TempDir {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch");
        fs::create_dir_all(&parent).expect("the scratch directory can be created");
        tempfile::tempdir_in(parent).expect("a scratch directory can be created")
    }

    /// What a request of a test run was.
    #[derive(Debug, PartialEq)]
    struct Sent {
        method: Method,
        url: String,
        token: String,
        body: Option<Vec<u8>>,
        accept: &'static str,
        limit: Duration,
    }

    /// Runs `arguments` with the responses in `script`, one for each request. Returns the exit
    /// code, what was printed, what was sent and what the command waited for.
    fn run_with(
        arguments: &RemoteArguments<'_>,
        token: Option<&str>,
        script: Vec<Result<Response, String>>,
    ) -> (u8, Printed, Vec<Sent>, Vec<Duration>) {
        let (code, printed, sent, waits, _, _) = run_with_interrupts(arguments, token, script);
        (code, printed, sent, waits)
    }

    /// What `run_with_interrupts` returns: the exit code, what was printed, what was sent, what the
    /// command waited for, each handler that it installed with the number of requests that it
    /// had sent by then, and the address and the token of each forwarder of the input that it
    /// started.
    type Run = (
        u8,
        Printed,
        Vec<Sent>,
        Vec<Duration>,
        Vec<(Interrupt, usize)>,
        Vec<(String, String)>,
    );

    /// As `run_with`, and the handlers of a signal that the command installed, with the number
    /// of requests that it had sent when it installed each one.
    fn run_with_interrupts(
        arguments: &RemoteArguments<'_>,
        token: Option<&str>,
        script: Vec<Result<Response, String>>,
    ) -> Run {
        let mut script = script.into_iter();
        let mut sent = Vec::new();
        let mut waits = Vec::new();
        let count = std::cell::Cell::new(0_usize);
        let mut installed = Vec::new();
        let mut forwarded = Vec::new();
        let mut send = |request: &Request<'_>| {
            count.set(count.get() + 1);
            sent.push(Sent {
                method: request.method,
                url: request.url.to_string(),
                token: request.token.to_string(),
                body: request.body.map(<[u8]>::to_vec),
                accept: request.accept,
                limit: request.limit,
            });
            script
                .next()
                .unwrap_or_else(|| Err("the script has no more responses".to_string()))
        };
        let mut sleep = |duration: Duration| waits.push(duration);
        let mut install = |interrupt: Interrupt, _: Arc<Shared>| {
            installed.push((interrupt, count.get()));
        };
        let mut forward_input = |forwarder: InputForwarder| {
            forwarded.push((forwarder.url, forwarder.token));
        };
        let mut services = Services {
            available: true,
            token: token.map(String::from),
            send: &mut send,
            sleep: &mut sleep,
            install: &mut install,
            input: &mut |_| Some(Box::new(Lines::new(io::empty()))),
            forward_input: &mut forward_input,
        };
        let mut printed = Printed::default();
        let code = run(arguments, &mut services, &mut printed.out, &mut printed.err);
        drop(services);
        (code, printed, sent, waits, installed, forwarded)
    }

    fn lines(records: &[&str]) -> String {
        records.iter().map(|record| format!("{record}\n")).collect()
    }

    const RESULT_0: &str =
        r#"{"record":"server-result","exit-code":0,"timed-out-by-server":false}"#;

    #[test]
    fn text_is_percent_encoded() {
        assert_eq!(percent_encode("abc-._~XYZ019"), "abc-._~XYZ019");
        assert_eq!(percent_encode("a b&c=d/e?f#g"), "a%20b%26c%3Dd%2Fe%3Ff%23g");
        assert_eq!(percent_encode("é+%"), "%C3%A9%2B%25");
        assert_eq!(percent_encode(""), "");
        assert_eq!(
            percent_encode("日本 \u{1F600}"),
            "%E6%97%A5%E6%9C%AC%20%F0%9F%98%80"
        );
        assert_eq!(percent_encode("\u{0}\u{7f}\n"), "%00%7F%0A");
    }

    #[test]
    fn a_duration_is_written_as_seconds_or_milliseconds() {
        assert_eq!(duration_text(Duration::from_secs(30)), "30s");
        assert_eq!(duration_text(Duration::from_secs(120)), "120s");
        assert_eq!(duration_text(Duration::from_millis(1500)), "1500ms");
    }

    #[test]
    fn the_end_conditions_are_checked_as_the_local_run_checks_them() {
        let empty = [String::new()];
        let end = |until, fail_on, timeout| EndArguments {
            until,
            fail_on,
            timeout,
        };
        for (arguments, words) in [
            (end(Some(""), &[], None), "--until needs a text"),
            (end(None, &empty, None), "--fail-on needs a text"),
            (
                end(None, &[], Some("1.5s")),
                "--timeout: \"1.5s\" is not an integer",
            ),
            (end(None, &[], Some("0s")), "--timeout: \"0s\" is zero"),
            (end(None, &[], Some("8d")), "--timeout"),
        ] {
            let fault = end_fault(EndConditions::from_arguments(arguments).unwrap_err());
            assert_eq!(fault.code, 1);
            assert!(fault.message.contains(words), "{}", fault.message);
        }
    }

    #[test]
    fn an_address_is_http_or_https_with_a_host() {
        assert_eq!(
            base_address("https://tests.example.com/").unwrap(),
            "https://tests.example.com"
        );
        assert_eq!(
            base_address(" HTTP://127.0.0.1:8080/lab// ").unwrap(),
            "HTTP://127.0.0.1:8080/lab"
        );
        for bad in [
            "",
            "tests.example.com",
            "ftp://tests.example.com",
            "https://",
            "http:///",
            "https://host/?a=b",
            "https://host/#top",
        ] {
            let fault = base_address(bad).unwrap_err();
            assert_eq!(fault.code, 1, "{bad:?}");
            assert!(fault.message.contains("http://"), "{bad:?}");
        }
    }

    #[test]
    fn a_token_is_trimmed_and_never_repeated_in_a_message() {
        assert_eq!(bearer_token(Some(" abc.DEF-123\n")).unwrap(), "abc.DEF-123");
        for missing in [None, Some(""), Some("  \n")] {
            let fault = bearer_token(missing).unwrap_err();
            assert_eq!(fault.code, 1);
            assert!(fault.message.contains(TOKEN_VARIABLE), "{}", fault.message);
        }
        let fault = bearer_token(Some("secret value")).unwrap_err();
        assert!(!fault.message.contains("secret"), "{}", fault.message);
        assert!(bearer_token(Some("secret\u{e9}")).is_err());
    }

    #[test]
    fn the_end_conditions_are_the_query() {
        let none = EndConditions::from_arguments(EndArguments::default()).unwrap();
        assert_eq!(
            creation_url("https://x/lab", &none, "board-1", false),
            "https://x/lab/targets/board-1/runs"
        );
        let fail_on = ["panicked at".to_string(), "FAIL & more".to_string()];
        let all = EndConditions::from_arguments(EndArguments {
            until: Some("all tests passed"),
            fail_on: &fail_on,
            timeout: Some("2 m"),
        })
        .unwrap();
        assert_eq!(
            creation_url("https://x", &all, "my board/\u{e9}", false),
            "https://x/targets/my%20board%2F%C3%A9/runs?until=all%20tests%20passed&fail-on=panicked%20at&fail-on=FAIL%20%26%20more&timeout=120s"
        );
    }

    #[test]
    fn raw_adds_one_parameter_and_without_it_nothing_is_added() {
        let none = EndConditions::from_arguments(EndArguments::default()).unwrap();
        assert_eq!(
            creation_url("https://x/lab", &none, "board-1", true),
            "https://x/lab/targets/board-1/runs?raw=true"
        );
        let all = EndConditions::from_arguments(EndArguments {
            until: Some("ok"),
            fail_on: &[],
            timeout: Some("30s"),
        })
        .unwrap();
        let with = creation_url("https://x", &all, "b", true);
        assert_eq!(
            with,
            "https://x/targets/b/runs?until=ok&timeout=30s&raw=true"
        );
        // An older server refuses an unknown parameter: nothing new without `--raw`.
        let without = creation_url("https://x", &all, "b", false);
        assert_eq!(without, "https://x/targets/b/runs?until=ok&timeout=30s");
        assert!(!without.contains("raw"));
    }

    #[test]
    fn the_request_of_a_raw_run_has_raw_true() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"\x01").unwrap();
        for (raw, query) in [(true, "?raw=true"), (false, "")] {
            let arguments = RemoteArguments {
                raw,
                ..arguments("https://lab.example", Some(&image))
            };
            let (_, _, sent, _) =
                run_with(&arguments, Some("tok"), run_responses(&lines(&[RESULT_0])));
            assert_eq!(
                sent[0].url,
                format!("https://lab.example/targets/board-1/runs{query}")
            );
        }
    }

    #[test]
    fn retry_after_is_a_number_of_seconds() {
        assert_eq!(retry_wait(Some("7")), Duration::from_secs(7));
        // At least one second: a wait of 0 would send the image again at once.
        assert_eq!(retry_wait(Some(" 0 ")), MINIMUM_RETRY_WAIT);
        assert_eq!(retry_wait(None), DEFAULT_RETRY_WAIT);
        assert_eq!(
            retry_wait(Some("Wed, 21 Oct 2026 07:28:00 GMT")),
            DEFAULT_RETRY_WAIT
        );
    }

    #[test]
    fn an_error_body_gives_its_message() {
        /// The detail and whether the body has a `type`.
        fn read(body: &[u8]) -> (String, bool) {
            let problem = Problem::read(body);
            (problem.detail, problem.typed)
        }
        // The member `error` of the old interface, without `type`.
        assert_eq!(
            read(br#"{"error":"unknown target \"x\""}"#),
            ("unknown target \"x\"".to_string(), false)
        );
        // A problem detail: `detail` first, and the body has a `type`.
        assert_eq!(
            read(br#"{"type":"https://x/#a","detail":"the detail","error":"the error"}"#),
            ("the detail".to_string(), true)
        );
        assert_eq!(
            read(br#"{"type":"https://x/#a","error":"the error"}"#),
            ("the error".to_string(), true)
        );
        assert_eq!(read(b"Bad Gateway\n"), ("Bad Gateway".to_string(), false));
        assert_eq!(
            read(br#"{"message":"other"}"#),
            (r#"{"message":"other"}"#.to_string(), false)
        );
        assert_eq!(read(b""), ("the server gave no message".to_string(), false));
        let long = "x".repeat(1000);
        assert_eq!(read(long.as_bytes()).0.chars().count(), MAXIMUM_DETAIL);
    }

    #[test]
    fn the_slug_is_the_end_of_the_problem_type() {
        let slug = |body: &[u8]| Problem::read(body).slug;
        assert_eq!(
            slug(br#"{"type":"https://x/api.html#queue-full","detail":"d"}"#).as_deref(),
            Some("queue-full")
        );
        // A type without a `#` has no slug, and it is still a typed body.
        assert_eq!(slug(br#"{"type":"https://x/api.html"}"#), None);
        assert!(Problem::read(&br#"{"type":"https://x/api.html"}"#[..]).typed);
        assert_eq!(slug(br#"{"error":"old"}"#), None);
        assert_eq!(slug(b"not json"), None);
    }

    #[test]
    fn a_status_gives_a_message_with_the_status_and_the_server_text() {
        let fault = |status: u16| http_fault(response(status, r#"{"error":"the text"}"#));
        for (status, code, words) in [
            (400, 1, "refused the parameters"),
            (401, 1, "refused the token"),
            (403, 1, "refused the token"),
            (404, 1, "no such target"),
            (413, 1, "too large"),
            (503, 2, "queue of the server is full"),
            (429, 2, "asks for fewer requests"),
            (500, 2, "the server failed"),
            (418, 1, "refused the request"),
            (408, 2, "gave up waiting"),
            (200, 2, "success status that the command does not expect"),
            (201, 2, "success status that the command does not expect"),
            (204, 2, "success status that the command does not expect"),
        ] {
            let fault = fault(status);
            assert_eq!(fault.code, code, "{status}");
            assert!(fault.message.contains(words), "{status}: {}", fault.message);
            assert!(
                fault
                    .message
                    .contains(&format!("(HTTP {status}): the text")),
                "{status}: {}",
                fault.message
            );
            assert_eq!(fault.status, Some(status));
        }
        let moved = http_fault(Response {
            location: Some("https://other/".to_string()),
            ..response(308, "")
        });
        assert!(
            moved.message.contains("https://other/"),
            "{}",
            moved.message
        );
        assert_eq!(moved.code, 1);
    }

    #[test]
    fn a_gone_server_message_reaches_the_user() {
        // The old endpoint of a new server answers 410. The body is a problem detail whose
        // member `error` repeats `detail`, so that the released client prints the message.
        let body = r#"{"type":"https://alixanneraud.github.io/nanoflash/reference/test-server-api.html#client-too-old","title":"This client is too old for the server","status":410,"detail":"this server has a new interface: update nanoflash to use it","error":"this server has a new interface: update nanoflash to use it"}"#;
        let fault = http_fault(response(410, body));
        assert_eq!(fault.code, 1);
        assert_eq!(fault.status, Some(410));
        assert_eq!(
            fault.message,
            "the server refused the request (HTTP 410): this server has a new interface: update nanoflash to use it"
        );
    }

    #[test]
    fn faults_print_as_the_other_commands_print_failures() {
        let fault = http_fault(response(404, r#"{"error":"no such board"}"#));
        for (mode, out, err) in [
            (Mode::Human, false, true),
            (Mode::Json, true, false),
            (Mode::JsonLines, true, false),
        ] {
            let mut printed = Printed::default();
            Printer::new(mode, &mut printed.out, &mut printed.err).report(&fault);
            assert_eq!(!printed.out.is_empty(), out, "{mode:?}");
            assert_eq!(!printed.err.is_empty(), err, "{mode:?}");
        }
        let mut printed = Printed::default();
        Printer::new(Mode::Human, &mut printed.out, &mut printed.err).report(&fault);
        assert!(
            printed
                .err()
                .starts_with("error: the server has no such target")
        );
        assert!(printed.err().ends_with("(HTTP 404): no such board\n"));

        let mut printed = Printed::default();
        Printer::new(Mode::Json, &mut printed.out, &mut printed.err).report(&fault);
        let document: Value = serde_json::from_str(&printed.out()).unwrap();
        assert_eq!(document["ok"], false);
        assert_eq!(document["errors"][0]["kind"], "remote");
        assert_eq!(document["errors"][0]["class"], "input");
        assert_eq!(document["errors"][0]["status"], 404);

        let mut printed = Printed::default();
        Printer::new(Mode::JsonLines, &mut printed.out, &mut printed.err).report(&fault);
        let record: Value = serde_json::from_str(printed.out().trim_end()).unwrap();
        assert_eq!(record["event"], "error");
        assert_eq!(record["errors"][0]["message"], fault.message);
        assert!(record["timestamp"].is_string());

        let mut printed = Printed::default();
        Printer::new(Mode::Human, &mut printed.out, &mut printed.err).report(&Fault::closed());
        assert!(printed.out.is_empty() && printed.err.is_empty());
    }

    fn report() -> FlashReport {
        FlashReport {
            board: "arduino-nano-33-ble".to_string(),
            chip: ChipInformation {
                protocol: Protocol::Samba,
                chip: "nrf52840".to_string(),
                flash_size: Some(1024 * 1024),
                secure_download_mode: false,
                usb: None,
                writable_from: None,
                writable_to: None,
                erases_to_end: false,
            },
            images: vec![WrittenImage {
                label: "application".to_string(),
                offset: 0x10000,
                size: 4096,
            }],
            verified: true,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn records_print_as_the_local_run_prints_them() {
        let time = SystemTime::UNIX_EPOCH;
        let frame = DefmtFrame {
            level: Some("info".to_string()),
            message: "temperature 21".to_string(),
            device_timestamp: Some("0.001".to_string()),
            file: Some("src/main.rs".to_string()),
            line: Some(12),
            module: Some("app".to_string()),
        };
        let report = report();
        let incomplete = crate::monitor::lines::Line {
            text: "boot".to_string(),
            complete: false,
        };
        let complete = |text: &str| crate::monitor::lines::Line {
            text: text.to_string(),
            complete: true,
        };
        let records = [
            json_line(time, &Record::Connected("/dev/ttyACM0")),
            json_line(time, &Record::Flashed(&report)),
            json_line(time, &Record::Line(&incomplete)),
            // A frame starts on its own line, after the open line.
            json_line(time, &Record::Defmt(&frame)),
            json_line(time, &Record::Line(&complete("hello"))),
            json_line(time, &Record::MalformedDefmt),
            json_line(time, &Record::Disconnected),
            json_line(time, &Record::Error(&[json!({"message": "boom"})])),
            // The line that decided is not a line of the device.
            json_line(
                time,
                &Record::Ended(&Ending::Failed(Found {
                    text: "panicked".to_string(),
                    line: "thread main panicked".to_string(),
                })),
            ),
            json_line(time, &Record::Ended(&Ending::TimedOut)),
            json_line(time, &Record::Ended(&Ending::Interrupted)),
            json_line(time, &Record::Ended(&Ending::Stopped)),
            r#"{"event":"result","result":"failed"}"#.to_string() + "\n",
            json_line(time, &Record::Ended(&Ending::Passed(None))),
            json_line(
                time,
                &Record::Ended(&Ending::Passed(Some(Found {
                    text: "done".to_string(),
                    line: "all done".to_string(),
                }))),
            ),
            r#"{"event":"result","result":"unheard-of"}"#.to_string() + "\n",
            r#"{"record":"server-log","text":"cargo: warning\n"}"#.to_string() + "\n",
            r#"{"record":"unknown-future-record","x":1}"#.to_string() + "\n",
        ]
        .concat();
        let stream_text = format!("{records}{RESULT_0}\n");
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
        // The note of a result comes from the end conditions, as on a local run.
        printer.end = EndConditions::from_arguments(EndArguments {
            until: Some("done"),
            fail_on: &[],
            timeout: Some("30s"),
        })
        .unwrap();
        let code = stream(stream_text.as_bytes(), &mut printer).unwrap();
        assert_eq!(code, 0);
        assert_eq!(
            printed.out(),
            "flashed arduino-nano-33-ble (nrf52840, 1 MiB)\n  0x10000  application  4 KiB\nverified\nboot\n0.001 [INFO ] temperature 21 (src/main.rs:12)\nhello\n[MALFORMED defmt frame]\n"
        );
        assert_eq!(
            printed.err(),
            "connected to /dev/ttyACM0\nthe device left\nerror: boom\nresult: failed, found \"panicked\"\nresult: timed-out, did not find \"done\" within 30 s\nresult: interrupted, the run was not complete\nresult: stopped\nresult: failed\nresult: passed, the time limit of 30 s passed\nresult: passed, found \"done\"\nresult: unheard-of\ncargo: warning\n"
        );
    }

    #[test]
    fn warnings_of_the_flash_go_to_standard_error() {
        let record = json!({
            "event": "flashed",
            "report": {
                "board": "b",
                "chip": {"chip": "c", "flash_size": null, "secure_download_mode": true},
                "images": [],
                "verified": false,
                "warnings": [{"kind": "x", "message": "the chip is in secure download mode"}]
            }
        });
        let mut printed = Printed::default();
        Printer::new(Mode::Human, &mut printed.out, &mut printed.err)
            .show(&record)
            .unwrap();
        assert_eq!(
            printed.out(),
            "flashed b (c, unknown flash size)\nnot verified (secure download mode)\n"
        );
        assert_eq!(
            printed.err(),
            "warning: the chip is in secure download mode\n"
        );
    }

    #[test]
    fn the_exit_code_is_the_one_of_the_result() {
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
        let cases = [
            (r#"{"record":"server-result","exit-code":3}"#, 3),
            (r#"{"record":"server-result","exit-code":0}"#, 0),
            (r#"{"record":"server-result","exit-code":255}"#, 255),
            (r#"{"record":"server-result","exit-code":256}"#, 1),
            (r#"{"record":"server-result","exit-code":-1}"#, 1),
        ];
        for (record, code) in cases {
            let text = lines(&[r#"{"line":"x"}"#, record, r#"{"line":"after"}"#]);
            assert_eq!(
                stream(text.as_bytes(), &mut printer).unwrap(),
                code,
                "{record}"
            );
        }
        // Nothing after the result is read.
        assert_eq!(printed.out(), "x\n".repeat(5));
    }

    #[test]
    fn a_result_by_a_server_timeout_is_said_on_standard_error() {
        let text =
            lines(&[r#"{"record":"server-result","exit-code":4,"timed-out-by-server":true}"#]);
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
        assert_eq!(stream(text.as_bytes(), &mut printer).unwrap(), 4);
        assert_eq!(
            printed.err(),
            "the server stopped the run at its time limit\n"
        );
    }

    #[test]
    fn a_cut_output_is_said_on_standard_error_and_keeps_the_exit_code() {
        for (stopped_by, note) in [
            (
                "output-limit",
                "the output of the run passed the maximum-output-size of the server: the server stopped the run and cut its output\n",
            ),
            (
                "storage-failure",
                "the server could not write the output of the run: the server stopped the run and its output is not complete\n",
            ),
        ] {
            let record = format!(
                r#"{{"record":"server-result","exit-code":0,"stopped-by":"{stopped_by}","timed-out-by-server":false}}"#
            );
            let text = lines(&[&record]);
            let mut printed = Printed::default();
            let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
            assert_eq!(
                stream(text.as_bytes(), &mut printer).unwrap(),
                0,
                "{stopped_by}"
            );
            assert_eq!(printed.err(), note, "{stopped_by}");
        }
    }

    #[test]
    fn json_lines_pass_through_unchanged() {
        let record = r#"{"timestamp":"1970-01-01T00:00:00.000Z","line":"hi"}"#;
        let log = r#"{"record":"server-log","text":"warn"}"#;
        let result = r#"{"record":"server-result","exit-code":2,"timed-out-by-server":false}"#;
        // Carriage returns and empty lines are not passed; the order and the members are.
        let text = format!("{record}\r\n\n{log}\n{result}\n{{\"line\":\"after\"}}\n");
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::JsonLines, &mut printed.out, &mut printed.err);
        assert_eq!(stream(text.as_bytes(), &mut printer).unwrap(), 2);
        assert_eq!(printed.out(), format!("{record}\n{log}\n{result}\n"));
        assert_eq!(printed.err(), "");
    }

    #[test]
    fn a_stream_without_a_result_is_a_failure_of_the_device() {
        for mode in [Mode::Human, Mode::JsonLines] {
            let mut printed = Printed::default();
            let mut printer = Printer::new(mode, &mut printed.out, &mut printed.err);
            let text = lines(&[r#"{"line":"x"}"#]);
            let fault = stream(text.as_bytes(), &mut printer).unwrap_err();
            assert_eq!(fault.code, 2);
            assert!(fault.message.contains("before it sent its result"));
        }
    }

    #[test]
    fn a_last_line_without_its_line_ending_is_a_cut_and_is_not_counted() {
        for mode in [Mode::Human, Mode::JsonLines] {
            let mut printed = Printed::default();
            let mut printer = Printer::new(mode, &mut printed.out, &mut printed.err);
            let mut received = 0;
            let text = format!(
                "{}\n{{\"line\":\"b\"}}\n{{\"record\":\"server-res",
                "{\"line\":\"a\"}"
            );
            let streamed = super::stream(text.as_bytes(), &mut printer, &mut received).unwrap();
            let Streamed::Cut { reason, alive } = streamed else {
                panic!("{streamed:?}");
            };
            assert!(reason.contains("middle of a record"), "{reason}");
            assert!(alive);
            assert_eq!(received, 2, "{mode:?}");
        }
        // The line of the result without its line ending is not complete either.
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
        let mut received = 0;
        let text = r#"{"record":"server-result","exit-code":5}"#;
        let streamed = super::stream(text.as_bytes(), &mut printer, &mut received).unwrap();
        // No complete line came: the connection did not give a sign of life.
        assert!(
            matches!(streamed, Streamed::Cut { alive: false, .. }),
            "{streamed:?}"
        );
        assert_eq!(received, 0);
    }

    #[test]
    fn empty_lines_are_not_records_and_are_not_counted() {
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
        let mut received = 0;
        let text = format!("\n{}\n\r\n{}\n\n", r#"{"line":"a"}"#, RESULT_0);
        let streamed = super::stream(text.as_bytes(), &mut printer, &mut received).unwrap();
        assert!(matches!(streamed, Streamed::Result(0)), "{streamed:?}");
        assert_eq!(received, 2);
        assert_eq!(printed.out(), "a\n");
    }

    /// A reader that fails after its bytes.
    struct Cut(io::Cursor<Vec<u8>>);

    impl Read for Cut {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            match self.0.read(buffer)? {
                0 => Err(io::Error::new(ErrorKind::UnexpectedEof, "connection reset")),
                count => Ok(count),
            }
        }
    }

    #[test]
    fn a_connection_that_fails_in_the_stream_is_a_failure_of_the_device() {
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
        let cut = Cut(io::Cursor::new(b"{\"line\":\"x\"}\n".to_vec()));
        let fault = stream(BufReader::new(cut), &mut printer).unwrap_err();
        assert_eq!(fault.code, 2);
        assert!(
            fault.message.contains("connection reset"),
            "{}",
            fault.message
        );
        assert_eq!(printed.out(), "x\n");
    }

    #[test]
    fn a_line_that_is_not_json_or_a_result_without_a_code_is_a_failure() {
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
        let fault = stream(&b"<html>\n"[..], &mut printer).unwrap_err();
        assert_eq!(fault.code, 2);
        assert!(fault.message.contains("not JSON"));
        let text = lines(&[r#"{"record":"server-result"}"#]);
        let fault = stream(text.as_bytes(), &mut printer).unwrap_err();
        assert!(fault.message.contains("no exit-code"));
        // In JSON mode a line that is not JSON is not written: the next line that a consumer
        // reads from standard output is the error record. A line that is JSON is written, even
        // when the result in it has no code.
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::JsonLines, &mut printed.out, &mut printed.err);
        assert!(stream(&b"<html>\n"[..], &mut printer).is_err());
        let text = lines(&[r#"{"line":"a"}"#, "not json"]);
        assert!(stream(text.as_bytes(), &mut printer).is_err());
        assert_eq!(printed.out(), "{\"line\":\"a\"}\n");
    }

    #[test]
    fn a_record_that_is_too_long_is_a_failure() {
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
        let text = vec![b'x'; MAXIMUM_RECORD as usize + 10];
        let fault = stream(&text[..], &mut printer).unwrap_err();
        assert!(fault.message.contains("more than"), "{}", fault.message);
    }

    #[test]
    fn a_record_of_exactly_the_longest_size_is_accepted() {
        // A record of `size` bytes of content: {"line":"xxx"}.
        let record = |size: usize| {
            let padding = size - r#"{"line":""}"#.len();
            format!(r#"{{"line":"{}"}}"#, "x".repeat(padding))
        };
        let limit = MAXIMUM_RECORD as usize;
        for ending in ["\n", "\r\n"] {
            let accepted = format!("{}{ending}{RESULT_0}\n", record(limit));
            let mut printed = Printed::default();
            let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
            assert_eq!(stream(accepted.as_bytes(), &mut printer).unwrap(), 0);
            assert_eq!(printed.out.len(), limit - r#"{"line":""}"#.len() + 1);

            let refused = format!("{}{ending}{RESULT_0}\n", record(limit + 1));
            let mut printed = Printed::default();
            let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
            let fault = stream(refused.as_bytes(), &mut printer).unwrap_err();
            assert!(fault.message.contains("more than"), "{}", fault.message);
        }
    }

    #[test]
    fn a_closed_standard_output_ends_the_stream_quietly() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut err = Vec::new();
        let mut out = Closed;
        let mut printer = Printer::new(Mode::Human, &mut out, &mut err);
        let text = lines(&[r#"{"line":"x"}"#, RESULT_0]);
        let fault = stream(text.as_bytes(), &mut printer).unwrap_err();
        assert!(fault.silent);
        assert_eq!(fault.code, 1);
    }

    #[test]
    fn the_image_goes_to_the_server_with_the_token() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"\x01\x02\x03").unwrap();
        let fail_on = ["panic".to_string()];
        let arguments = RemoteArguments {
            end: EndArguments {
                until: Some("done"),
                fail_on: &fail_on,
                timeout: Some("30s"),
            },
            ..arguments("https://lab.example/", Some(&image))
        };
        let ok = lines(&[r#"{"line":"hello"}"#, RESULT_0]);
        let (code, printed, sent, waits) = run_with(&arguments, Some("tok-1"), run_responses(&ok));
        assert_eq!(code, 0);
        assert_eq!(printed.out(), "hello\n");
        assert!(waits.is_empty());
        let limit = Duration::from_secs(30) + RESPONSE_MARGIN;
        assert_eq!(
            sent,
            [
                Sent {
                    method: Method::Post,
                    url: "https://lab.example/targets/board-1/runs?until=done&fail-on=panic&timeout=30s"
                        .to_string(),
                    token: "tok-1".to_string(),
                    body: Some(vec![1, 2, 3]),
                    accept: JSON,
                    limit,
                },
                Sent {
                    method: Method::Get,
                    url: "https://lab.example/runs/r1/output?from=0&follow=true".to_string(),
                    token: "tok-1".to_string(),
                    body: None,
                    accept: NDJSON,
                    limit,
                },
            ]
        );
    }

    #[test]
    fn without_a_timeout_the_limit_is_the_default_one_plus_the_margin() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let (_, _, sent, _) = run_with(
            &arguments("http://127.0.0.1:1", Some(&image)),
            Some("t"),
            run_responses(&lines(&[RESULT_0])),
        );
        assert_eq!(sent[0].limit, DEFAULT_RUN_LIMIT + RESPONSE_MARGIN);
        assert_eq!(sent[1].limit, DEFAULT_RUN_LIMIT + RESPONSE_MARGIN);
    }

    #[test]
    fn a_missing_token_ends_the_command_before_any_request() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let (code, printed, sent, _) = run_with(
            &arguments("http://127.0.0.1:1", Some(&image)),
            None,
            Vec::new(),
        );
        assert_eq!(code, 1);
        assert!(sent.is_empty());
        assert!(printed.err().contains(TOKEN_VARIABLE), "{}", printed.err());
        assert_eq!(printed.out(), "");
    }

    #[test]
    fn what_is_missing_is_an_input_failure_before_any_request() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let missing = directory.path().join("missing.bin");
        let cases: Vec<(RemoteArguments<'_>, &str)> = vec![
            (
                RemoteArguments {
                    target: None,
                    ..arguments("http://h", Some(&image))
                },
                "--target",
            ),
            (arguments("http://h", None), "the image"),
            (arguments("http://h", Some(&missing)), "cannot read"),
            (
                RemoteArguments {
                    end: EndArguments {
                        timeout: Some("soon"),
                        ..EndArguments::default()
                    },
                    ..arguments("http://h", Some(&image))
                },
                "--timeout",
            ),
            (
                RemoteArguments {
                    queue_wait: Some("0s"),
                    ..arguments("http://h", Some(&image))
                },
                "--queue-wait",
            ),
            (arguments("ftp://h", Some(&image)), "http://"),
        ];
        let bad_names = ["..", ".", "a/b", "a b", "a?x=1", "é", "a\u{1b}[31m", "a%2e"];
        let bad_targets: Vec<RemoteArguments<'_>> = bad_names
            .iter()
            .map(|name| RemoteArguments {
                target: Some(name),
                ..arguments("http://h", Some(&image))
            })
            .collect();
        let cases = cases
            .iter()
            .map(|(arguments, words)| (arguments, *words))
            .chain(
                bad_targets
                    .iter()
                    .map(|arguments| (arguments, "is not the name of a target")),
            );
        for (arguments, words) in cases {
            let (code, printed, sent, _) = run_with(arguments, Some("t"), Vec::new());
            assert_eq!(code, 1, "{words}");
            assert!(sent.is_empty(), "{words}");
            assert!(printed.err().contains(words), "{words}: {}", printed.err());
        }
    }

    #[test]
    fn the_list_refuses_the_options_of_a_run() {
        let fail_on = ["panicked".to_string()];
        let list = || RemoteArguments {
            list_targets: true,
            target: None,
            ..arguments("https://lab.example", None)
        };
        let cases = [
            (
                RemoteArguments {
                    target: Some("board-1"),
                    ..list()
                },
                "--target",
            ),
            (
                RemoteArguments {
                    end: EndArguments {
                        until: Some("done"),
                        ..EndArguments::default()
                    },
                    ..list()
                },
                "--until",
            ),
            (
                RemoteArguments {
                    end: EndArguments {
                        fail_on: &fail_on,
                        ..EndArguments::default()
                    },
                    ..list()
                },
                "--fail-on",
            ),
            (
                RemoteArguments {
                    end: EndArguments {
                        timeout: Some("1m"),
                        ..EndArguments::default()
                    },
                    ..list()
                },
                "--timeout",
            ),
            (
                RemoteArguments {
                    queue_wait: Some("1m"),
                    ..list()
                },
                "--queue-wait",
            ),
            (
                RemoteArguments {
                    raw: true,
                    ..list()
                },
                "--raw",
            ),
        ];
        for (arguments, option) in &cases {
            let (code, printed, sent, _) = run_with(arguments, Some("t"), Vec::new());
            assert_eq!(code, 1, "{option}");
            assert!(sent.is_empty(), "{option}");
            assert!(
                printed
                    .err()
                    .contains(&format!("--list-targets cannot be used with {option}")),
                "{option}: {}",
                printed.err()
            );
        }
    }

    /// A stream that two writers share, so that a test sees what the printer and the handler of
    /// a signal write in one order.
    #[derive(Clone, Default)]
    struct Tape(Arc<Mutex<Vec<u8>>>);

    impl Tape {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    impl Write for Tape {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn interrupt(announce: bool) -> Interrupt {
        let end = EndConditions::from_arguments(EndArguments {
            until: announce.then_some("done"),
            fail_on: &[],
            timeout: None,
        })
        .unwrap();
        let ending = end.quit();
        Interrupt {
            note: end.describe(&ending),
            announce: end.is_set(),
            ending,
        }
    }

    /// Calls `interrupted` and returns the exit codes that it asked for.
    fn signal(
        shared: &Shared,
        interrupt: &Interrupt,
        json: bool,
        out: &Tape,
        err: &Tape,
    ) -> Vec<u8> {
        let exits = Mutex::new(Vec::new());
        interrupted(
            shared,
            interrupt,
            json,
            &mut out.clone(),
            &mut err.clone(),
            &|code| exits.lock().unwrap().push(code),
            &|_| true,
            Duration::from_secs(30),
        );
        exits.into_inner().unwrap()
    }

    /// Calls `interrupted` with a run at `.../runs/r1/cancel`, and a cancel that answers
    /// `confirmed`. Returns the exit codes, the addresses that the cancel got and the output.
    fn signal_with_a_run(confirmed: bool, run: bool) -> (Vec<u8>, Vec<String>, Tape, Tape) {
        let (out, err) = (Tape::default(), Tape::default());
        let shared = Shared::new();
        if run {
            shared
                .run
                .set("http://lab/runs/r1/cancel".to_string())
                .unwrap();
        }
        let (exits, cancels) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
        interrupted(
            &shared,
            &interrupt(true),
            false,
            &mut out.clone(),
            &mut err.clone(),
            &|code| exits.lock().unwrap().push(code),
            &|address| {
                cancels.lock().unwrap().push(address.to_string());
                confirmed
            },
            Duration::from_secs(30),
        );
        (
            exits.into_inner().unwrap(),
            cancels.into_inner().unwrap(),
            out,
            err,
        )
    }

    #[test]
    fn a_signal_sends_the_cancel() {
        let (exits, cancels, out, err) = signal_with_a_run(true, true);
        assert_eq!(exits, [6]);
        assert_eq!(cancels, ["http://lab/runs/r1/cancel"]);
        assert_eq!(out.text(), "");
        assert_eq!(
            err.text(),
            "result: interrupted, the run was not complete\n"
        );
    }

    #[test]
    fn a_note_of_another_thread_goes_through_the_lock_and_the_mode() {
        let note = "late \u{1b}[2J note";
        let shown = "late \u{FFFD}[2J note\n";
        // The text mode: the note is written, without control characters.
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let printer = Printer::new(Mode::Human, &mut out, &mut err);
        let mut late = Vec::new();
        printer.shared.late_note(note, &mut late);
        assert_eq!(String::from_utf8(late).unwrap(), shown);
        // After the result of the command: nothing.
        printer.finish(0);
        let mut late = Vec::new();
        printer.shared.late_note(note, &mut late);
        assert!(late.is_empty());

        // The JSON mode: nothing.
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let printer = Printer::new(Mode::JsonLines, &mut out, &mut err);
        let mut late = Vec::new();
        printer.shared.late_note(note, &mut late);
        assert!(late.is_empty());

        // While the handler of a signal decides: nothing.
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let printer = Printer::new(Mode::Human, &mut out, &mut err);
        printer.shared.interrupting.store(true, Ordering::SeqCst);
        let mut late = Vec::new();
        printer.shared.late_note(note, &mut late);
        assert!(late.is_empty());
    }

    #[test]
    fn a_record_after_the_signal_does_not_end_the_run() {
        // The handler has started and the cancel is on its way. The server stops the command and
        // sends the result of the run and its `server-result` (137, `stopped-by: cancel`) before
        // the handler takes the lock. The output holds one result: `interrupted`, the last one.
        for mode in [Mode::Human, Mode::JsonLines] {
            let json = mode == Mode::JsonLines;
            let (out, err) = (Tape::default(), Tape::default());
            let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
            let mut printer = Printer::new(mode, &mut out_writer, &mut err_writer);
            printer.shared.interrupting.store(true, Ordering::SeqCst);
            let records = lines(&[
                r#"{"event":"result","result":"passed","matched":"done","line":"done"}"#,
                r#"{"record":"server-result","exit-code":137,"stopped-by":"cancel","timed-out-by-server":false}"#,
            ]);
            assert_eq!(stream(records.as_bytes(), &mut printer).unwrap(), 137);
            printer.finish(137);
            // Neither the result of the run nor the end of the command was recorded.
            assert!(!locked(&printer.shared).finished);
            assert_eq!(locked(&printer.shared).result, None);
            assert_eq!(printer.shared.code(), None);
            assert!(!printer.shared.ended.load(Ordering::SeqCst));
            // The handler writes `interrupted` and asks for exit code 6.
            let exits = signal(&printer.shared, &interrupt(true), json, &out, &err);
            assert_eq!(exits, [6]);
            if json {
                let results: Vec<Value> = out
                    .text()
                    .lines()
                    .map(|line| serde_json::from_str::<Value>(line).unwrap())
                    .filter(|record| record.get("event").and_then(Value::as_str) == Some("result"))
                    .collect();
                assert_eq!(results.len(), 1, "{}", out.text());
                assert_eq!(results[0]["result"], "interrupted");
                // The last line of standard output is that result.
                let last: Value = serde_json::from_str(out.text().lines().last().unwrap()).unwrap();
                assert_eq!(last["result"], "interrupted");
            } else {
                assert_eq!(out.text(), "");
                assert_eq!(
                    err.text(),
                    "result: interrupted, the run was not complete\n"
                );
            }
        }
    }

    #[test]
    fn the_command_waits_for_the_handler_of_a_signal_before_it_returns() {
        // A signal that arrives during the run: the command returns only after a wait that the
        // handler can use to end the process.
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let shared = std::cell::RefCell::new(None);
        let mut script = run_responses(&lines(&[RESULT_0])).into_iter();
        let mut send = |_: &Request<'_>| script.next().unwrap();
        let mut install = |_: Interrupt, state: Arc<Shared>| {
            state.interrupting.store(true, Ordering::SeqCst);
            *shared.borrow_mut() = Some(state);
        };
        let waits = std::cell::RefCell::new(Vec::new());
        let mut sleep = |duration: Duration| waits.borrow_mut().push(duration);
        let mut services = Services {
            available: true,
            token: Some("t".to_string()),
            send: &mut send,
            sleep: &mut sleep,
            install: &mut install,
            input: &mut |_| None,
            forward_input: &mut |_| {},
        };
        let mut printed = Printed::default();
        let code = run(
            &arguments("http://lab", Some(&image)),
            &mut services,
            &mut printed.out,
            &mut printed.err,
        );
        assert_eq!(code, 0);
        assert_eq!(*waits.borrow(), [SIGNAL_LIMIT * 2]);
    }

    #[test]
    fn no_cancel_goes_out_when_the_command_has_finished() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        printer
            .shared
            .run
            .set("http://lab/runs/r1/cancel".to_string())
            .unwrap();
        printer.finish(0);
        assert!(printer.shared.ended.load(Ordering::SeqCst));
        let cancels = Mutex::new(Vec::new());
        let exits = Mutex::new(Vec::new());
        interrupted(
            &printer.shared,
            &interrupt(true),
            false,
            &mut out.clone(),
            &mut err.clone(),
            &|code| exits.lock().unwrap().push(code),
            &|address| {
                cancels.lock().unwrap().push(address.to_string());
                false
            },
            Duration::from_secs(30),
        );
        // No request, no message about it, and the command keeps its own exit code.
        assert!(cancels.lock().unwrap().is_empty());
        assert!(exits.lock().unwrap().is_empty());
        assert_eq!(err.text(), "");
    }

    #[test]
    fn a_signal_before_the_run_exists_sends_no_cancel() {
        let (exits, cancels, _, err) = signal_with_a_run(true, false);
        assert_eq!(exits, [6]);
        assert!(cancels.is_empty());
        assert_eq!(
            err.text(),
            "result: interrupted, the run was not complete\n"
        );
    }

    #[test]
    fn a_failed_cancel_is_said_on_standard_error() {
        let (exits, cancels, _, err) = signal_with_a_run(false, true);
        // The command still ends with the same code, and the cancel is not sent again.
        assert_eq!(exits, [6]);
        assert_eq!(cancels.len(), 1);
        assert_eq!(
            err.text(),
            "the server did not confirm the cancel: the run ends at its time limit on the server\nresult: interrupted, the run was not complete\n"
        );
    }

    #[test]
    fn the_address_of_the_cancel_is_set_when_the_run_is_created() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let shared = std::cell::RefCell::new(None);
        let mut script = run_responses(&lines(&[RESULT_0])).into_iter();
        let mut send = |_: &Request<'_>| {
            script
                .next()
                .unwrap_or_else(|| Err("the script has no more responses".to_string()))
        };
        let mut install = |_: Interrupt, state: Arc<Shared>| {
            *shared.borrow_mut() = Some(state);
        };
        let mut services = Services {
            available: true,
            token: Some("t".to_string()),
            send: &mut send,
            sleep: &mut |_| {},
            install: &mut install,
            input: &mut |_| None,
            forward_input: &mut |_| {},
        };
        let mut printed = Printed::default();
        let code = run(
            &arguments("http://lab/prefix", Some(&image)),
            &mut services,
            &mut printed.out,
            &mut printed.err,
        );
        assert_eq!(code, 0);
        let state = shared.borrow().clone().unwrap();
        assert_eq!(
            state.run.get().map(String::as_str),
            Some("http://lab/prefix/runs/r1/cancel")
        );
    }

    #[test]
    fn a_signal_closes_an_open_device_line_before_it_writes_the_result() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        printer.device_line("login: ", false).unwrap();
        let exits = signal(&printer.shared, &interrupt(true), false, &out, &err);
        assert_eq!(exits, [6]);
        assert_eq!(out.text(), "login: \n");
        assert_eq!(
            err.text(),
            "result: interrupted, the run was not complete\n"
        );
        // The result is the end: the command did not finish, and now it cannot.
        assert!(locked(&printer.shared).finished);

        // With a complete line, the handler adds no line feed.
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        printer.device_line("hello", true).unwrap();
        signal(&printer.shared, &interrupt(true), false, &out, &err);
        assert_eq!(out.text(), "hello\n");
    }

    /// A printer that shows its output on a raw terminal: both streams are the terminal.
    fn raw_terminal(shared: &Shared) {
        shared.raw_output.store(true, Ordering::SeqCst);
        shared.raw_error.store(true, Ordering::SeqCst);
    }

    #[test]
    fn a_raw_terminal_gets_a_carriage_return_before_each_line_feed_of_the_device() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        raw_terminal(&printer.shared);
        printer.write(b"a\nb\r").unwrap();
        // A line feed that follows a carriage return of the previous write gets none.
        printer.write(b"\nc\r\nd\n").unwrap();
        printer.device_line("last", true).unwrap();
        assert_eq!(out.text(), "a\r\nb\r\nc\r\nd\r\nlast\r\n");
        // The line that is open at the end of a write is tracked on the bytes of the device.
        assert!(locked(&printer.shared).at_line_start);
    }

    #[test]
    fn a_terminal_that_is_not_raw_gets_the_device_output_unchanged() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        printer.device_line("a", true).unwrap();
        printer.note("a note");
        assert_eq!(out.text(), "a\n");
        assert_eq!(err.text(), "a note\n");
    }

    #[test]
    fn the_json_records_end_with_a_carriage_return_on_a_raw_terminal() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::JsonLines, &mut out_writer, &mut err_writer);
        raw_terminal(&printer.shared);
        printer.write(b"{\"line\":\"x\"}\n").unwrap();
        assert_eq!(out.text(), "{\"line\":\"x\"}\r\n");
    }

    #[test]
    fn the_json_records_are_unchanged_when_standard_output_is_not_a_terminal() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::JsonLines, &mut out_writer, &mut err_writer);
        // The terminal is raw, and standard error is a terminal, but standard output is a file.
        printer.shared.raw_error.store(true, Ordering::SeqCst);
        printer.write(b"{\"line\":\"x\"}\n").unwrap();
        assert_eq!(out.text(), "{\"line\":\"x\"}\n");
    }

    #[test]
    fn a_signal_in_the_json_mode_on_a_raw_terminal_ends_its_record_with_a_carriage_return() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let printer = Printer::new(Mode::JsonLines, &mut out_writer, &mut err_writer);
        raw_terminal(&printer.shared);
        let exits = signal(&printer.shared, &interrupt(true), true, &out, &err);
        assert_eq!(exits, [6]);
        let text = out.text();
        assert!(text.ends_with("}\r\n"));
        assert_eq!(text.matches('\n').count(), 1);
        let record: Value = serde_json::from_str(text.trim_end()).unwrap();
        assert_eq!(record["result"], "interrupted");
    }

    #[test]
    fn the_notes_end_with_a_carriage_return_and_a_line_feed_on_a_raw_terminal() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        raw_terminal(&printer.shared);
        printer.note("first");
        printer.report(&Fault::input("bad"));
        let late = Tape::default();
        printer.shared.late_note("late", &mut late.clone());
        assert_eq!(err.text(), "first\r\nerror: bad\r\n");
        assert_eq!(late.text(), "late\r\n");
        // Only the stream that is the terminal changes: standard error may be a file.
        printer.shared.raw_error.store(false, Ordering::SeqCst);
        printer.note("plain");
        assert!(err.text().ends_with("plain\n"));
    }

    #[test]
    fn a_signal_on_a_raw_terminal_ends_its_lines_with_a_carriage_return() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        raw_terminal(&printer.shared);
        printer.device_line("login: ", false).unwrap();
        let exits = signal(&printer.shared, &interrupt(true), false, &out, &err);
        assert_eq!(exits, [6]);
        assert_eq!(out.text(), "login: \r\n");
        assert_eq!(
            err.text(),
            "result: interrupted, the run was not complete\r\n"
        );
    }

    #[test]
    fn a_signal_in_the_json_mode_writes_one_result_record_to_standard_output() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let printer = Printer::new(Mode::JsonLines, &mut out_writer, &mut err_writer);
        let exits = signal(&printer.shared, &interrupt(true), true, &out, &err);
        assert_eq!(exits, [6]);
        let text = out.text();
        let record: Value = serde_json::from_str(text.trim_end()).unwrap();
        assert_eq!(record["event"], "result");
        assert_eq!(record["result"], "interrupted");
        assert_eq!(text.lines().count(), 1);
        assert_eq!(err.text(), "");
    }

    #[test]
    fn a_signal_without_an_end_condition_writes_nothing_and_exits_with_0() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        printer.device_line("login: ", false).unwrap();
        let exits = signal(&printer.shared, &interrupt(false), false, &out, &err);
        assert_eq!(exits, [0]);
        assert_eq!(out.text(), "login: ");
        assert_eq!(err.text(), "");
    }

    #[test]
    fn a_signal_between_the_result_of_the_run_and_the_result_of_the_server_adds_no_result() {
        let passed = r#"{"event":"result","result":"passed","matched":"done","line":"done"}"#;
        let failed = r#"{"event":"result","result":"failed","matched":"boom","line":"boom"}"#;
        for (record, code) in [(passed, 0), (failed, 4)] {
            let records = lines(&[r#"{"line":"done"}"#, record]);
            // Text: the command printed the result of the run. The server has not sent its
            // last record yet, so the stream ends with an error that the test ignores.
            let (out, err) = (Tape::default(), Tape::default());
            let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
            let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
            printer.end = EndConditions::from_arguments(EndArguments {
                until: Some("done"),
                fail_on: &[],
                timeout: None,
            })
            .unwrap();
            assert!(stream(records.as_bytes(), &mut printer).is_err());
            // The watchdog would end the command with the code of this result.
            assert_eq!(printer.shared.code(), Some(code));
            let printed = err.text();
            assert_eq!(printed.lines().count(), 1, "{printed}");
            assert!(printed.starts_with("result: "), "{printed}");
            // The signal prints nothing more and ends the command with the code of the result.
            let exits = signal(&printer.shared, &interrupt(true), false, &out, &err);
            assert_eq!(exits, [code]);
            assert_eq!(out.text(), "done\n");
            assert_eq!(err.text(), printed);

            // JSON: the line of the run is the only result, and it is the last line.
            let (out, err) = (Tape::default(), Tape::default());
            let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
            let mut printer = Printer::new(Mode::JsonLines, &mut out_writer, &mut err_writer);
            assert!(stream(records.as_bytes(), &mut printer).is_err());
            let exits = signal(&printer.shared, &interrupt(true), true, &out, &err);
            assert_eq!(exits, [code]);
            assert_eq!(out.text(), records);
            assert_eq!(err.text(), "");
        }

        // The result of the server still wins: it gives the code of the command.
        let records = lines(&[
            passed,
            r#"{"record":"server-result","exit-code":3,"timed-out-by-server":false}"#,
        ]);
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        assert_eq!(stream(records.as_bytes(), &mut printer).unwrap(), 3);
    }

    #[test]
    fn a_signal_after_the_result_of_the_server_changes_nothing() {
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        let records = lines(&[
            r#"{"line":"in"}"#,
            r#"{"record":"server-result","exit-code":3,"timed-out-by-server":false}"#,
        ]);
        assert_eq!(stream(records.as_bytes(), &mut printer).unwrap(), 3);
        assert_eq!(printer.shared.code(), Some(3));
        // The command is on its way to exit with 3. The signal writes no second result and does
        // not ask for exit code 6.
        let exits = signal(&printer.shared, &interrupt(true), false, &out, &err);
        assert!(exits.is_empty());
        assert_eq!(out.text(), "in\n");
        assert_eq!(err.text(), "");

        // In the JSON mode the record of the server is the last line, and it is the only result.
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::JsonLines, &mut out_writer, &mut err_writer);
        stream(records.as_bytes(), &mut printer).unwrap();
        assert!(signal(&printer.shared, &interrupt(true), true, &out, &err).is_empty());
        assert_eq!(out.text(), records);
    }

    #[test]
    fn a_signal_ends_the_command_when_the_output_blocks_the_lock() {
        // The main thread holds the lock inside a write to a pipe that nobody reads. The handler
        // cannot take the lock. After the limit, the watchdog exits with 6 and writes nothing.
        let (out, err) = (Tape::default(), Tape::default());
        let shared = Shared::new();
        let exits = Mutex::new(Vec::new());
        let state: &Shared = &shared;
        let (held, release) = mpsc::channel::<()>();
        let (locked_now, wait_locked) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let _guard = locked(state);
                locked_now.send(()).unwrap();
                // Hold the lock until the test lets go.
                let _ = release.recv();
            });
            wait_locked.recv().unwrap();
            scope.spawn(|| {
                interrupted(
                    state,
                    &interrupt(true),
                    false,
                    &mut out.clone(),
                    &mut err.clone(),
                    &|code| exits.lock().unwrap().push(code),
                    &|_| true,
                    Duration::from_millis(100),
                );
            });
            // The watchdog calls `exit` while the lock is still held.
            let start = std::time::Instant::now();
            while exits.lock().unwrap().is_empty() {
                assert!(start.elapsed() < Duration::from_secs(10), "no exit");
                std::thread::sleep(Duration::from_millis(5));
            }
            drop(held);
        });
        // One exit with the code of the ending. Once the lock is free, the handler sees that the
        // command ended and writes nothing.
        assert_eq!(*exits.lock().unwrap(), [6]);
        assert_eq!(out.text(), "");
        assert_eq!(err.text(), "");
    }

    #[test]
    fn the_watchdog_exits_with_the_code_that_the_output_already_says() {
        // Each case: what the command did before its write blocked and held the lock, and the
        // code that the watchdog must use.
        type Setup = fn(&mut Printer<'_>);
        let cases: [(&str, Setup, u8); 5] = [
            // Nothing is decided: the code of the ending of the handler.
            ("no result", |_| {}, 6),
            // The result of the run is out, and a `server-log` write blocks.
            ("run result passed", |printer| printer.result_seen(0), 0),
            ("run result failed", |printer| printer.result_seen(4), 4),
            // The record `server-result` is out, or its write blocks.
            ("server result", |printer| printer.finish(3), 3),
            // A failure that the command reports.
            ("failure", |printer| printer.finish(2), 2),
        ];
        for (name, setup, expected) in cases {
            let (out, err) = (Tape::default(), Tape::default());
            let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
            let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
            setup(&mut printer);
            let state: &Shared = &printer.shared;
            let exits = Mutex::new(Vec::new());
            let (held, release) = mpsc::channel::<()>();
            let (locked_now, wait_locked) = mpsc::channel::<()>();
            std::thread::scope(|scope| {
                // The lock is held, as by a main thread that is blocked in a write.
                scope.spawn(move || {
                    let _guard = locked(state);
                    locked_now.send(()).unwrap();
                    let _ = release.recv();
                });
                wait_locked.recv().unwrap();
                scope.spawn(|| {
                    interrupted(
                        state,
                        &interrupt(true),
                        false,
                        &mut out.clone(),
                        &mut err.clone(),
                        &|code| exits.lock().unwrap().push(code),
                        &|_| true,
                        Duration::from_millis(100),
                    );
                });
                let start = std::time::Instant::now();
                while exits.lock().unwrap().is_empty() {
                    assert!(start.elapsed() < Duration::from_secs(10), "{name}: no exit");
                    std::thread::sleep(Duration::from_millis(5));
                }
                drop(held);
            });
            assert_eq!(*exits.lock().unwrap(), [expected], "{name}");
            assert_eq!(
                (out.text(), err.text()),
                (String::new(), String::new()),
                "{name}"
            );
        }
    }

    #[test]
    fn a_signal_before_the_result_is_written_prints_interrupted_and_exits_with_6() {
        // The command knows the result of the run, but its write has not happened: the signal
        // arrives in that gap. The handler prints `interrupted`, and the command exits with 6.
        let (out, err) = (Tape::default(), Tape::default());
        let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
        let mut printer = Printer::new(Mode::Human, &mut out_writer, &mut err_writer);
        printer.result_seen(0);
        assert_eq!(locked(&printer.shared).result, None);
        let exits = signal(&printer.shared, &interrupt(true), false, &out, &err);
        assert_eq!(exits, [6]);
        assert_eq!(
            err.text(),
            "result: interrupted, the run was not complete\n"
        );

        // After the write, the result is known to the handler, in the text mode (a note) and in
        // the JSON mode (the line).
        for mode in [Mode::Human, Mode::JsonLines] {
            let (out, err) = (Tape::default(), Tape::default());
            let (mut out_writer, mut err_writer) = (out.clone(), err.clone());
            let mut printer = Printer::new(mode, &mut out_writer, &mut err_writer);
            printer.result_seen(4);
            if mode == Mode::Human {
                printer.note("result: failed, found \"x\"");
            } else {
                printer.write(b"{\"event\":\"result\"}\n").unwrap();
            }
            assert_eq!(locked(&printer.shared).result, Some(4), "{mode:?}");
            // Only the next write after the result carries it: a later write changes nothing.
            printer.note("later");
            assert_eq!(locked(&printer.shared).result, Some(4), "{mode:?}");
        }
    }

    /// A writer that blocks in its first write, as a full pipe does. It tells the test that the
    /// write began, and it ends the write when the test drops the sender of `release`.
    struct Blocking {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }

    impl Write for Blocking {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let _ = self.entered.send(());
            let _ = self.release.recv();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_watchdog_uses_the_code_that_the_handler_decided_on() {
        // The handler took the lock, saw no result and began to write `interrupted`. The write
        // blocks. The main thread then learns a result (code 0) and sets the shared code. The
        // output says `interrupted`, so the watchdog must exit with 6.
        let (_out, err) = (Tape::default(), Tape::default());
        let shared = Shared::new();
        let state: &Shared = &shared;
        let exits = Mutex::new(Vec::new());
        let (entered, wait_entered) = mpsc::channel::<()>();
        let (unblock, release) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut blocking = Blocking { entered, release };
                interrupted(
                    state,
                    &interrupt(true),
                    true,
                    &mut blocking,
                    &mut err.clone(),
                    &|code| exits.lock().unwrap().push(code),
                    &|_| true,
                    // Long enough that a slow machine does not let the watchdog fire before the
                    // handler begins its write.
                    Duration::from_secs(1),
                );
            });
            wait_entered
                .recv()
                .expect("the handler ended before it began its write");
            // The handler is in its write, and the main thread changes the shared code.
            state.set_code(0);
            let start = std::time::Instant::now();
            while exits.lock().unwrap().is_empty() {
                assert!(start.elapsed() < Duration::from_secs(10), "no exit");
                std::thread::sleep(Duration::from_millis(5));
            }
            drop(unblock);
        });
        assert_eq!(*exits.lock().unwrap(), [6]);
    }

    #[test]
    fn a_failure_is_final_too() {
        // `run` marks the end before it reports a failure: a signal in the report changes nothing.
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let shared = std::cell::RefCell::new(None);
        let mut script = run_responses("{\"line\":\"a\"}\n").into_iter();
        let mut send = |_: &Request<'_>| {
            script
                .next()
                .unwrap_or_else(|| Err("the script has no more responses".to_string()))
        };
        let mut sleep = |_: Duration| {};
        let mut install = |_: Interrupt, state: Arc<Shared>| {
            *shared.borrow_mut() = Some(state);
        };
        let mut services = Services {
            available: true,
            token: Some("t".to_string()),
            send: &mut send,
            sleep: &mut sleep,
            install: &mut install,
            input: &mut |_| None,
            forward_input: &mut |_| {},
        };
        let mut printed = Printed::default();
        let arguments = arguments("http://lab", Some(&image));
        // The stream ends without a result: the command fails with 2.
        let code = run(
            &arguments,
            &mut services,
            &mut printed.out,
            &mut printed.err,
        );
        assert_eq!(code, 2);
        let state = shared.borrow().clone().unwrap();
        assert!(locked(&state).finished);
        // The failure has the exit code 2, and the watchdog would use it.
        assert_eq!(state.code(), Some(2));
    }

    #[test]
    fn the_handler_is_installed_once_after_the_checks_and_before_the_first_request() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let busy = || Response {
            retry_after: Some("1".to_string()),
            ..response(503, "{}")
        };
        let ok = lines(&[RESULT_0]);
        let waiting = RemoteArguments {
            queue_wait: Some("10s"),
            end: EndArguments {
                until: Some("done"),
                ..EndArguments::default()
            },
            ..arguments("http://lab", Some(&image))
        };
        // The handler is there for the wait of a full queue: it is installed before the first
        // request and not again for the next ones.
        let (code, _, sent, waits, installed, _) = run_with_interrupts(
            &waiting,
            Some("t"),
            vec![
                Ok(busy()),
                Ok(busy()),
                Ok(created("r1")),
                Ok(response(200, &ok)),
            ],
        );
        assert_eq!((code, sent.len(), waits.len()), (0, 4, 2));
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].1, 0);
        assert_eq!(installed[0].0.ending, Ending::Interrupted);
        assert!(installed[0].0.announce);

        // No handler when the command stops before the request, and none for the list.
        let missing = directory.path().join("missing.bin");
        let list = RemoteArguments {
            list_targets: true,
            target: None,
            ..arguments("http://lab", None)
        };
        for arguments in [
            arguments("http://lab", Some(&missing)),
            RemoteArguments {
                target: Some(".."),
                ..arguments("http://lab", Some(&image))
            },
            list,
        ] {
            let (_, _, _, _, installed, _) =
                run_with_interrupts(&arguments, Some("t"), vec![Ok(response(200, "[]"))]);
            assert!(installed.is_empty());
        }
    }

    #[test]
    fn the_input_is_forwarded_to_the_run_once_it_is_created() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let waiting = RemoteArguments {
            queue_wait: Some("10s"),
            ..arguments("http://lab", Some(&image))
        };
        let busy = || Response {
            retry_after: Some("1".to_string()),
            ..response(503, "{}")
        };
        // Not while the command waits for a place in the queue: the run does not exist yet.
        let (code, _, sent, _, _, forwarded) = run_with_interrupts(
            &waiting,
            Some("tok"),
            vec![
                Ok(busy()),
                Ok(created("r7")),
                Ok(response(200, &lines(&[RESULT_0]))),
            ],
        );
        assert_eq!((code, sent.len()), (0, 3));
        assert_eq!(
            forwarded,
            [("http://lab/runs/r7/input".to_string(), "tok".to_string())]
        );
        // Not when the creation fails.
        for status in [401, 404, 503] {
            let (_, _, _, _, _, forwarded) = run_with_interrupts(
                &arguments("http://lab", Some(&image)),
                Some("tok"),
                vec![Ok(response(status, "{}"))],
            );
            assert!(forwarded.is_empty(), "{status}");
        }
    }

    #[test]
    fn a_zero_queue_wait_says_what_to_do_instead() {
        let message = queue_wait_message(&parse_duration("0s").unwrap_err());
        assert_eq!(
            message,
            "--queue-wait: \"0s\" is zero: --queue-wait needs a wait longer than zero, or no option for no wait"
        );
        assert!(!message.contains("time limit"));
        // The other refusals keep the message of the parser.
        let message = queue_wait_message(&parse_duration("1.5s").unwrap_err());
        assert!(message.starts_with("--queue-wait: \"1.5s\" is not an integer"));
    }

    #[test]
    fn a_target_name_is_a_safe_path_segment() {
        for name in ["board-1", "nano33ble.1", "A_b-9", "..a", "a.."] {
            assert_eq!(target_name(Some(name)).unwrap(), name);
        }
        assert!(target_name(Some("")).is_err());
        assert!(target_name(None).is_err());
    }

    #[test]
    fn a_server_that_cannot_be_reached_is_a_failure_of_the_device() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let (code, printed, _, _) = run_with(
            &arguments("http://lab", Some(&image)),
            Some("t"),
            vec![Err("connection refused".to_string())],
        );
        assert_eq!(code, 2);
        assert_eq!(
            printed.err(),
            "error: cannot reach the server at http://lab: connection refused\n"
        );
    }

    #[test]
    fn a_refusal_of_the_server_is_an_input_failure_with_its_message() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        for (status, error) in [
            (401, "bad token"),
            (404, "unknown target"),
            (413, "too big"),
        ] {
            // A problem detail: its `detail` is the message.
            let body = json!({"type": "https://x/#a", "detail": error, "error": error}).to_string();
            let (code, printed, sent, _) = run_with(
                &arguments("http://lab", Some(&image)),
                Some("t"),
                vec![Ok(response(status, &body))],
            );
            assert_eq!(code, 1, "{status}");
            assert_eq!(sent.len(), 1, "{status}");
            let message = printed.err();
            assert!(
                message.contains(&format!("(HTTP {status}): {error}")),
                "{message}"
            );
        }
    }

    #[test]
    fn a_full_queue_is_sent_again_while_the_wait_allows_it() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let busy = |seconds: &str| Response {
            retry_after: Some(seconds.to_string()),
            ..response(503, r#"{"error":"queue full"}"#)
        };
        let arguments = RemoteArguments {
            queue_wait: Some("10s"),
            ..arguments("http://lab", Some(&image))
        };
        let ok = lines(&[r#"{"line":"in"}"#, RESULT_0]);
        let (code, printed, sent, waits) = run_with(
            &arguments,
            Some("t"),
            vec![
                Ok(busy("4")),
                Ok(busy("3")),
                Ok(created("r1")),
                Ok(response(200, &ok)),
            ],
        );
        assert_eq!(code, 0);
        assert_eq!(sent.len(), 4);
        assert_eq!(waits, [Duration::from_secs(4), Duration::from_secs(3)]);
        assert_eq!(printed.out(), "in\n");
        assert!(
            printed.err().starts_with(
                "the queue of the server is full (HTTP 503): sending again in 4 seconds"
            ),
            "{}",
            printed.err()
        );

        // The third wait of 4 seconds would pass 10 seconds: the error is reported at once.
        let (code, printed, sent, waits) = run_with(
            &arguments,
            Some("t"),
            vec![Ok(busy("4")), Ok(busy("4")), Ok(busy("4")), Ok(busy("4"))],
        );
        assert_eq!(code, 2);
        assert_eq!(sent.len(), 3);
        assert_eq!(waits, [Duration::from_secs(4), Duration::from_secs(4)]);
        assert!(
            printed.err().ends_with("(HTTP 503): queue full\n"),
            "{}",
            printed.err()
        );
    }

    #[test]
    fn too_many_requests_is_treated_as_a_full_queue() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let limited = || Response {
            retry_after: Some("2".to_string()),
            ..response(429, r#"{"error":"slow down"}"#)
        };
        let ok = lines(&[RESULT_0]);
        let with_wait = RemoteArguments {
            queue_wait: Some("10s"),
            ..arguments("http://lab", Some(&image))
        };
        let (code, printed, sent, waits) = run_with(
            &with_wait,
            Some("t"),
            vec![Ok(limited()), Ok(created("r1")), Ok(response(200, &ok))],
        );
        assert_eq!(code, 0);
        assert_eq!(sent.len(), 3);
        assert_eq!(waits, [Duration::from_secs(2)]);
        assert!(
            printed.err().starts_with(
                "the server asks for fewer requests (HTTP 429): sending again in 2 seconds"
            ),
            "{}",
            printed.err()
        );
        // Without --queue-wait the first answer is the error, with exit code 2.
        let (code, printed, sent, waits) = run_with(
            &arguments("http://lab", Some(&image)),
            Some("t"),
            vec![Ok(limited())],
        );
        assert_eq!((code, sent.len(), waits.len()), (2, 1, 0));
        assert!(
            printed.err().ends_with("(HTTP 429): slow down\n"),
            "{}",
            printed.err()
        );
    }

    #[test]
    fn a_full_queue_is_an_error_without_a_queue_wait() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let (code, printed, sent, waits) = run_with(
            &arguments("http://lab", Some(&image)),
            Some("t"),
            vec![Ok(Response {
                retry_after: Some("0".to_string()),
                ..response(503, r#"{"error":"queue full"}"#)
            })],
        );
        assert_eq!(code, 2);
        assert_eq!(sent.len(), 1);
        assert!(waits.is_empty());
        assert!(printed.err().contains("(HTTP 503): queue full"));
    }

    /// The answer 503 of the creation with the problem type `slug`.
    fn unavailable(slug: &str, detail: &str) -> Response {
        Response {
            retry_after: Some("1".to_string()),
            ..response(
                503,
                &json!({"type": format!("https://x/#{slug}"), "detail": detail}).to_string(),
            )
        }
    }

    #[test]
    fn a_queue_full_problem_is_sent_again() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let arguments = RemoteArguments {
            queue_wait: Some("10s"),
            ..arguments("http://lab", Some(&image))
        };
        let ok = lines(&[RESULT_0]);
        let (code, printed, sent, waits) = run_with(
            &arguments,
            Some("t"),
            vec![
                Ok(unavailable("queue-full", "the queue is full")),
                Ok(created("r1")),
                Ok(response(200, &ok)),
            ],
        );
        assert_eq!(code, 0, "{}", printed.err());
        assert_eq!(sent.len(), 3);
        assert_eq!(waits, [Duration::from_secs(1)]);
        assert!(
            printed.err().starts_with(
                "the queue of the server is full (HTTP 503): sending again in 1 seconds"
            ),
            "{}",
            printed.err()
        );
    }

    #[test]
    fn a_stopping_or_failing_server_is_not_sent_the_image_again() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        for (slug, message) in [
            (
                "server-stopping",
                "error: the server is stopping (HTTP 503): the server stops\n",
            ),
            (
                "server-failure",
                "error: the server failed (HTTP 503): the disk is full\n",
            ),
            (
                "another-problem",
                "error: the server is not available (HTTP 503): the disk is full\n",
            ),
        ] {
            let detail = if slug == "server-stopping" {
                "the server stops"
            } else {
                "the disk is full"
            };
            // With and without --queue-wait: the answer is final at once, with no wait.
            for queue_wait in [None, Some("10m")] {
                let arguments = RemoteArguments {
                    queue_wait,
                    ..arguments("http://lab", Some(&image))
                };
                let (code, printed, sent, waits) = run_with(
                    &arguments,
                    Some("t"),
                    vec![Ok(unavailable(slug, detail)), Ok(unavailable(slug, detail))],
                );
                assert_eq!(code, 2, "{slug} {queue_wait:?}");
                assert_eq!(sent.len(), 1, "{slug} {queue_wait:?}");
                assert!(waits.is_empty(), "{slug} {queue_wait:?}");
                assert_eq!(printed.err(), message, "{slug} {queue_wait:?}");
            }
        }
    }

    #[test]
    fn a_503_with_the_type_about_blank_is_sent_again() {
        // A proxy that writes problem details gives `about:blank`, which means nothing more than
        // the status: it is a full queue for the command, as a 503 without `type` is.
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let arguments = RemoteArguments {
            queue_wait: Some("10s"),
            ..arguments("http://lab", Some(&image))
        };
        let blank = Response {
            retry_after: Some("1".to_string()),
            ..response(
                503,
                r#"{"type":"about:blank","title":"Service Unavailable"}"#,
            )
        };
        let ok = lines(&[RESULT_0]);
        let (code, printed, sent, waits) = run_with(
            &arguments,
            Some("t"),
            vec![Ok(blank), Ok(created("r1")), Ok(response(200, &ok))],
        );
        assert_eq!(code, 0, "{}", printed.err());
        assert_eq!(sent.len(), 3);
        assert_eq!(waits, [Duration::from_secs(1)]);
    }

    #[test]
    fn a_detail_that_repeats_the_message_is_not_printed_twice() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let (code, printed, _, _) = run_with(
            &arguments("http://lab", Some(&image)),
            Some("t"),
            vec![Ok(unavailable("server-stopping", "the server is stopping"))],
        );
        assert_eq!(code, 2);
        assert_eq!(printed.err(), "error: the server is stopping (HTTP 503)\n");
    }

    #[test]
    fn the_list_of_targets_of_a_stopping_server_says_that_it_stops() {
        let list = RemoteArguments {
            list_targets: true,
            target: None,
            ..arguments("http://lab", None)
        };
        let (code, printed, _, _) = run_with(
            &list,
            Some("t"),
            vec![Ok(unavailable("server-stopping", "the server stops"))],
        );
        assert_eq!(code, 2);
        assert_eq!(
            printed.err(),
            "error: the server is stopping (HTTP 503): the server stops\n"
        );
    }

    #[test]
    fn the_number_of_tries_is_bounded() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let arguments = RemoteArguments {
            queue_wait: Some("1h"),
            ..arguments("http://lab", Some(&image))
        };
        let script = (0..MAXIMUM_ATTEMPTS + 5)
            .map(|_| {
                Ok(Response {
                    retry_after: Some("0".to_string()),
                    ..response(503, "{}")
                })
            })
            .collect();
        let (code, printed, sent, _) = run_with(&arguments, Some("t"), script);
        assert_eq!(code, 2);
        assert_eq!(sent.len() as u32, MAXIMUM_ATTEMPTS);
        assert!(printed.err().contains("stayed full"), "{}", printed.err());
    }

    #[test]
    fn the_targets_are_listed() {
        let list = RemoteArguments {
            list_targets: true,
            target: None,
            ..arguments("https://lab.example", None)
        };
        let body = r#"[{"name":"nano33ble-1","busy":false},{"name":"esp32-s3-lab","busy":true}]"#;
        let (code, printed, sent, _) = run_with(&list, Some("t"), vec![Ok(response(200, body))]);
        assert_eq!(code, 0);
        assert_eq!(printed.out(), "nano33ble-1   free\nesp32-s3-lab  busy\n");
        assert_eq!(
            sent,
            [Sent {
                method: Method::Get,
                url: "https://lab.example/targets".to_string(),
                token: "t".to_string(),
                body: None,
                accept: JSON,
                limit: LIST_LIMIT,
            }]
        );

        let json = RemoteArguments { json: true, ..list };
        let (code, printed, _, _) = run_with(&json, Some("t"), vec![Ok(response(200, body))]);
        assert_eq!(code, 0);
        let document: Value = serde_json::from_str(&printed.out()).unwrap();
        assert_eq!(document["ok"], true);
        assert_eq!(document["targets"][1]["name"], "esp32-s3-lab");
        assert_eq!(document["targets"][1]["busy"], true);

        let empty = RemoteArguments {
            json: false,
            ..json
        };
        let (_, printed, _, _) = run_with(&empty, Some("t"), vec![Ok(response(200, "[]"))]);
        assert_eq!(printed.out(), "the server has no targets\n");
    }

    #[test]
    fn the_text_of_the_server_has_no_terminal_control_characters() {
        let escape = "\u{1b}]52;c;ZWNobw==\u{7}\u{1b}[2J";
        let shown = "\u{FFFD}]52;c;ZWNobw==\u{FFFD}\u{FFFD}[2J";
        // The notes: the server log, the error of a record and the result, which has the text
        // that matched.
        let records = lines(&[
            &json!({"record": "server-log", "text": format!("log {escape}\nsecond\tline\r\n")}).to_string(),
            &json!({"event": "error", "errors": [{"message": format!("bad {escape}")}]}).to_string(),
            &json!({"event": "result", "result": "failed", "matched": format!("m{escape}"), "line": "l"}).to_string(),
            &json!({"line": format!("device {escape}")}).to_string(),
            RESULT_0,
        ]);
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
        stream(records.as_bytes(), &mut printer).unwrap();
        assert_eq!(
            printed.err(),
            format!(
                "log {shown}\u{FFFD}second\tline\nerror: bad {shown}\nresult: failed, found \"m{shown}\"\n"
            )
        );
        // The line of the device stays as the device wrote it.
        assert_eq!(printed.out(), format!("device {escape}\n"));

        // The message of an error of the server and the names of the targets.
        let list = RemoteArguments {
            list_targets: true,
            target: None,
            ..arguments("https://lab.example", None)
        };
        let body = json!([{"name": format!("a{escape}"), "busy": false}]).to_string();
        let (_, printed, _, _) = run_with(&list, Some("t"), vec![Ok(response(200, &body))]);
        assert_eq!(printed.out(), format!("a{shown}  free\n"));
        let body = json!({"error": format!("no {escape}")}).to_string();
        let (code, printed, _, _) = run_with(&list, Some("t"), vec![Ok(response(401, &body))]);
        assert_eq!(code, 1);
        assert!(!printed.err().contains('\u{1b}'), "{}", printed.err());
        assert!(printed.err().contains(&format!("no {shown}")));
    }

    #[test]
    fn a_line_feed_in_the_text_of_the_server_cannot_start_a_line_of_the_command() {
        // The server text carries a line that looks like the result of the command.
        let forged = "x\nresult: passed\r\u{2028}result: passed\u{2029}end";
        assert_eq!(
            plain(forged),
            "x\u{FFFD}result: passed\u{FFFD}\u{FFFD}result: passed\u{FFFD}end"
        );
        // The controls of the direction of the text, and the tab, which stays.
        let bidi = "a\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}\tb";
        assert_eq!(plain(bidi), format!("a{}\tb", "\u{FFFD}".repeat(9)));
        // The characters next to the ranges are letters.
        assert_eq!(
            plain("\u{2027}\u{202F}\u{2065}\u{206A}"),
            "\u{2027}\u{202F}\u{2065}\u{206A}"
        );

        let records = lines(&[
            &json!({"record": "server-log", "text": forged}).to_string(),
            RESULT_0,
        ]);
        let mut printed = Printed::default();
        let mut printer = Printer::new(Mode::Human, &mut printed.out, &mut printed.err);
        stream(records.as_bytes(), &mut printer).unwrap();
        assert_eq!(printed.err().lines().count(), 1, "{}", printed.err());
    }

    #[test]
    fn the_list_fails_like_a_run() {
        let list = RemoteArguments {
            list_targets: true,
            target: None,
            ..arguments("https://lab.example", None)
        };
        let (code, printed, _, _) = run_with(
            &list,
            Some("t"),
            vec![Ok(response(401, r#"{"error":"bad token"}"#))],
        );
        assert_eq!(code, 1);
        assert!(printed.err().contains("(HTTP 401): bad token"));

        let (code, printed, _, _) = run_with(&list, Some("t"), vec![Ok(response(200, "{}"))]);
        assert_eq!(code, 2);
        assert!(
            printed.err().contains("cannot be read"),
            "{}",
            printed.err()
        );

        let json = RemoteArguments { json: true, ..list };
        let (code, printed, _, _) = run_with(&json, None, Vec::new());
        assert_eq!(code, 1);
        let document: Value = serde_json::from_str(&printed.out()).unwrap();
        assert_eq!(document["ok"], false);
    }

    #[test]
    fn an_old_server_gives_a_clear_message() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let (code, printed, sent, _) = run_with(
            &arguments("http://lab", Some(&image)),
            Some("t"),
            vec![Ok(response(404, r#"{"error":"no such address"}"#))],
        );
        assert_eq!(code, 1);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            printed.err(),
            "error: the server is older than this client: update nanoflash-server\n"
        );
        // A problem detail of a new server is an unknown target.
        let (code, printed, _, _) = run_with(
            &arguments("http://lab", Some(&image)),
            Some("t"),
            vec![Ok(response(
                404,
                r#"{"type":"https://x/#unknown-target","detail":"no target board-1","error":"no target board-1"}"#,
            ))],
        );
        assert_eq!(code, 1);
        assert!(
            printed.err().contains("(HTTP 404): no target board-1"),
            "{}",
            printed.err()
        );
    }

    #[test]
    fn a_run_that_never_started_ends_with_a_message_of_its_cause() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        for (stopped_by, message) in [
            (
                "queue-wait",
                "the queue of the server is full: the run waited for the board for the queue-wait of the server and did not start",
            ),
            (
                "cancel",
                "the run was cancelled on the server before it started",
            ),
            ("shutdown", "the server stopped before the run started"),
        ] {
            let result = format!(
                r#"{{"record":"server-result","exit-code":null,"stopped-by":"{stopped_by}","timed-out-by-server":false}}"#
            );
            let (code, printed, _, _) = run_with(
                &arguments("http://lab", Some(&image)),
                Some("t"),
                run_responses(&lines(&[&result])),
            );
            assert_eq!(code, 2, "{stopped_by}");
            assert_eq!(printed.err(), format!("error: {message}\n"), "{stopped_by}");
        }
    }

    /// The state of the run `r1`, as the server answers `GET /runs/r1`.
    fn state(state: &str, exit_code: &str, stopped_by: &str, records: u64) -> Response {
        response(
            200,
            &format!(
                r#"{{"identifier":"r1","state":"{state}","exit-code":{exit_code},"stopped-by":{stopped_by},"records":{records}}}"#
            ),
        )
    }

    fn running() -> Response {
        state("running", "null", "null", 0)
    }

    /// Runs an image with the responses of `script` after the creation of a run.
    fn run_after_creation(
        script: Vec<Result<Response, String>>,
    ) -> (u8, Printed, Vec<Sent>, Vec<Duration>) {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let mut responses = vec![Ok(created("r1"))];
        responses.extend(script);
        run_with(&arguments("http://lab", Some(&image)), Some("t"), responses)
    }

    #[test]
    fn a_cut_stream_is_resumed_from_the_count_of_records() {
        let (code, printed, sent, waits) = run_after_creation(vec![
            // Two records, then a record that the cut interrupts.
            Ok(response(
                200,
                "{\"line\":\"a\"}\n{\"line\":\"b\"}\n{\"line\":\"par",
            )),
            Ok(running()),
            Ok(response(200, &lines(&[r#"{"line":"c"}"#, RESULT_0]))),
        ]);
        assert_eq!(code, 0, "{}", printed.err());
        assert_eq!(printed.out(), "a\nb\nc\n");
        assert_eq!(waits, [Duration::from_secs(1)]);
        let urls: Vec<&str> = sent.iter().map(|sent| sent.url.as_str()).collect();
        assert_eq!(
            urls[1..],
            [
                "http://lab/runs/r1/output?from=0&follow=true",
                "http://lab/runs/r1",
                "http://lab/runs/r1/output?from=2&follow=true",
            ]
        );
        assert!(
            printed
                .err()
                .starts_with("the server closed the connection in the middle of a record"),
            "{}",
            printed.err()
        );
    }

    #[test]
    fn a_cut_of_a_finished_run_reads_the_rest_and_ends() {
        let (code, printed, sent, waits) = run_after_creation(vec![
            Ok(response(200, &lines(&[r#"{"line":"a"}"#]))),
            Ok(state("finished", "3", "null", 3)),
            Ok(response(
                200,
                &lines(&[
                    r#"{"line":"b"}"#,
                    r#"{"record":"server-result","exit-code":3,"timed-out-by-server":false}"#,
                ]),
            )),
        ]);
        assert_eq!(code, 3, "{}", printed.err());
        assert_eq!(printed.out(), "a\nb\n");
        // A finished run has all its records: the command does not wait.
        assert!(waits.is_empty());
        assert_eq!(sent[3].url, "http://lab/runs/r1/output?from=1&follow=false");
    }

    #[test]
    fn a_finished_run_without_a_result_ends_with_the_run_values() {
        let (code, printed, sent, waits) = run_after_creation(vec![
            Ok(response(200, &lines(&[r#"{"line":"a"}"#]))),
            Ok(state("finished", "3", "null", 1)),
            Ok(response(200, "")),
        ]);
        assert_eq!(code, 3, "{}", printed.err());
        assert_eq!(printed.out(), "a\n");
        assert!(waits.is_empty());
        assert_eq!(sent.len(), 4);

        // A run that the deadline of the server ended says so, as the record would.
        let (code, printed, _, _) = run_after_creation(vec![
            Ok(response(200, &lines(&[r#"{"line":"a"}"#]))),
            Ok(state("finished", "137", "\"deadline\"", 1)),
            Ok(response(200, "")),
        ]);
        assert_eq!(code, 137);
        assert!(printed.err().contains("time limit"), "{}", printed.err());

        // A run that never started ends with the message of its cause.
        let (code, printed, _, _) = run_after_creation(vec![
            Ok(response(200, "")),
            Ok(state("finished", "null", "\"queue-wait\"", 0)),
            Ok(response(200, &lines(&[]))),
        ]);
        assert_eq!(code, 2);
        assert!(
            printed.err().contains("queue-wait of the server"),
            "{}",
            printed.err()
        );
    }

    #[test]
    fn a_finished_run_with_records_missing_is_read_again() {
        // The run has 3 records, and the read of the rest ends after one: the command waits and
        // asks again from the records that it has.
        let (code, printed, sent, waits) = run_after_creation(vec![
            Ok(response(200, &lines(&[r#"{"line":"a"}"#]))),
            Ok(state("finished", "0", "null", 3)),
            Ok(response(200, &lines(&[r#"{"line":"b"}"#]))),
            Ok(response(200, &lines(&[RESULT_0]))),
        ]);
        assert_eq!(code, 0, "{}", printed.err());
        assert_eq!(waits.len(), 1);
        assert_eq!(sent[4].url, "http://lab/runs/r1/output?from=2&follow=false");
    }

    #[test]
    fn reconnects_are_bounded() {
        // The connection never comes back: every request fails.
        let (code, printed, sent, waits) = run_after_creation(Vec::new());
        assert_eq!(code, 2);
        let seconds: Vec<u64> = waits.iter().map(Duration::as_secs).collect();
        let mut expected = vec![1, 2, 4, 8, 16];
        // The last wait is cut so that the sum is 300 seconds.
        expected.extend([30; 8]);
        expected.push(29);
        assert_eq!(seconds, expected);
        assert_eq!(seconds.iter().sum::<u64>(), 300);
        assert!(
            printed
                .err()
                .contains("did not come back after 300 seconds"),
            "{}",
            printed.err()
        );
        assert!(
            printed.err().contains("the run r1 may still go on"),
            "{}",
            printed.err()
        );
        // An output request and a state request for each wait, the creation and the last try, and
        // the cancel of the run that the command gives up.
        assert_eq!(sent.len(), 1 + 2 * (waits.len() + 1) + 1);
        assert_eq!(sent.last(), Some(&cancel_request()));
    }

    #[test]
    fn running_states_and_failures_of_the_server_are_bounded_too() {
        let mut script: Vec<Result<Response, String>> = Vec::new();
        for _ in 0..40 {
            script.push(Ok(Response {
                retry_after: Some("1".to_string()),
                ..response(503, "{}")
            }));
            script.push(Ok(running()));
        }
        let (code, printed, _, waits) = run_after_creation(script);
        assert_eq!(code, 2);
        assert_eq!(waits.iter().map(Duration::as_secs).sum::<u64>(), 300);
        assert!(
            printed.err().contains("the server answered HTTP 503"),
            "{}",
            printed.err()
        );
    }

    #[test]
    fn the_waits_start_again_after_a_record() {
        let (code, printed, _, waits) = run_after_creation(vec![
            Ok(response(200, &lines(&[r#"{"line":"a"}"#]))),
            Ok(running()),
            // Nothing: the wait doubles.
            Err("refused".to_string()),
            Ok(running()),
            // A record comes: the next wait is the first one again.
            Ok(response(200, &lines(&[r#"{"line":"b"}"#]))),
            Ok(running()),
            Ok(response(200, &lines(&[RESULT_0]))),
        ]);
        assert_eq!(code, 0, "{}", printed.err());
        let seconds: Vec<u64> = waits.iter().map(Duration::as_secs).collect();
        assert_eq!(seconds, [1, 2, 1]);
    }

    #[test]
    fn cuts_of_connections_that_worked_do_not_use_the_patience() {
        // A proxy cuts each response after some keep-alive lines. Each connection worked, so the
        // cuts must not add up to the give-up: 30 cuts are more than the patience allows.
        let mut script: Vec<Result<Response, String>> = Vec::new();
        for _ in 0..30 {
            script.push(Ok(response(200, "\n\n")));
            script.push(Ok(running()));
        }
        script.push(Ok(response(200, &lines(&[RESULT_0]))));
        let (code, printed, sent, waits) = run_after_creation(script);
        assert_eq!(code, 0, "{}", printed.err());
        // Each wait is the first one: a connection that worked starts the waits again.
        assert_eq!(waits, vec![Duration::from_secs(1); 30]);
        assert_eq!(sent.len(), 1 + 2 * 30 + 1);
        // The keep-alive lines are not records: the output is asked from the record 0.
        assert!(
            sent.iter()
                .filter(|sent| sent.url.contains("/output"))
                .all(|sent| sent.url.contains("from=0")),
            "{sent:?}"
        );
    }

    #[test]
    fn a_response_without_a_line_does_not_reset_the_patience() {
        // The server answers 200 and closes the response at once, every time: no line came, so
        // the waits add up and the command gives up.
        let mut script: Vec<Result<Response, String>> = Vec::new();
        for _ in 0..40 {
            script.push(Ok(response(200, "")));
            script.push(Ok(running()));
        }
        let (code, printed, _, waits) = run_after_creation(script);
        assert_eq!(code, 2);
        assert_eq!(waits.iter().map(Duration::as_secs).sum::<u64>(), 300);
        assert!(
            printed
                .err()
                .contains("did not come back after 300 seconds"),
            "{}",
            printed.err()
        );
        // A line that the cut interrupts is not a line either.
        let mut script: Vec<Result<Response, String>> = Vec::new();
        for _ in 0..40 {
            script.push(Ok(response(200, "{\"line\":\"par")));
            script.push(Ok(running()));
        }
        let (code, _, _, waits) = run_after_creation(script);
        assert_eq!(code, 2);
        assert_eq!(waits.iter().map(Duration::as_secs).sum::<u64>(), 300);
    }

    #[test]
    fn a_lost_run_is_reported() {
        for script in [
            // The state says that the server does not have the run.
            vec![
                Ok(response(200, &lines(&[r#"{"line":"a"}"#]))),
                Ok(response(404, "{}")),
            ],
            // The output says it.
            vec![Ok(response(404, "{}"))],
        ] {
            let (code, printed, _, waits) = run_after_creation(script);
            assert_eq!(code, 2);
            assert!(waits.is_empty());
            assert!(
                printed.err().ends_with(
                    "error: the run is lost: the server no longer has it, it may have restarted\n"
                ),
                "{}",
                printed.err()
            );
        }
    }

    #[test]
    fn a_refusal_of_the_output_is_a_failure_and_is_not_resumed() {
        let (code, printed, sent, waits) = run_after_creation(vec![
            Ok(response(
                401,
                r#"{"type":"https://x/#unauthorized","detail":"token not accepted","error":"token not accepted"}"#,
            )),
            Ok(response(202, "")),
        ]);
        assert_eq!(code, 1);
        // The creation, the output and the cancel: the run is not left on the board.
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2], cancel_request());
        assert!(waits.is_empty());
        assert!(
            printed.err().contains("(HTTP 401): token not accepted"),
            "{}",
            printed.err()
        );
    }

    /// The request that cancels the run `r1`, as the test sees it.
    fn cancel_request() -> Sent {
        Sent {
            method: Method::Post,
            url: "http://lab/runs/r1/cancel".to_string(),
            token: "t".to_string(),
            body: None,
            accept: JSON,
            limit: CANCEL_LIMIT,
        }
    }

    #[test]
    fn the_cancel_has_two_seconds_and_the_watchdog_outlasts_it() {
        assert_eq!(CANCEL_LIMIT, Duration::from_secs(2));
        assert_eq!(SIGNAL_LIMIT, Duration::from_secs(3));
        // The handler still needs time to write the result after the cancel.
        assert!(CANCEL_LIMIT < SIGNAL_LIMIT);
    }

    #[test]
    fn a_failure_of_the_follow_cancels_the_run() {
        for (name, script) in [
            // A line that is not JSON.
            (
                "not json",
                vec![
                    Ok(response(200, "this is not json\n")),
                    Ok(response(202, "")),
                ],
            ),
            // The output answers with a status that the command does not resume.
            (
                "refused",
                vec![Ok(response(401, "{}")), Ok(response(202, ""))],
            ),
            // The run is over already: the cancel answers 409, and that is done.
            (
                "finished",
                vec![
                    Ok(response(200, "this is not json\n")),
                    Ok(response(409, "{}")),
                ],
            ),
            // The server has no run: nothing to cancel.
            (
                "gone",
                vec![
                    Ok(response(200, "this is not json\n")),
                    Ok(response(404, "{}")),
                ],
            ),
        ] {
            let (code, printed, sent, _) = run_after_creation(script);
            assert_ne!(code, 0, "{name}");
            assert_eq!(sent.len(), 3, "{name}");
            assert_eq!(sent[2], cancel_request(), "{name}");
            assert!(
                !printed.err().contains("did not confirm the cancel"),
                "{name}: {}",
                printed.err()
            );
        }
        // The exit code is the one that the failure gives without the cancel.
        let (code, _, _, _) = run_after_creation(vec![
            Ok(response(200, "this is not json\n")),
            Ok(response(202, "")),
        ]);
        assert_eq!(code, 2);
        let (code, _, _, _) =
            run_after_creation(vec![Ok(response(401, "{}")), Ok(response(202, ""))]);
        assert_eq!(code, 1);
    }

    #[test]
    fn a_cancel_that_fails_after_a_failure_of_the_follow_is_said_on_standard_error() {
        for answer in [Err("refused".to_string()), Ok(response(500, "{}"))] {
            let (code, printed, sent, _) =
                run_after_creation(vec![Ok(response(200, "this is not json\n")), answer]);
            assert_eq!(code, 2);
            assert_eq!(sent[2], cancel_request());
            assert!(
                printed.err().starts_with(
                    "the server did not confirm the cancel: the run ends at its time limit on the server\n"
                ),
                "{}",
                printed.err()
            );
            // The failure of the command comes after the note about the cancel.
            assert!(
                printed
                    .err()
                    .contains("\nerror: the server sent a line that is not JSON"),
                "{}",
                printed.err()
            );
        }
    }

    #[test]
    fn no_cancel_goes_out_when_the_run_ended_on_the_server() {
        // A run that never started has a `server-result` without an exit code: the run is over.
        let (code, _, sent, _) = run_after_creation(vec![Ok(response(
            200,
            &lines(&[
                r#"{"record":"server-result","exit-code":null,"stopped-by":"cancel","timed-out-by-server":false}"#,
            ]),
        ))]);
        assert_eq!(code, 2);
        assert_eq!(sent.len(), 2);
        // The server has no run: the lost run is not cancelled either, when the state says it.
        let (code, _, sent, _) = run_after_creation(vec![
            Ok(response(200, &lines(&[r#"{"line":"a"}"#]))),
            Ok(state("finished", "null", "\"queue-wait\"", 0)),
            Ok(response(200, "")),
        ]);
        assert_eq!(code, 2);
        assert_eq!(sent.len(), 4);
    }

    #[test]
    fn a_failure_in_json_mode_is_the_last_line_of_the_lines() {
        let directory = scratch();
        let image = directory.path().join("app.bin");
        fs::write(&image, b"x").unwrap();
        let arguments = RemoteArguments {
            json: true,
            ..arguments("http://lab", Some(&image))
        };
        // The failure is a line that is not JSON. The cancel of the run is answered.
        let mut script = run_responses("{\"line\":\"x\"}\nnot json\n");
        script.push(Ok(response(202, "")));
        let (code, printed, _, _) = run_with(&arguments, Some("t"), script);
        assert_eq!(code, 2);
        let out = printed.out();
        let last: Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
        assert_eq!(out.lines().next().unwrap(), r#"{"line":"x"}"#);
        assert_eq!(last["event"], "error");
        assert_eq!(printed.err(), "");
    }
}
