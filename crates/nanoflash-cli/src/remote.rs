//! `nanoflash run --remote`: runs an image on a board of a hardware test server.
//!
//! The command sends the image to the server with `POST <address>/targets/<name>/run`. The
//! server flashes a board, watches it and streams one JSON record per line. The command prints
//! the records as `nanoflash run` prints what it sees on a local board, and it exits with the
//! exit code that the last record, `server-result`, holds. `GET <address>/targets` lists the
//! targets of the server.
//!
//! Every request has the header `Authorization: Bearer <token>`. The token comes from the
//! environment variable `NANOFLASH_TOKEN`. A command-line argument would show the token to every
//! user of the machine.
//!
//! The functions of this module take the HTTP client and the sleep as parameters, so that the
//! tests need no socket and no wait. The tests of the command with a fake server are in
//! `tests/remote.rs`.

// `main_with` calls `command`. The wiring is a separate step.
#![allow(dead_code)]

mod client;

use crate::device::{FlashSummary, summary_text};
use crate::monitor::defmt::DefmtFrame;
use crate::monitor::lines::{MALFORMED_TEXT, Record, defmt_text, json_line};
use crate::output::{Mode, render};
use client::{Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

/// The environment variable that holds the token of the server.
pub const TOKEN_VARIABLE: &str = "NANOFLASH_TOKEN";

/// How long the command lets a run last when `--timeout` is absent. The server has its own
/// limit; this one only keeps a stuck connection from lasting for ever.
const DEFAULT_RUN_LIMIT: Duration = Duration::from_secs(60 * 60);
/// What the command adds to the time of the run. The response starts only after the server has
/// taken a board and flashed it, and the queue of the server can hold the request before that.
const RESPONSE_MARGIN: Duration = Duration::from_secs(5 * 60);
/// How long the list of the targets can take.
const LIST_LIMIT: Duration = Duration::from_secs(30);
/// The longest duration that an option takes: one week.
const MAXIMUM_DURATION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How many times the command sends a request that the server answers with 503. The option
/// `--queue-wait` bounds the time, and this bounds the count when `Retry-After` is 0.
const MAXIMUM_ATTEMPTS: u32 = 100;
/// How long the command waits before it sends again, when the server gives no `Retry-After`.
const DEFAULT_RETRY_WAIT: Duration = Duration::from_secs(5);
/// The longest record of the stream, in bytes.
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
    /// The text that ends the run when the output has it.
    pub until: Option<&'a str>,
    /// The texts that fail the run when the output has one of them.
    pub fail_on: &'a [String],
    /// The longest time of the run, such as `30s`.
    pub timeout: Option<&'a str>,
    /// The longest total time to wait for a place in a full queue, such as `5m`; by default no
    /// wait.
    pub queue_wait: Option<&'a str>,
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

/// Where the command prints, and what it knows of what it printed.
struct Printer<'a> {
    mode: Mode,
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
    /// Whether the last byte of standard output ended a line.
    at_line_start: bool,
}

impl<'a> Printer<'a> {
    fn new(mode: Mode, out: &'a mut dyn Write, err: &'a mut dyn Write) -> Self {
        Printer {
            mode,
            out,
            err,
            at_line_start: true,
        }
    }

    /// Writes `bytes` to standard output.
    fn write(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        match self.out.write_all(bytes).and_then(|()| self.out.flush()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::BrokenPipe => Err(Fault::closed()),
            Err(error) => Err(Fault::device(format!(
                "cannot write standard output: {error}"
            ))),
        }
    }

    /// Writes a line to standard error.
    fn note(&mut self, text: &str) {
        let _ = writeln!(self.err, "{text}");
    }

    /// Shows a line of the device. An incomplete line has no line ending, as in the monitor.
    fn device_line(&mut self, text: &str, complete: bool) -> Result<(), Fault> {
        let mut shown = text.to_string();
        if complete {
            shown.push('\n');
        }
        self.write(shown.as_bytes())?;
        if complete {
            self.at_line_start = true;
        } else if !text.is_empty() {
            self.at_line_start = false;
        }
        Ok(())
    }

    /// Shows `text`, which ends with a line ending, after a line break if a line is open, as the
    /// monitor shows a defmt frame.
    fn own_line(&mut self, text: &str) -> Result<(), Fault> {
        let mut shown = String::new();
        if !self.at_line_start {
            shown.push('\n');
        }
        shown.push_str(text);
        self.write(shown.as_bytes())?;
        self.at_line_start = true;
        Ok(())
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
                image.get("label")?.as_str()?.to_string(),
                image.get("size")?.as_u64()?,
            ))
        })
        .collect();
    Some(FlashSummary {
        board: report.get("board")?.as_str()?.to_string(),
        chip: chip.get("chip")?.as_str()?.to_string(),
        flash_size: chip.get("flash_size").and_then(Value::as_u64),
        secure_download_mode: chip
            .get("secure_download_mode")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        verified: report
            .get("verified")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        images,
    })
}

/// A target of the server.
#[derive(Debug, Serialize, Deserialize)]
struct Target {
    name: String,
    busy: bool,
}

/// Percent-encodes `text` for a path segment or a query value: every byte except the unreserved
/// characters of RFC 3986.
fn percent_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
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

/// A duration such as `500ms`, `30s`, `5m` or `1h`: a whole number and one unit. A duration is
/// at most one week.
fn parse_duration(text: &str) -> Option<Duration> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let (number, unit) = text.split_at(digits);
    let number: u64 = number.parse().ok()?;
    let duration = match unit {
        "ms" => Duration::from_millis(number),
        "s" => Duration::from_secs(number),
        "m" => Duration::from_secs(number.checked_mul(60)?),
        "h" => Duration::from_secs(number.checked_mul(3600)?),
        _ => return None,
    };
    (duration <= MAXIMUM_DURATION).then_some(duration)
}

/// The value of the duration option `flag`.
fn duration_option(flag: &str, text: &str, allow_zero: bool) -> Result<Duration, Fault> {
    match parse_duration(text) {
        Some(duration) if allow_zero || !duration.is_zero() => Ok(duration),
        _ => Err(Fault::input(format!(
            "{flag} needs a duration of at most 7 days, such as 500ms, 30s, 5m or 1h{}: got \"{text}\"",
            if allow_zero { "" } else { ", and not zero" }
        ))),
    }
}

/// The address of the request that runs `target`, with the end conditions as its query.
fn run_url(base: &str, arguments: &RemoteArguments<'_>, target: &str) -> String {
    let mut query = Vec::new();
    if let Some(text) = arguments.until {
        query.push(format!("until={}", percent_encode(text)));
    }
    for text in arguments.fail_on {
        query.push(format!("fail-on={}", percent_encode(text)));
    }
    if let Some(text) = arguments.timeout {
        query.push(format!("timeout={}", percent_encode(text)));
    }
    let mut url = format!("{base}/targets/{}/run", percent_encode(target));
    if !query.is_empty() {
        url.push('?');
        url.push_str(&query.join("&"));
    }
    url
}

/// How long the server asks the command to wait: the header `Retry-After` as a number of
/// seconds. The other form of the header, a date, is not read.
fn retry_wait(header: Option<&str>) -> Duration {
    header
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map_or(DEFAULT_RETRY_WAIT, Duration::from_secs)
}

/// The message of the body of an error response: the member `error` of a JSON object, else the
/// start of the text.
fn error_detail(body: impl Read) -> String {
    let mut bytes = Vec::new();
    let _ = body.take(MAXIMUM_BODY).read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes);
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text)
        && let Some(Value::String(message)) = map.get("error")
    {
        return message.clone();
    }
    let text: String = text.trim().chars().take(MAXIMUM_DETAIL).collect();
    if text.is_empty() {
        "the server gave no message".to_string()
    } else {
        text
    }
}

/// The failure of a response that is not a success: the status and the message of the server.
fn http_fault(response: Response) -> Fault {
    let status = response.status;
    let location = response.location.clone();
    let detail = error_detail(response.body);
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
        503 => (2, "the queue of the server is full".to_string()),
        500.. => (2, "the server failed".to_string()),
        _ => (1, "the server refused the request".to_string()),
    };
    Fault {
        code,
        class: if code == 1 { "input" } else { "device" },
        kind: "remote",
        status: Some(status),
        message: format!("{what} (HTTP {status}): {detail}"),
        silent: false,
    }
}

/// The failure to reach the server.
fn connection_fault(address: &str, message: &str) -> Fault {
    Fault::device(format!("cannot reach the server at {address}: {message}"))
}

/// Shows the records of the stream. Returns the exit code of the last record, `server-result`.
///
/// With JSON, each line is written as the server sent it. Without it, each record is shown as
/// the local command shows it. A stream that ends without `server-result` is a failure of the
/// connection or of the server: the command cannot tell whether the run ended.
fn stream(mut reader: impl BufRead, printer: &mut Printer<'_>) -> Result<u8, Fault> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let count = (&mut reader)
            .take(MAXIMUM_RECORD + 1)
            .read_until(b'\n', &mut line)
            .map_err(|error| {
                Fault::device(format!(
                    "the connection failed before the server sent its result: {error}"
                ))
            })?;
        if count == 0 {
            return Err(Fault::device(
                "the server closed the connection before it sent its result: the run may not have ended, check the server",
            ));
        }
        if line.len() as u64 > MAXIMUM_RECORD {
            return Err(Fault::device(format!(
                "the server sent a record of more than {MAXIMUM_RECORD} bytes"
            )));
        }
        let content = line.trim_ascii_end();
        if content.is_empty() {
            continue;
        }
        let record: Result<Value, _> = serde_json::from_slice(content);
        if printer.mode == Mode::JsonLines {
            let mut passed = content.to_vec();
            passed.push(b'\n');
            printer.write(&passed)?;
        }
        let record = record.map_err(|error| {
            Fault::device(format!("the server sent a line that is not JSON: {error}"))
        })?;
        if record.get("record").and_then(Value::as_str) == Some("server-result") {
            return result_code(&record, printer);
        }
        if printer.mode != Mode::JsonLines {
            printer.show(&record)?;
        }
    }
}

/// The exit code of the record `server-result`.
fn result_code(record: &Value, printer: &mut Printer<'_>) -> Result<u8, Fault> {
    let Some(code) = record.get("exit-code").and_then(Value::as_i64) else {
        return Err(Fault::device(
            "the result of the server has no exit-code, so the command cannot tell whether the run succeeded",
        ));
    };
    if record.get("timed-out-by-server").and_then(Value::as_bool) == Some(true)
        && printer.mode != Mode::JsonLines
    {
        printer.note("the server stopped the run at its time limit");
    }
    // A code that no exit status holds, such as -1 for a signal, is a failure.
    Ok(u8::try_from(code).unwrap_or(1))
}

/// The HTTP client and the sleep, as functions: the tests give others.
struct Services<'a> {
    /// The value of `NANOFLASH_TOKEN`, when it is set.
    token: Option<String>,
    send: &'a mut dyn FnMut(&Request<'_>) -> Result<Response, String>,
    sleep: &'a mut dyn FnMut(Duration),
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
        url: &url,
        token,
        body: None,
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
        let _ = writeln!(text, "{:<width$}  {state}", target.name);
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
    if !client::AVAILABLE {
        return Err(Fault::input(
            "this build of nanoflash has no remote mode: build it with the cargo feature \"remote\"",
        ));
    }
    let base = base_address(arguments.address)?;
    let token = bearer_token(services.token.as_deref())?;
    if arguments.list_targets {
        list_targets(&base, &token, services, printer, arguments.address)?;
        return Ok(0);
    }
    let target = arguments.target.filter(|name| !name.is_empty()).ok_or_else(|| {
        Fault::input(
            "--remote needs --target, the name of a target of the server: --list-targets prints the targets",
        )
    })?;
    let image_path = arguments
        .image
        .ok_or_else(|| Fault::input("--remote needs the image to run"))?;
    let timeout = arguments
        .timeout
        .map(|text| duration_option("--timeout", text, false))
        .transpose()?;
    let queue_wait = arguments
        .queue_wait
        .map(|text| duration_option("--queue-wait", text, true))
        .transpose()?
        .unwrap_or(Duration::ZERO);
    let image = std::fs::read(image_path)
        .map_err(|error| Fault::input(format!("cannot read {}: {error}", image_path.display())))?;
    let url = run_url(&base, arguments, target);
    let limit = timeout
        .unwrap_or(DEFAULT_RUN_LIMIT)
        .saturating_add(RESPONSE_MARGIN);
    let mut waited = Duration::ZERO;
    for _ in 0..MAXIMUM_ATTEMPTS {
        let response = (services.send)(&Request {
            url: &url,
            token: &token,
            body: Some(&image),
            limit,
        })
        .map_err(|message| connection_fault(arguments.address, &message))?;
        match response.status {
            200 => return stream(BufReader::new(response.body), printer),
            503 => {
                let wait = retry_wait(response.retry_after.as_deref());
                if waited.saturating_add(wait) > queue_wait {
                    return Err(http_fault(response));
                }
                printer.note(&format!(
                    "the queue of the server is full (HTTP 503): sending again in {} seconds, after {} of {} seconds of --queue-wait",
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
    match execute(arguments, services, &mut printer) {
        Ok(code) => code,
        Err(fault) => {
            printer.report(&fault);
            fault.code
        }
    }
}

/// `nanoflash run --remote`: runs the image on the server, or lists its targets. Prints on
/// standard output and standard error, and returns the exit code.
pub fn command(arguments: &RemoteArguments<'_>) -> ExitCode {
    let mut send = client::send;
    let mut sleep = std::thread::sleep;
    let mut services = Services {
        token: std::env::var(TOKEN_VARIABLE).ok(),
        send: &mut send,
        sleep: &mut sleep,
    };
    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    ExitCode::from(run(arguments, &mut services, &mut out, &mut err))
}
