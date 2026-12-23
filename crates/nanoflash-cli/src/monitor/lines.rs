//! Lines of device output, and the JSON lines that describe a monitor session.

use super::defmt::DefmtFrame;
use super::end::Ending;
use nanoflash::flash::FlashReport;
use serde_json::{Value, json};
use std::time::SystemTime;

/// The longest line, in bytes. A longer line is cut and emitted as incomplete.
pub const MAXIMUM_LINE: usize = 65536;

/// One line of device output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The text, decoded as UTF-8 with replacement characters, without the line ending.
    pub text: String,
    /// `false` when the output ended, was cut or paused before a newline.
    pub complete: bool,
}

/// Splits the bytes of a device into lines. A `\n` ends a line and a `\r` before it is dropped.
#[derive(Debug, Default)]
pub struct LineSplitter {
    pending: Vec<u8>,
    /// The bytes of the current line that [`LineSplitter::flush_idle`] already gave out. They
    /// count for [`MAXIMUM_LINE`], so that the current line stays bounded.
    given: usize,
}

impl LineSplitter {
    /// An empty splitter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `bytes` and returns the lines they finish.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Line> {
        let mut lines = Vec::new();
        for &byte in bytes {
            if byte == b'\n' {
                if self.pending.last() == Some(&b'\r') {
                    self.pending.pop();
                }
                lines.push(self.take(true));
            } else {
                self.pending.push(byte);
                if self.given.saturating_add(self.pending.len()) >= MAXIMUM_LINE {
                    lines.push(self.take(false));
                }
            }
        }
        lines
    }

    /// The unfinished line, if there is one. It ends the current line.
    pub fn flush(&mut self) -> Option<Line> {
        if self.pending.is_empty() {
            self.given = 0;
            None
        } else {
            Some(self.take(false))
        }
    }

    /// Whether bytes of the current line wait to be given out.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The part of the current line that waits, as an incomplete line, if there is one. Unlike
    /// [`LineSplitter::flush`], it does not end the current line: the next bytes go on with it, so
    /// the next line that the splitter gives out holds only the bytes after this part.
    ///
    /// A part that ends inside a character of several bytes keeps the bytes of that character
    /// (at most 3) for the next bytes, so that a pause does not split the character. When only
    /// such bytes wait, there is nothing to give out.
    pub fn flush_idle(&mut self) -> Option<Line> {
        let count = self
            .pending
            .len()
            .saturating_sub(unfinished_character(&self.pending));
        if count == 0 {
            return None;
        }
        let rest = self.pending.split_off(count);
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.given = self.given.saturating_add(count);
        self.pending = rest;
        Some(Line {
            text,
            complete: false,
        })
    }

    fn take(&mut self, complete: bool) -> Line {
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        self.given = 0;
        Line { text, complete }
    }
}

/// The number of bytes at the end of `bytes` that start a UTF-8 character and wait for its
/// other bytes: 0 to 3. Bytes that no continuation can make valid count for 0.
fn unfinished_character(bytes: &[u8]) -> usize {
    let length = bytes.len();
    for count in 1..=3.min(length) {
        let Some(&lead) = length.checked_sub(count).and_then(|at| bytes.get(at)) else {
            return 0;
        };
        let needed = match lead {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 0,
        };
        if needed > count {
            return count;
        }
        // Only a continuation byte can belong to a character that started earlier.
        if !(0x80..=0xBF).contains(&lead) {
            return 0;
        }
    }
    0
}

/// One record of the JSON lines of a monitor session.
pub enum Record<'a> {
    /// A line of device output.
    Line(&'a Line),
    /// A defmt frame that the monitor decoded.
    Defmt(&'a DefmtFrame),
    /// A defmt frame that the monitor could not decode.
    MalformedDefmt,
    /// The monitor opened the port with this name.
    Connected(&'a str),
    /// The device left.
    Disconnected,
    /// `run` flashed the board.
    Flashed(&'a FlashReport),
    /// A failure, as the objects of the error document.
    Error(&'a [Value]),
    /// A step of the script of `--expect` sent this number of bytes. The record never holds the
    /// bytes, but the number tells the length of a secret.
    Sent { step: usize, bytes: usize },
    /// How a run with end conditions ended. It is the last record.
    Ended(&'a Ending),
}

/// What the human output shows for a defmt frame that could not be decoded.
pub const MALFORMED_TEXT: &str = "[MALFORMED defmt frame]\n";

/// What the human output shows for a defmt frame: `[INFO ] message (file:line)` on its own line.
/// The timestamp of the device comes first, if the firmware defines one. A part that the frame
/// does not have is left out.
pub fn defmt_text(frame: &DefmtFrame) -> String {
    let mut text = String::new();
    if let Some(timestamp) = &frame.device_timestamp {
        text.push_str(timestamp);
        text.push(' ');
    }
    if let Some(level) = &frame.level {
        text.push_str(&format!("[{:<5}] ", level.to_uppercase()));
    }
    text.push_str(&frame.message);
    match (&frame.file, frame.line) {
        (Some(file), Some(line)) => text.push_str(&format!(" ({file}:{line})")),
        (Some(file), None) => text.push_str(&format!(" ({file})")),
        _ => {}
    }
    text.push('\n');
    text
}

/// The text of a defmt frame that the end conditions check: `[INFO ] message`, or the message
/// alone when the frame has no level. The timestamp of the device and the location are left out,
/// so that a file name cannot match a text.
pub fn defmt_summary(frame: &DefmtFrame) -> String {
    match &frame.level {
        Some(level) => format!("[{:<5}] {}", level.to_uppercase(), frame.message),
        None => frame.message.clone(),
    }
}

/// The time as RFC 3339 in UTC with milliseconds, such as `1970-01-01T00:00:01.500Z`. A time
/// that `jiff` cannot represent (outside the years -9999 to 9999) prints as the epoch.
fn rfc3339(time: SystemTime) -> String {
    match jiff::Timestamp::try_from(time) {
        Ok(timestamp) => format!("{timestamp:.3}"),
        Err(_) => "1970-01-01T00:00:00.000Z".to_string(),
    }
}

/// A JSON object whose members keep their order. `serde_json` sorts the keys of its objects, and
/// the members of a record have a fixed order that reads well, so the objects are written here.
fn object(members: &[(&str, String)]) -> String {
    let body: Vec<String> = members
        .iter()
        .map(|(key, value)| format!("{}:{value}", json!(key)))
        .collect();
    format!("{{{}}}", body.join(","))
}

/// The line of JSON for `record` at `timestamp`: compact, ends with a newline. The members
/// keep a fixed order, `timestamp` first.
pub fn json_line(timestamp: SystemTime, record: &Record<'_>) -> String {
    let mut members: Vec<(&str, String)> =
        vec![("timestamp", json!(rfc3339(timestamp)).to_string())];
    match record {
        Record::Line(line) => {
            members.push(("line", json!(line.text).to_string()));
            if !line.complete {
                members.push(("complete", "false".to_string()));
            }
        }
        Record::Defmt(frame) => {
            let location = if frame.file.is_some() || frame.line.is_some() || frame.module.is_some()
            {
                object(&[
                    ("file", json!(frame.file).to_string()),
                    ("line", json!(frame.line).to_string()),
                    ("module", json!(frame.module).to_string()),
                ])
            } else {
                "null".to_string()
            };
            members.push((
                "defmt",
                object(&[
                    ("level", json!(frame.level).to_string()),
                    ("message", json!(frame.message).to_string()),
                    (
                        "device_timestamp",
                        json!(frame.device_timestamp).to_string(),
                    ),
                    ("location", location),
                ]),
            ));
        }
        Record::MalformedDefmt => {
            members.push(("event", json!("malformed_defmt_frame").to_string()))
        }
        Record::Connected(port) => {
            members.push(("event", json!("connected").to_string()));
            members.push(("port", json!(port).to_string()));
        }
        Record::Disconnected => members.push(("event", json!("disconnected").to_string())),
        Record::Flashed(report) => {
            members.push(("event", json!("flashed").to_string()));
            members.push(("report", crate::output::flash_value(report).to_string()));
        }
        Record::Error(errors) => {
            members.push(("event", json!("error").to_string()));
            members.push(("errors", json!(errors).to_string()));
        }
        Record::Sent { step, bytes } => {
            members.push(("event", json!("sent").to_string()));
            members.push(("step", json!(step).to_string()));
            members.push(("bytes", json!(bytes).to_string()));
        }
        Record::Ended(ending) => {
            members.push(("event", json!("result").to_string()));
            members.push(("result", json!(ending.result()).to_string()));
            if let Some(stopped) = ending.stopped() {
                members.push(("step", json!(stopped.step).to_string()));
                members.push(("steps", json!(stopped.steps).to_string()));
                members.push(("line_number", json!(stopped.line).to_string()));
                members.push(("action", json!(stopped.action).to_string()));
                if let Some(pattern) = &stopped.pattern {
                    members.push(("pattern", json!(pattern).to_string()));
                }
                members.push((
                    "limit_ms",
                    json!(stopped.limit.as_millis() as u64).to_string(),
                ));
                members.push(("cause", json!(stopped.cause.word()).to_string()));
                members.push(("received", json!(stopped.received).to_string()));
            }
            if let Some(found) = ending.found() {
                members.push(("matched", json!(found.text).to_string()));
                members.push(("line", json!(found.line).to_string()));
            }
        }
    }
    let mut line = object(&members);
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn line(text: &str, complete: bool) -> Line {
        Line {
            text: text.into(),
            complete,
        }
    }

    #[test]
    fn lines_are_split_and_carriage_returns_dropped() {
        let mut splitter = LineSplitter::new();
        assert_eq!(splitter.push(b"ab\r\ncd"), vec![line("ab", true)]);
        assert_eq!(splitter.push(b"\n"), vec![line("cd", true)]);
        assert_eq!(splitter.flush(), None);
    }

    #[test]
    fn long_and_unfinished_lines_are_cut() {
        let mut splitter = LineSplitter::new();
        let lines = splitter.push(&vec![b'x'; MAXIMUM_LINE + 1]);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text.len(), MAXIMUM_LINE);
        assert!(!lines[0].complete);
        assert_eq!(splitter.flush(), Some(line("x", false)));
    }

    #[test]
    fn an_idle_flush_gives_out_the_waiting_part_and_goes_on_with_the_line() {
        let mut splitter = LineSplitter::new();
        assert_eq!(splitter.flush_idle(), None);
        assert!(splitter.push(b"$ ").is_empty());
        assert!(splitter.has_pending());
        assert_eq!(splitter.flush_idle(), Some(line("$ ", false)));
        assert!(!splitter.has_pending());
        assert_eq!(splitter.flush_idle(), None);
        // The next line holds only the bytes after the part.
        assert_eq!(splitter.push(b"ls\r\nx"), vec![line("ls", true)]);
        assert_eq!(splitter.flush_idle(), Some(line("x", false)));
        assert_eq!(splitter.flush(), None);
    }

    #[test]
    fn the_parts_of_an_idle_flush_count_for_the_longest_line() {
        let mut splitter = LineSplitter::new();
        splitter.push(&vec![b'x'; 40000]);
        assert_eq!(
            splitter.flush_idle().map(|line| line.text.len()),
            Some(40000)
        );
        let lines = splitter.push(&vec![b'y'; MAXIMUM_LINE]);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text.len(), MAXIMUM_LINE - 40000);
        assert!(!lines[0].complete);
        // The cut starts a new line: the bytes after it count from zero.
        assert_eq!(splitter.flush(), Some(line(&"y".repeat(40000), false)));
    }

    #[test]
    fn an_idle_flush_keeps_the_bytes_of_an_unfinished_character() {
        let mut splitter = LineSplitter::new();
        // The euro sign is E2 82 AC.
        splitter.push(b"a\xe2");
        assert_eq!(splitter.flush_idle(), Some(line("a", false)));
        // Only the start of a character waits: nothing to give out.
        assert!(splitter.has_pending());
        assert_eq!(splitter.flush_idle(), None);
        splitter.push(b"\x82");
        assert_eq!(splitter.flush_idle(), None);
        assert_eq!(splitter.push(b"\xac\n"), vec![line("\u{20ac}", true)]);
        // A complete character, an invalid byte and an ending that no byte can finish go out.
        splitter.push(b"\xe2\x82\xac\xff");
        assert_eq!(splitter.flush_idle(), Some(line("\u{20ac}\u{fffd}", false)));
        splitter.push(b"\xc0");
        assert_eq!(splitter.flush_idle(), Some(line("\u{fffd}", false)));
        assert!(!splitter.has_pending());
    }

    #[test]
    fn the_end_of_a_character_is_found_at_the_end_of_the_bytes() {
        assert_eq!(unfinished_character(b""), 0);
        assert_eq!(unfinished_character(b"abc"), 0);
        assert_eq!(unfinished_character(b"a\xc3"), 1);
        assert_eq!(unfinished_character(b"\xc3\xa9"), 0);
        assert_eq!(unfinished_character(b"\xe2\x82"), 2);
        assert_eq!(unfinished_character(b"\xf0\x9f\x98"), 3);
        assert_eq!(unfinished_character("\u{1f600}".as_bytes()), 0);
        // Continuation bytes without a start, and a start that is too old, are not waiting.
        assert_eq!(unfinished_character(b"\x82"), 0);
        assert_eq!(unfinished_character(b"\xf0\x9f\x98\x80\x9f"), 0);
        assert_eq!(unfinished_character(b"\xff"), 0);
    }

    #[test]
    fn the_longest_line_cuts_through_the_bytes_of_a_character() {
        // The 64 KiB cut does not wait for a character: the line is cut at that size.
        let mut splitter = LineSplitter::new();
        let mut bytes = vec![b'x'; MAXIMUM_LINE - 1];
        bytes.push(0xe2);
        let lines = splitter.push(&bytes);
        assert_eq!(lines.len(), 1);
        assert!(!lines[0].complete);
    }

    #[test]
    fn invalid_utf8_is_replaced() {
        let mut splitter = LineSplitter::new();
        assert_eq!(splitter.push(b"\xffok\n"), vec![line("\u{fffd}ok", true)]);
    }

    #[test]
    fn times_print_as_rfc3339() {
        let at = |seconds: u64| rfc3339(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00.000Z");
        assert_eq!(at(1_782_345_678), "2026-06-25T00:01:18.000Z");
        assert_eq!(at(4_102_444_799), "2099-12-31T23:59:59.000Z");
        assert_eq!(at(4_107_542_400), "2100-03-01T00:00:00.000Z");
        assert_eq!(
            rfc3339(SystemTime::UNIX_EPOCH - Duration::from_secs(5)),
            "1969-12-31T23:59:55.000Z"
        );
    }

    fn frame() -> DefmtFrame {
        DefmtFrame {
            level: Some("info".into()),
            message: "temperature 21".into(),
            device_timestamp: None,
            file: Some("src/main.rs".into()),
            line: Some(12),
            module: Some("fixture".into()),
        }
    }

    #[test]
    fn defmt_frames_are_json_records() {
        let time = SystemTime::UNIX_EPOCH + Duration::from_millis(1500);
        assert_eq!(
            json_line(time, &Record::Defmt(&frame())),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"defmt\":{\"level\":\"info\",\"message\":\"temperature 21\",\"device_timestamp\":null,\"location\":{\"file\":\"src/main.rs\",\"line\":12,\"module\":\"fixture\"}}}\n"
        );
        let bare = DefmtFrame {
            level: None,
            device_timestamp: Some("0.001".into()),
            file: None,
            line: None,
            module: None,
            ..frame()
        };
        assert_eq!(
            json_line(time, &Record::Defmt(&bare)),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"defmt\":{\"level\":null,\"message\":\"temperature 21\",\"device_timestamp\":\"0.001\",\"location\":null}}\n"
        );
        assert_eq!(
            json_line(time, &Record::MalformedDefmt),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"event\":\"malformed_defmt_frame\"}\n"
        );
    }

    #[test]
    fn defmt_frames_print_on_their_own_line() {
        assert_eq!(
            defmt_text(&frame()),
            "[INFO ] temperature 21 (src/main.rs:12)\n"
        );
        let warning = DefmtFrame {
            level: Some("warn".into()),
            file: None,
            ..frame()
        };
        assert_eq!(defmt_text(&warning), "[WARN ] temperature 21\n");
        let plain = DefmtFrame {
            level: None,
            device_timestamp: Some("0.001".into()),
            file: None,
            ..frame()
        };
        assert_eq!(defmt_text(&plain), "0.001 temperature 21\n");
        assert_eq!(MALFORMED_TEXT, "[MALFORMED defmt frame]\n");
    }

    #[test]
    fn defmt_summaries_have_the_level_and_the_message() {
        assert_eq!(defmt_summary(&frame()), "[INFO ] temperature 21");
        let bare = DefmtFrame {
            level: None,
            ..frame()
        };
        assert_eq!(defmt_summary(&bare), "temperature 21");
    }

    #[test]
    fn results_are_json_records() {
        use super::super::end::Found;
        let time = SystemTime::UNIX_EPOCH + Duration::from_millis(1500);
        let found = Found {
            text: "ok".into(),
            line: "all \"ok\"".into(),
        };
        assert_eq!(
            json_line(time, &Record::Ended(&Ending::Passed(Some(found.clone())))),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"event\":\"result\",\"result\":\"passed\",\"matched\":\"ok\",\"line\":\"all \\\"ok\\\"\"}\n"
        );
        assert_eq!(
            json_line(time, &Record::Ended(&Ending::Failed(found))),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"event\":\"result\",\"result\":\"failed\",\"matched\":\"ok\",\"line\":\"all \\\"ok\\\"\"}\n"
        );
        assert_eq!(
            json_line(time, &Record::Ended(&Ending::TimedOut)),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"event\":\"result\",\"result\":\"timed-out\"}\n"
        );
        assert_eq!(
            json_line(time, &Record::Ended(&Ending::Passed(None))),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"event\":\"result\",\"result\":\"passed\"}\n"
        );
    }

    #[test]
    fn json_lines_have_a_timestamp() {
        let time = SystemTime::UNIX_EPOCH + Duration::from_millis(1500);
        assert_eq!(
            json_line(time, &Record::Line(&line("hi", true))),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"line\":\"hi\"}\n"
        );
        assert_eq!(
            json_line(time, &Record::Line(&line("hi", false))),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"line\":\"hi\",\"complete\":false}\n"
        );
        assert_eq!(
            json_line(time, &Record::Connected("/dev/ttyACM0")),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"event\":\"connected\",\"port\":\"/dev/ttyACM0\"}\n"
        );
        assert_eq!(
            json_line(time, &Record::Disconnected),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"event\":\"disconnected\"}\n"
        );
        assert_eq!(
            json_line(time, &Record::Error(&[json!({"message": "boom"})])),
            "{\"timestamp\":\"1970-01-01T00:00:01.500Z\",\"event\":\"error\",\"errors\":[{\"message\":\"boom\"}]}\n"
        );
    }
}
