//! The script of `--expect`: the format of its file and the state machine that runs it.
//!
//! A script is a list of steps that run in order, each one when the step before it is done:
//!
//! ```text
//! # A comment. A directive has a keyword and quoted texts.
//! timeout 30s                       # the time limit of the steps that follow (default 10s)
//! quiet 500ms                       # the quiet time of the `answer` steps that follow (default 500ms)
//! expect 'login: '                  # wait for a regular expression
//! send "root\r"                     # send bytes
//! expect 'Password: ' timeout 5s    # a time limit for this step only
//! answer 'login: ' send "root\r"    # wait for a quiet device, then answer the last prompt
//! ```
//!
//! A text in double quotes has escapes (`\n`, `\r`, `\t`, `\e`, `\0`, `\\`, `\"`, `\xNN`). A text in
//! single quotes has none, so a regular expression is easy to write in it. The [`Driver`] runs
//! the steps over the rules of `nanoflash::session::Receiver`, the same rules as the library.

use super::end::{format_duration, parse_duration};
use nanoflash::session::{self, DEFAULT_BUFFER_LIMIT, Pattern, Receiver};
use std::time::Duration;

/// The time limit of a step that has no other, and the value of `timeout` before a `timeout`
/// directive.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// The quiet time of an `answer` step that has no other.
pub const DEFAULT_QUIET: Duration = Duration::from_millis(500);
/// The largest script file, in bytes.
pub const MAXIMUM_FILE: usize = 1024 * 1024;
/// The most steps in a script.
pub const MAXIMUM_STEPS: usize = 10_000;
/// The most bytes that one `send` or `answer` step sends.
pub const MAXIMUM_SEND: usize = 64 * 1024;

/// What a step does.
#[derive(Debug, Clone)]
pub enum Action {
    /// Send these bytes.
    Send(Vec<u8>),
    /// Wait until the pattern matches the text of the device.
    Expect(Pattern),
    /// Wait until the device is quiet for `quiet`, then send `answer` if the last text of the
    /// device is a prompt that `prompt` matches.
    Answer {
        prompt: Pattern,
        answer: Vec<u8>,
        quiet: Duration,
    },
}

/// One step of a script.
#[derive(Debug, Clone)]
pub struct Step {
    /// The line of the file that holds the step, from 1.
    pub line: usize,
    pub action: Action,
    /// The time limit of the step, counted from the moment that the step starts.
    pub timeout: Duration,
}

/// A parsed script.
#[derive(Debug, Clone)]
pub struct Script {
    pub steps: Vec<Step>,
}

/// The text `bytes` as a note shows it.
fn shown(text: &str) -> String {
    format!("{text:?}")
}

impl Step {
    /// What the step does, for a message: `expect "login: "`.
    pub fn describe(&self) -> String {
        match &self.action {
            Action::Send(bytes) => format!("send ({} bytes)", bytes.len()),
            Action::Expect(pattern) => format!("expect {}", shown(pattern.as_str())),
            Action::Answer { prompt, .. } => format!("answer {}", shown(prompt.as_str())),
        }
    }

    /// The pattern that the step waits for, if it waits for one.
    pub fn pattern(&self) -> Option<&str> {
        match &self.action {
            Action::Send(_) => None,
            Action::Expect(pattern) => Some(pattern.as_str()),
            Action::Answer { prompt, .. } => Some(prompt.as_str()),
        }
    }
}

/// A token of a line.
#[derive(Debug, PartialEq, Eq)]
enum Token {
    /// A word without quotes: a keyword or a duration.
    Word(String),
    /// A text in quotes, with its escapes resolved.
    Text(Vec<u8>),
}

fn unescape(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            let mut buffer = [0u8; 4];
            bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            continue;
        }
        let Some(escape) = characters.next() else {
            return Err("a text ends with a backslash".to_string());
        };
        match escape {
            'n' => bytes.push(b'\n'),
            'r' => bytes.push(b'\r'),
            't' => bytes.push(b'\t'),
            'e' => bytes.push(0x1b),
            '0' => bytes.push(0),
            '\\' => bytes.push(b'\\'),
            '"' => bytes.push(b'"'),
            'x' => {
                let digits: String = characters.by_ref().take(2).collect();
                let value = (digits.len() == 2 && digits.chars().all(|c| c.is_ascii_hexdigit()))
                    .then(|| u8::from_str_radix(&digits, 16).ok())
                    .flatten()
                    .ok_or_else(|| {
                        format!("\\x needs two hexadecimal digits, found \"\\x{digits}\"")
                    })?;
                bytes.push(value);
            }
            other => {
                return Err(format!(
                    "unknown escape \"\\{other}\" in a text with double quotes: write \\\\ for a backslash, or use single quotes, which have no escapes"
                ));
            }
        }
    }
    Ok(bytes)
}

/// Splits a line into tokens. A `#` outside quotes starts a comment.
fn tokenize(line: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut characters = line.char_indices().peekable();
    while let Some(&(start, character)) = characters.peek() {
        if character.is_whitespace() {
            characters.next();
        } else if character == '#' {
            break;
        } else if character == '"' || character == '\'' {
            characters.next();
            let mut end = None;
            let mut escaped = false;
            for (index, next) in characters.by_ref() {
                if character == '"' && escaped {
                    escaped = false;
                } else if character == '"' && next == '\\' {
                    escaped = true;
                } else if next == character {
                    end = Some(index);
                    break;
                }
            }
            let end = end.ok_or_else(|| {
                format!("a text that starts with {character} has no closing {character}")
            })?;
            let body = line.get(start + 1..end).unwrap_or_default();
            tokens.push(Token::Text(if character == '"' {
                unescape(body)?
            } else {
                body.as_bytes().to_vec()
            }));
        } else {
            let mut word = String::new();
            while let Some(&(_, next)) = characters.peek() {
                if next.is_whitespace() || next == '"' || next == '\'' || next == '#' {
                    break;
                }
                word.push(next);
                characters.next();
            }
            tokens.push(Token::Word(word));
        }
    }
    Ok(tokens)
}

/// The text of a token that has to be text: `what` names what the directive needs.
fn text_of(token: Option<&Token>, what: &str) -> Result<Vec<u8>, String> {
    match token {
        Some(Token::Text(bytes)) => Ok(bytes.clone()),
        _ => Err(format!("{what} needs a text in quotes")),
    }
}

fn pattern_of(bytes: Vec<u8>, what: &str) -> Result<Pattern, String> {
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("{what} is not valid UTF-8: a regular expression is text"))?;
    Pattern::new(&text).map_err(|error| error.to_string())
}

fn duration_of(token: Option<&Token>, what: &str) -> Result<Duration, String> {
    match token {
        Some(Token::Word(word)) => {
            parse_duration(word).map_err(|message| format!("{what}: {message}"))
        }
        _ => Err(format!("{what} needs a duration such as 5s or 500ms")),
    }
}

/// The options after the texts of a step: `timeout 5s` and, for `answer`, `quiet 200ms`.
fn options(
    tokens: &[Token],
    allow_quiet: bool,
) -> Result<(Option<Duration>, Option<Duration>), String> {
    let (mut timeout, mut quiet) = (None, None);
    let mut position = 0;
    while let Some(token) = tokens.get(position) {
        let value = tokens.get(position + 1);
        match token {
            Token::Word(word) if word == "timeout" && timeout.is_none() => {
                timeout = Some(duration_of(value, "timeout")?);
            }
            Token::Word(word) if word == "quiet" && allow_quiet && quiet.is_none() => {
                quiet = Some(duration_of(value, "quiet")?);
            }
            Token::Word(word) => {
                return Err(format!(
                    "unexpected \"{word}\": a step takes {} once each",
                    if allow_quiet {
                        "timeout and quiet"
                    } else {
                        "timeout"
                    }
                ));
            }
            Token::Text(_) => return Err("unexpected text after the step".to_string()),
        }
        position += 2;
    }
    Ok((timeout, quiet))
}

/// Reads a script. An error names the line.
pub fn parse(text: &str) -> Result<Script, String> {
    if text.len() > MAXIMUM_FILE {
        return Err(format!(
            "the script has {} bytes: the limit is {MAXIMUM_FILE}",
            text.len()
        ));
    }
    let mut steps = Vec::new();
    let mut timeout = DEFAULT_TIMEOUT;
    let mut quiet = DEFAULT_QUIET;
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let at = |message: String| format!("line {number}: {message}");
        let tokens = tokenize(line).map_err(&at)?;
        let Some((Token::Word(keyword), rest)) = tokens.split_first() else {
            if tokens.is_empty() {
                continue;
            }
            return Err(at(
                "a line starts with a keyword: timeout, quiet, send, expect or answer".to_string(),
            ));
        };
        let action = match keyword.as_str() {
            "timeout" | "quiet" => {
                let [value] = rest else {
                    return Err(at(format!("{keyword} needs one duration")));
                };
                let duration = duration_of(Some(value), keyword).map_err(&at)?;
                if keyword == "timeout" {
                    timeout = duration;
                } else {
                    quiet = duration;
                }
                continue;
            }
            "send" => {
                let [text] = rest else {
                    return Err(at("send needs one text in quotes".to_string()));
                };
                let bytes = text_of(Some(text), "send").map_err(&at)?;
                if bytes.len() > MAXIMUM_SEND {
                    return Err(at(format!(
                        "send has {} bytes: the limit is {MAXIMUM_SEND}",
                        bytes.len()
                    )));
                }
                (Action::Send(bytes), None)
            }
            "expect" => {
                let pattern =
                    pattern_of(text_of(rest.first(), "expect").map_err(&at)?, "the pattern")
                        .map_err(&at)?;
                let (own_timeout, _) =
                    options(rest.get(1..).unwrap_or_default(), false).map_err(&at)?;
                (Action::Expect(pattern), own_timeout)
            }
            "answer" => {
                let prompt =
                    pattern_of(text_of(rest.first(), "answer").map_err(&at)?, "the prompt")
                        .map_err(&at)?;
                if !matches!(rest.get(1), Some(Token::Word(word)) if word == "send") {
                    return Err(at("answer needs a prompt, then send and the answer, such as: answer 'login: ' send \"root\\r\"".to_string()));
                }
                let answer = text_of(rest.get(2), "the answer after send").map_err(&at)?;
                if answer.len() > MAXIMUM_SEND {
                    return Err(at(format!(
                        "the answer has {} bytes: the limit is {MAXIMUM_SEND}",
                        answer.len()
                    )));
                }
                let (own_timeout, own_quiet) =
                    options(rest.get(3..).unwrap_or_default(), true).map_err(&at)?;
                let quiet = own_quiet.unwrap_or(quiet);
                let limit = own_timeout.unwrap_or(timeout);
                if quiet >= limit {
                    return Err(at(format!(
                        "the quiet time ({}) of answer must be shorter than its time limit ({}): the step could almost never succeed",
                        format_duration(quiet),
                        format_duration(limit)
                    )));
                }
                (
                    Action::Answer {
                        prompt,
                        answer,
                        quiet,
                    },
                    own_timeout,
                )
            }
            other => {
                return Err(at(format!(
                    "unknown keyword \"{other}\": use timeout, quiet, send, expect or answer"
                )));
            }
        };
        if steps.len() >= MAXIMUM_STEPS {
            return Err(at(format!(
                "the script has more than {MAXIMUM_STEPS} steps"
            )));
        }
        steps.push(Step {
            line: number,
            action: action.0,
            timeout: action.1.unwrap_or(timeout),
        });
    }
    if steps.is_empty() {
        return Err("the script has no step: add send, expect or answer".to_string());
    }
    Ok(Script { steps })
}

/// Why a script did not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// The step did not finish within its own time limit.
    Step,
    /// The time limit of the whole run (`--timeout`) passed during the step.
    Run(Duration),
    /// A replayed session ended during the step.
    ReplayEnd,
}

impl Cause {
    /// The word of the cause in the JSON record.
    pub fn word(&self) -> &'static str {
        match self {
            Cause::Step => "step-limit",
            Cause::Run(_) => "run-limit",
            Cause::ReplayEnd => "replay-end",
        }
    }
}

/// A script that did not finish, and where it stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    /// The number of the step, from 1.
    pub step: usize,
    /// The number of steps of the script.
    pub steps: usize,
    /// The line of the script file that holds the step, from 1.
    pub line: usize,
    /// What the step does: `expect "login: "`.
    pub action: String,
    /// The pattern that the step waited for, if it waited for one.
    pub pattern: Option<String>,
    /// The time limit of the step.
    pub limit: Duration,
    pub cause: Cause,
    /// The end of the text that was received and not matched.
    pub received: String,
}

impl Stopped {
    /// The sentence that tells what happened, for a note.
    pub fn sentence(&self) -> String {
        let place = format!(
            "step {} of {} (line {}, {})",
            self.step, self.steps, self.line, self.action
        );
        let received = if self.received.is_empty() {
            "no text was received since the last match".to_string()
        } else {
            format!(
                "the text received since the last match was {:?}",
                self.received
            )
        };
        match &self.cause {
            Cause::Step => format!(
                "{place} did not finish within {}; {received}",
                format_duration(self.limit)
            ),
            Cause::Run(limit) => format!(
                "the time limit of {} passed during {place}; {received}",
                format_duration(*limit)
            ),
            Cause::ReplayEnd => format!("the replay ended during {place}; {received}"),
        }
    }
}

/// What the driver wants after a poll.
#[derive(Debug, PartialEq, Eq)]
pub enum Poll {
    /// Nothing yet: wait for more text or more time.
    Wait,
    /// Send the bytes of step `step` (from 1). Call [`Driver::sent`] after they are written, then
    /// poll again. Until then, a poll gives the same step.
    Send { step: usize, bytes: Vec<u8> },
    /// Every step is done.
    Passed,
    /// A step ran out of time.
    TimedOut(Box<Stopped>),
}

/// Runs a script over the text of a device. It does no input or output and reads no clock: the
/// caller gives the bytes and the time.
///
/// The caller reads the device and tells the driver about each read: [`Driver::received`] for a
/// read with data and [`Driver::idle`] for a read with no data. An `answer` step sends only after
/// a read with no data, when the quiet time passed since the latest of the start of the step, the
/// last send and the last byte. So text that waits in the port is read first.
pub struct Driver<'a> {
    steps: &'a [Step],
    /// The step that runs, from 0.
    index: usize,
    /// When the step that runs started.
    started: Duration,
    /// Whether the last read of the device returned no data.
    drained: bool,
    receiver: Receiver,
}

impl<'a> Driver<'a> {
    /// A driver for `script` that starts at `now`.
    pub fn new(script: &'a Script, now: Duration) -> Self {
        Driver {
            steps: &script.steps,
            index: 0,
            started: now,
            drained: false,
            receiver: Receiver::new(DEFAULT_BUFFER_LIMIT, now),
        }
    }

    /// Gives the driver the bytes of a read that returned data, at `now`. The bytes can be empty,
    /// when the read held no text for the script: the device is not quiet all the same.
    pub fn received(&mut self, bytes: &[u8], now: Duration) -> Result<(), session::Error> {
        self.drained = false;
        self.receiver.restart_quiet(now);
        self.receiver.push(bytes, now)
    }

    /// Tells the driver that a read returned no data.
    pub fn idle(&mut self) {
        self.drained = true;
    }

    /// The step that gave `Poll::Send` wrote its bytes at `now`.
    pub fn sent(&mut self, now: Duration) {
        self.advance(now);
    }

    /// The device came back at `now`. The text and the quiet time of the old connection are
    /// discarded. The step that runs stays, and its time limit counts from its start.
    pub fn reconnected(&mut self, now: Duration) {
        self.drained = false;
        self.receiver.clear();
        self.receiver.restart_quiet(now);
    }

    fn advance(&mut self, now: Duration) {
        self.index += 1;
        self.started = now;
        self.drained = false;
        self.receiver.restart_quiet(now);
    }

    /// Runs the steps that can run at `now`. It returns when a step must wait, sends bytes, ends
    /// the script or runs out of time. After `Poll::Send`, call [`Driver::sent`], then poll again.
    pub fn poll(&mut self, now: Duration) -> Poll {
        loop {
            let Some(step) = self.steps.get(self.index) else {
                return Poll::Passed;
            };
            match &step.action {
                Action::Send(bytes) => {
                    return Poll::Send {
                        step: self.index.saturating_add(1),
                        bytes: bytes.clone(),
                    };
                }
                Action::Expect(pattern) => {
                    if self.receiver.find(pattern).is_some() {
                        self.advance(now);
                        continue;
                    }
                }
                Action::Answer {
                    prompt,
                    answer,
                    quiet,
                } => {
                    if self.drained && self.receiver.prompt(prompt, *quiet, now).is_some() {
                        return Poll::Send {
                            step: self.index.saturating_add(1),
                            bytes: answer.clone(),
                        };
                    }
                }
            }
            if now.saturating_sub(self.started) >= step.timeout {
                return Poll::TimedOut(Box::new(self.stopped(Cause::Step)));
            }
            return Poll::Wait;
        }
    }

    /// Where the script stands, with `cause` as the reason that it stops.
    pub fn stopped(&self, cause: Cause) -> Stopped {
        let step = self
            .steps
            .get(self.index.min(self.steps.len().saturating_sub(1)));
        Stopped {
            step: self.index.saturating_add(1).min(self.steps.len()),
            steps: self.steps.len(),
            line: step.map_or(0, |step| step.line),
            action: step.map(Step::describe).unwrap_or_default(),
            pattern: step.and_then(Step::pattern).map(String::from),
            limit: step.map_or(Duration::ZERO, |step| step.timeout),
            cause,
            received: self.receiver.excerpt(),
        }
    }
}
