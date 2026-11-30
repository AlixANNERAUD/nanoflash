//! Lines of device output, and the JSON lines that describe a monitor session.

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
    /// `false` when the output ended or was cut before a newline.
    pub complete: bool,
}

/// Splits the bytes of a device into lines. A `\n` ends a line and a `\r` before it is dropped.
#[derive(Debug, Default)]
pub struct LineSplitter {
    pending: Vec<u8>,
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
                if self.pending.len() >= MAXIMUM_LINE {
                    lines.push(self.take(false));
                }
            }
        }
        lines
    }

    /// The unfinished line, if there is one.
    pub fn flush(&mut self) -> Option<Line> {
        if self.pending.is_empty() {
            None
        } else {
            Some(self.take(false))
        }
    }

    fn take(&mut self, complete: bool) -> Line {
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        Line { text, complete }
    }
}

/// One record of the JSON lines of a monitor session.
pub enum Record<'a> {
    /// A line of device output.
    Line(&'a Line),
    /// The monitor opened the port with this name.
    Connected(&'a str),
    /// The device left.
    Disconnected,
    /// `run` flashed the board.
    Flashed(&'a FlashReport),
    /// A failure, as the objects of the error document.
    Error(&'a [Value]),
}

/// The time as RFC 3339 in UTC with milliseconds, such as `1970-01-01T00:00:01.500Z`. A time
/// before 1970 prints as 1970. The `humantime` crate does this, but a security advisory marks
/// it as unmaintained (RUSTSEC-2026-0542), and `mise run deny` refuses it.
fn rfc3339(time: SystemTime) -> String {
    let elapsed = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = elapsed.as_secs();
    let days = seconds / 86_400;
    let rest = seconds % 86_400;
    // Days since 1970-01-01 to a civil date (the algorithm of H. Hinnant, for dates from
    // 1970, with unsigned arithmetic). 719468 is the day count from 0000-03-01 to 1970-01-01.
    let shifted = days.saturating_add(719_468);
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 {
        month_part + 3
    } else {
        month_part - 9
    };
    let year = year_of_era + era.saturating_mul(400) + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60,
        elapsed.subsec_millis()
    )
}

/// The line of JSON for `record` at `timestamp`: compact, ends with a newline. The members
/// keep a fixed order, `timestamp` first.
pub fn json_line(timestamp: SystemTime, record: &Record<'_>) -> String {
    let mut members: Vec<(&str, Value)> = vec![("timestamp", json!(rfc3339(timestamp)))];
    match record {
        Record::Line(line) => {
            members.push(("line", json!(line.text)));
            if !line.complete {
                members.push(("complete", json!(false)));
            }
        }
        Record::Connected(port) => {
            members.push(("event", json!("connected")));
            members.push(("port", json!(port)));
        }
        Record::Disconnected => members.push(("event", json!("disconnected"))),
        Record::Flashed(report) => {
            members.push(("event", json!("flashed")));
            members.push(("report", crate::output::flash_value(report)));
        }
        Record::Error(errors) => {
            members.push(("event", json!("error")));
            members.push(("errors", json!(errors)));
        }
    }
    let body: Vec<String> = members
        .iter()
        .map(|(key, value)| format!("{}:{value}", json!(key)))
        .collect();
    format!("{{{}}}\n", body.join(","))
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
        assert_eq!(
            rfc3339(SystemTime::UNIX_EPOCH - Duration::from_secs(5)),
            "1970-01-01T00:00:00.000Z"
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
