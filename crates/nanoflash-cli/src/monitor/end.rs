//! The end conditions of a monitor: the texts that end a run, the time limit, and the result.
//!
//! A run on a device has no exit signal of its own, so its end comes from the output and from a
//! time limit. The conditions are:
//!
//! - `until`: the run passes when a line contains this text;
//! - `fail_on`: the run fails when a line contains one of these texts;
//! - `timeout`: the time limit of the monitor.
//!
//! A line is a line of text of the device, or a defmt record as [`defmt_summary`] writes it. A
//! text is a plain substring. `fail_on` is checked before `until` on the same line.

use super::lines::Line;
use super::script::{self, Script, Stopped};
use crate::output::Failure;
use nanoflash::native::SystemClock;
use nanoflash::transport::Clock;
use std::fmt;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

/// The exit code of a run that failed because a line contained a `fail_on` text.
pub const EXIT_FAILED: u8 = 4;
/// The exit code of a run whose time limit passed before its `until` text appeared.
pub const EXIT_TIMED_OUT: u8 = 5;
/// The exit code of a run that the user, a signal or a closed pipe stopped before it was complete.
pub const EXIT_INTERRUPTED: u8 = 6;

/// The text of a line that ended a run and the line itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The text of `until` or `fail_on` that the line contains.
    pub text: String,
    /// The line, without its line ending.
    pub line: String,
}

/// How a monitor ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// No end condition was given, and the user quit or a replayed session ended.
    Stopped,
    /// The run passed: a line contained the `until` text, or the time limit passed with a port
    /// open and no `until` text.
    Passed(Option<Found>),
    /// A line contained a `fail_on` text.
    Failed(Found),
    /// The time limit passed before the `until` text appeared.
    TimedOut,
    /// As `Passed(None)`, for a replayed session that was used up before the time limit. Only
    /// the tests replay a session.
    PassedAtReplayEnd,
    /// As `TimedOut`, for a replayed session that was used up before the time limit.
    TimedOutAtReplayEnd,
    /// The user, a signal or a closed pipe stopped a run that had end conditions.
    Interrupted,
    /// Every step of the script of `--expect` finished.
    ScriptPassed,
    /// A step of the script did not finish: its time limit, the time limit of the run or the end
    /// of a replayed session came first.
    ScriptStopped(Box<Stopped>),
}

impl Ending {
    /// The word of the result in the JSON record, `None` when there is no result to report.
    pub fn result(&self) -> Option<&'static str> {
        match self {
            Ending::Stopped => None,
            Ending::Passed(_) | Ending::PassedAtReplayEnd | Ending::ScriptPassed => Some("passed"),
            Ending::Failed(_) => Some("failed"),
            Ending::TimedOut | Ending::TimedOutAtReplayEnd | Ending::ScriptStopped(_) => {
                Some("timed-out")
            }
            Ending::Interrupted => Some("interrupted"),
        }
    }

    /// Where the script stopped, if it did.
    pub fn stopped(&self) -> Option<&Stopped> {
        match self {
            Ending::ScriptStopped(stopped) => Some(stopped),
            _ => None,
        }
    }

    /// The text and the line that decided the result, if a line did.
    pub fn found(&self) -> Option<&Found> {
        match self {
            Ending::Passed(found) => found.as_ref(),
            Ending::Failed(found) => Some(found),
            _ => None,
        }
    }

    /// The exit code of the command.
    pub fn exit_code(&self) -> u8 {
        match self {
            Ending::Stopped
            | Ending::Passed(_)
            | Ending::PassedAtReplayEnd
            | Ending::ScriptPassed => 0,
            Ending::Failed(_) => EXIT_FAILED,
            Ending::TimedOut | Ending::TimedOutAtReplayEnd | Ending::ScriptStopped(_) => {
                EXIT_TIMED_OUT
            }
            Ending::Interrupted => EXIT_INTERRUPTED,
        }
    }

    /// `Ok` when the exit code is 0. Else a failure that prints nothing, because the monitor
    /// already printed the result.
    pub fn check(&self) -> Result<(), Failure> {
        match self.exit_code() {
            0 => Ok(()),
            code => Err(Failure::Ended { code }),
        }
    }
}

/// The end conditions of a monitor.
#[derive(Clone)]
pub struct EndConditions {
    /// The run passes when a line contains this text.
    pub until: Option<String>,
    /// The run fails when a line contains one of these texts.
    pub fail_on: Vec<String>,
    /// The time limit, counted from the start of the monitor.
    pub timeout: Option<Duration>,
    /// The script of `--expect`. The run passes when the script finishes. A step that does not
    /// finish in its time limit ends the run with the exit code of a time limit.
    pub script: Option<Script>,
    /// Where the monitor reads the time.
    pub clock: Rc<dyn Clock>,
}

impl fmt::Debug for EndConditions {
    /// The clock has no useful text.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EndConditions")
            .field("until", &self.until)
            .field("fail_on", &self.fail_on)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl Default for EndConditions {
    /// No end condition: the monitor runs until the user quits.
    fn default() -> Self {
        EndConditions {
            until: None,
            fail_on: Vec::new(),
            timeout: None,
            script: None,
            clock: Rc::new(SystemClock::new()),
        }
    }
}

/// The end conditions as the user wrote them.
#[derive(Debug, Clone, Copy, Default)]
pub struct EndArguments<'a> {
    /// `--until`.
    pub until: Option<&'a str>,
    /// `--fail-on`, once for each text.
    pub fail_on: &'a [String],
    /// `--timeout`.
    pub timeout: Option<&'a str>,
}

impl EndConditions {
    /// Checks the arguments. Call it before a device is touched.
    pub fn from_arguments(arguments: EndArguments<'_>) -> Result<EndConditions, Failure> {
        let input = |message: String| Failure::Input(message);
        if arguments.until == Some("") {
            return Err(input(
                "--until needs a text: an empty text matches every line".to_string(),
            ));
        }
        if arguments.fail_on.iter().any(String::is_empty) {
            return Err(input(
                "--fail-on needs a text: an empty text matches every line".to_string(),
            ));
        }
        let timeout = arguments
            .timeout
            .map(|text| {
                parse_duration(text).map_err(|message| input(format!("--timeout: {message}")))
            })
            .transpose()?;
        Ok(EndConditions {
            until: arguments.until.map(String::from),
            fail_on: arguments.fail_on.to_vec(),
            timeout,
            script: None,
            clock: Rc::new(SystemClock::new()),
        })
    }

    /// Adds the script of `--expect`, read from `path`. Call it before a device is touched.
    pub fn with_script(mut self, path: Option<&Path>) -> Result<EndConditions, Failure> {
        let Some(path) = path else {
            return Ok(self);
        };
        if self.until.is_some() {
            return Err(Failure::Input(
                "--expect and --until cannot be used together: the script decides when the run passes"
                    .to_string(),
            ));
        }
        self.script = Some(read_script(path)?);
        Ok(self)
    }

    /// Whether the user gave an end condition.
    pub fn is_set(&self) -> bool {
        self.until.is_some()
            || !self.fail_on.is_empty()
            || self.timeout.is_some()
            || self.script.is_some()
    }

    /// Whether a line has to be checked.
    pub fn watches_lines(&self) -> bool {
        self.until.is_some() || !self.fail_on.is_empty()
    }

    /// The ending when the user, a signal or a closed pipe stops the monitor. With end
    /// conditions, a stop is never a pass: a pass needs evidence, which is an `until` line or
    /// the whole time limit with a device. A supervisor that kills the command, a dropped
    /// terminal and a closed pipe look like a quit, and none of them says that the firmware
    /// is good.
    pub fn quit(&self) -> Ending {
        if self.is_set() {
            Ending::Interrupted
        } else {
            Ending::Stopped
        }
    }

    /// The ending when the time limit passes while a port is open: a failure if the run needed
    /// its `until` text, a pass if it only had to stay free of the `fail_on` texts.
    pub fn time_limit(&self) -> Ending {
        if self.until.is_some() {
            Ending::TimedOut
        } else {
            Ending::Passed(None)
        }
    }

    /// The ending when a replayed session is used up. The session is the whole life of the
    /// device, so it counts as the end of the time. The result says that the replay ended, not
    /// that the time limit passed.
    pub fn replay_end(&self) -> Ending {
        if !self.is_set() {
            Ending::Stopped
        } else if self.until.is_some() {
            Ending::TimedOutAtReplayEnd
        } else {
            Ending::PassedAtReplayEnd
        }
    }

    /// The note for standard error that tells the result.
    pub fn describe(&self, ending: &Ending) -> String {
        let limit = self.timeout.map(format_duration);
        match ending {
            Ending::Stopped => "result: stopped".to_string(),
            Ending::Passed(Some(found)) => format!("result: passed, found \"{}\"", found.text),
            Ending::Passed(None) => match limit {
                Some(limit) => format!("result: passed, the time limit of {limit} passed"),
                None => "result: passed, the run ended without a failure text".to_string(),
            },
            Ending::PassedAtReplayEnd => "result: passed, the replay ended".to_string(),
            Ending::TimedOutAtReplayEnd => format!(
                "result: timed-out, did not find \"{}\" before the replay ended",
                self.until.as_deref().unwrap_or_default()
            ),
            Ending::Failed(found) => format!("result: failed, found \"{}\"", found.text),
            Ending::TimedOut => format!(
                "result: timed-out, did not find \"{}\"{}",
                self.until.as_deref().unwrap_or_default(),
                limit.map_or_else(String::new, |limit| format!(" within {limit}"))
            ),
            Ending::Interrupted => "result: interrupted, the run was not complete".to_string(),
            Ending::ScriptPassed => "result: passed, the script finished".to_string(),
            Ending::ScriptStopped(stopped) => format!("result: timed-out, {}", stopped.sentence()),
        }
    }
}

/// Reads and checks the script file of `--expect`.
fn read_script(path: &Path) -> Result<Script, Failure> {
    let size = std::fs::metadata(path)
        .map_err(|error| {
            Failure::Input(format!("--expect: cannot read {}: {error}", path.display()))
        })?
        .len();
    if size > script::MAXIMUM_FILE as u64 {
        return Err(Failure::Input(format!(
            "--expect: {} has {size} bytes: the limit is {}",
            path.display(),
            script::MAXIMUM_FILE
        )));
    }
    let text = std::fs::read_to_string(path).map_err(|error| {
        Failure::Input(format!("--expect: cannot read {}: {error}", path.display()))
    })?;
    script::parse(&text)
        .map_err(|message| Failure::Input(format!("--expect: {}: {message}", path.display())))
}

/// The time of the monitor, from its start to its limit.
pub struct Timer<'a> {
    clock: &'a dyn Clock,
    started: Duration,
    limit: Option<Duration>,
}

impl<'a> Timer<'a> {
    /// Starts counting now.
    pub fn start(end: &'a EndConditions) -> Self {
        Timer {
            clock: &*end.clock,
            started: end.clock.now(),
            limit: end.timeout,
        }
    }

    /// Whether the time limit passed. Always `false` without a time limit.
    pub fn expired(&self) -> bool {
        self.limit
            .is_some_and(|limit| self.clock.now().saturating_sub(self.started) >= limit)
    }
}

/// What a match decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// A line contained the `until` text.
    Passed(Found),
    /// A line contained a `fail_on` text.
    Failed(Found),
}

impl From<Decision> for Ending {
    fn from(decision: Decision) -> Ending {
        match decision {
            Decision::Passed(found) => Ending::Passed(Some(found)),
            Decision::Failed(found) => Ending::Failed(found),
        }
    }
}

/// Checks the lines of a device against the end conditions. It keeps the first decision.
#[derive(Debug)]
pub struct Matcher {
    until: Option<String>,
    fail_on: Vec<String>,
    decision: Option<Decision>,
}

impl Matcher {
    /// A matcher for `end`.
    pub fn new(end: &EndConditions) -> Self {
        Matcher {
            until: end.until.clone(),
            fail_on: end.fail_on.clone(),
            decision: None,
        }
    }

    /// Checks one line of text: the `fail_on` texts in the order given, then `until`.
    pub fn check(&mut self, text: &str) {
        if self.decision.is_some() {
            return;
        }
        let found = |matched: &str| Found {
            text: matched.to_string(),
            line: text.to_string(),
        };
        if let Some(matched) = self
            .fail_on
            .iter()
            .find(|candidate| text.contains(candidate.as_str()))
        {
            self.decision = Some(Decision::Failed(found(matched)));
        } else if let Some(matched) = self.until.as_deref().filter(|until| text.contains(until)) {
            self.decision = Some(Decision::Passed(found(matched)));
        }
    }

    /// Checks a line of the splitter.
    pub fn check_line(&mut self, line: &Line) {
        self.check(&line.text);
    }

    /// The decision, once a line made one.
    pub fn decision(&self) -> Option<&Decision> {
        self.decision.as_ref()
    }

    /// Takes the decision.
    pub fn take_decision(&mut self) -> Option<Decision> {
        self.decision.take()
    }
}

/// The units of a duration and their length in milliseconds.
const UNITS: [(&str, u64); 4] = [("ms", 1), ("s", 1000), ("m", 60_000), ("h", 3_600_000)];

/// The longest time limit, in milliseconds: 7 days.
const MAXIMUM_MILLISECONDS: u64 = 7 * 24 * 3_600_000;

/// Reads a duration: an integer and a unit, `ms`, `s`, `m` or `h`, such as `500ms`, `30s` or
/// `2m`. A space may separate the number from the unit. The duration must not be zero and must
/// not be longer than 7 days. This is the one parser of the durations of the command.
pub(crate) fn parse_duration(text: &str) -> Result<Duration, String> {
    let trimmed = text.trim();
    let split = trimmed
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (digits, unit) = trimmed.split_at(split);
    let unit = unit.trim_start();
    let hint = "write an integer and a unit (ms, s, m or h), such as 30s or 2m";
    let number: u64 = match digits.parse() {
        Ok(number) => number,
        Err(_) => return Err(format!("\"{text}\" is not a duration: {hint}")),
    };
    if unit.starts_with('.') || unit.starts_with(',') {
        return Err(format!("\"{text}\" is not an integer: {hint}"));
    }
    let (_, milliseconds) = UNITS
        .iter()
        .find(|(name, _)| *name == unit)
        .ok_or_else(|| format!("\"{text}\" has no known unit: {hint}"))?;
    let total = number
        .checked_mul(*milliseconds)
        .ok_or_else(|| format!("\"{text}\" is too long"))?;
    if total == 0 {
        return Err(format!("\"{text}\" is zero: the time limit must be longer"));
    }
    if total > MAXIMUM_MILLISECONDS {
        return Err(format!("\"{text}\" is longer than 7 days"));
    }
    Ok(Duration::from_millis(total))
}

/// A duration for a note: whole seconds when it has no fraction, else milliseconds.
pub fn format_duration(duration: Duration) -> String {
    let milliseconds = duration.as_millis();
    if milliseconds.is_multiple_of(1000) {
        format!("{} s", milliseconds / 1000)
    } else {
        format!("{milliseconds} ms")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conditions(until: Option<&str>, fail_on: &[&str], timeout: Option<u64>) -> EndConditions {
        EndConditions {
            until: until.map(String::from),
            fail_on: fail_on.iter().map(ToString::to_string).collect(),
            timeout: timeout.map(Duration::from_secs),
            script: None,
            clock: Rc::new(SystemClock::new()),
        }
    }

    #[test]
    fn durations_have_a_unit() {
        assert_eq!(parse_duration("30s"), Ok(Duration::from_secs(30)));
        assert_eq!(parse_duration("2m"), Ok(Duration::from_secs(120)));
        assert_eq!(parse_duration("1h"), Ok(Duration::from_secs(3600)));
        assert_eq!(parse_duration("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(parse_duration(" 10 s "), Ok(Duration::from_secs(10)));
        for bad in [
            "",
            "s",
            "30",
            "30x",
            "1.5s",
            "-1s",
            "0s",
            "0ms",
            "99999999999999999999s",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
        assert!(parse_duration("18446744073709551615h").is_err());
    }

    #[test]
    fn durations_have_a_maximum_of_7_days() {
        assert_eq!(
            parse_duration("168h"),
            Ok(Duration::from_secs(7 * 24 * 3600))
        );
        assert_eq!(
            parse_duration("10080m"),
            Ok(Duration::from_secs(7 * 24 * 3600))
        );
        let error = parse_duration("169h").unwrap_err();
        assert!(error.contains("longer than 7 days"), "{error}");
        assert!(parse_duration("604800001ms").is_err());
    }

    #[test]
    fn a_fraction_is_not_an_integer() {
        for text in ["1.5s", "0.5s", "2,5m"] {
            let error = parse_duration(text).unwrap_err();
            assert!(error.contains("is not an integer"), "{text}: {error}");
        }
        let error = parse_duration("soon").unwrap_err();
        assert!(error.contains("is not a duration"), "{error}");
    }

    #[test]
    fn durations_print_for_a_note() {
        assert_eq!(format_duration(Duration::from_secs(60)), "60 s");
        assert_eq!(format_duration(Duration::from_millis(1500)), "1500 ms");
    }

    #[test]
    fn empty_texts_are_refused() {
        let empty = [String::new()];
        let arguments = EndArguments {
            fail_on: &empty,
            ..EndArguments::default()
        };
        assert!(matches!(
            EndConditions::from_arguments(arguments),
            Err(Failure::Input(message)) if message.contains("--fail-on")
        ));
        let arguments = EndArguments {
            until: Some(""),
            ..EndArguments::default()
        };
        assert!(matches!(
            EndConditions::from_arguments(arguments),
            Err(Failure::Input(message)) if message.contains("--until")
        ));
        let arguments = EndArguments {
            timeout: Some("soon"),
            ..EndArguments::default()
        };
        assert!(matches!(
            EndConditions::from_arguments(arguments),
            Err(Failure::Input(message)) if message.starts_with("--timeout:")
        ));
    }

    #[test]
    fn fail_on_comes_before_until_on_a_line() {
        let mut matcher = Matcher::new(&conditions(Some("done"), &["panicked", "error"], None));
        matcher.check("test done after the error");
        let Some(Decision::Failed(found)) = matcher.decision() else {
            panic!("{:?}", matcher.decision());
        };
        assert_eq!(found.text, "error");
        // The first decision stays.
        matcher.check("done");
        assert!(matches!(matcher.decision(), Some(Decision::Failed(_))));
    }

    #[test]
    fn until_passes() {
        let mut matcher = Matcher::new(&conditions(Some("all tests passed"), &["panicked"], None));
        matcher.check("running");
        assert_eq!(matcher.decision(), None);
        matcher.check("result: all tests passed (3)");
        assert_eq!(
            matcher.take_decision(),
            Some(Decision::Passed(Found {
                text: "all tests passed".into(),
                line: "result: all tests passed (3)".into()
            }))
        );
    }

    #[test]
    fn the_endings_have_distinct_exit_codes() {
        let found = Found {
            text: "a".into(),
            line: "a".into(),
        };
        let codes = [
            Ending::Stopped.exit_code(),
            Ending::Passed(None).exit_code(),
            Ending::Failed(found).exit_code(),
            Ending::TimedOut.exit_code(),
            Ending::Interrupted.exit_code(),
        ];
        assert_eq!(codes, [0, 0, 4, 5, 6]);
    }

    #[test]
    fn a_quit_is_never_a_pass() {
        assert_eq!(conditions(None, &[], None).quit(), Ending::Stopped);
        assert_eq!(conditions(None, &["x"], None).quit(), Ending::Interrupted);
        assert_eq!(conditions(Some("x"), &[], None).quit(), Ending::Interrupted);
        assert_eq!(conditions(None, &[], Some(5)).quit(), Ending::Interrupted);
    }

    #[test]
    fn the_time_limit_fails_a_run_that_needs_its_text() {
        assert_eq!(
            conditions(Some("x"), &[], Some(5)).time_limit(),
            Ending::TimedOut
        );
        assert_eq!(
            conditions(None, &["x"], Some(5)).time_limit(),
            Ending::Passed(None)
        );
    }
}
