//! The run on the server: its address, its creation result and the follow of its output.

use super::client::{Method, Request, Response};
use super::{
    Fault, JSON, LIST_LIMIT, MAXIMUM_BODY, NDJSON, Printer, Services, Streamed, code_of,
    ending_code, http_fault, plain, stream,
};
use crate::output::Mode;
use serde_json::Value;
use std::io::{BufReader, Read};
use std::time::Duration;

/// The first wait before the command asks for the output again after a cut. Each wait is twice
/// the one before, up to `RECONNECT_LONGEST_WAIT`.
const RECONNECT_FIRST_WAIT: Duration = Duration::from_secs(1);
/// The longest wait between two tries to read the output again.
const RECONNECT_LONGEST_WAIT: Duration = Duration::from_secs(30);
/// The command gives up when the waits since the last line add up to this time. A server that
/// restarts needs a few seconds. A run that the server lost needs no more waiting.
const RECONNECT_GIVE_UP: Duration = Duration::from_secs(300);

/// The address of a run: the address of the server and the identifier that the server gave.
pub struct RunAddress {
    /// The address of the server, without a slash at its end.
    pub base: String,
    /// The identifier of the run, as the server wrote it. It has passed `is_identifier`.
    pub identifier: String,
}

impl RunAddress {
    /// The address of the output of the run, from the record with the index `from`.
    pub fn output_url(&self, from: u64, follow: bool) -> String {
        format!("{}/output?from={from}&follow={follow}", self.run_url())
    }

    /// The address of the run.
    pub fn run_url(&self) -> String {
        format!("{}/runs/{}", self.base, self.identifier)
    }

    /// The address that cancels the run.
    pub fn cancel_url(&self) -> String {
        format!("{}/cancel", self.run_url())
    }

    /// The address that takes the standard input of the run.
    pub fn input_url(&self) -> String {
        format!("{}/input", self.run_url())
    }
}

/// The longest identifier that the command accepts. A UUID has 36 characters.
const MAXIMUM_IDENTIFIER: usize = 64;

/// Whether `text` can be a path segment that the server wrote: letters, digits and `-`. The text
/// goes in the address of every later request, so it must not hold a `/`, a `?` or a `#`.
fn is_identifier(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAXIMUM_IDENTIFIER
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// The run that a response with the status 201 describes.
pub fn created(response: Response, base: &str) -> Result<RunAddress, Fault> {
    let mut bytes = Vec::new();
    response
        .body
        .take(MAXIMUM_BODY)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            Fault::device(format!(
                "cannot read the run that the server created: {error}"
            ))
        })?;
    let run: Value = serde_json::from_slice(&bytes).map_err(|error| {
        Fault::device(format!(
            "the run that the server created cannot be read: {error}"
        ))
    })?;
    let identifier = run
        .get("identifier")
        .and_then(Value::as_str)
        .filter(|identifier| is_identifier(identifier))
        .ok_or_else(|| {
            Fault::device(
                "the run that the server created has no identifier that the command can use",
            )
        })?;
    Ok(RunAddress {
        base: base.to_string(),
        identifier: identifier.to_string(),
    })
}

/// What the command knows of a run that is `finished` on the server.
struct Finished {
    /// The exit code of the run, as the server wrote it. `None` for a run that never started.
    exit_code: Option<i64>,
    /// Why the server ended the run, when the command did not end by itself.
    stopped_by: Option<String>,
    /// The number of records of the output. A reader that has this many records has them all.
    records: Option<u64>,
}

/// What the server says of the run.
enum Observed {
    /// The run is over. The server holds its records.
    Finished(Finished),
    /// The run is queued or running, or the answer does not say: the command cannot tell.
    Going,
    /// The server does not have the run.
    Lost,
}

/// Asks the server for the state of the run.
fn observe(run: &RunAddress, token: &str, services: &mut Services<'_>) -> Observed {
    let url = run.run_url();
    let Ok(response) = (services.send)(&Request {
        method: Method::Get,
        url: &url,
        token,
        body: None,
        accept: JSON,
        limit: LIST_LIMIT,
    }) else {
        return Observed::Going;
    };
    match response.status {
        404 => Observed::Lost,
        200 => {
            let mut bytes = Vec::new();
            if response
                .body
                .take(MAXIMUM_BODY)
                .read_to_end(&mut bytes)
                .is_err()
            {
                return Observed::Going;
            }
            let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) else {
                return Observed::Going;
            };
            if map.get("state").and_then(Value::as_str) != Some("finished") {
                return Observed::Going;
            }
            Observed::Finished(Finished {
                exit_code: map.get("exit-code").and_then(Value::as_i64),
                stopped_by: map
                    .get("stopped-by")
                    .and_then(Value::as_str)
                    .map(String::from),
                records: map.get("records").and_then(Value::as_u64),
            })
        }
        _ => Observed::Going,
    }
}

/// The waits between the tries to read the output again.
struct Patience {
    /// The sum of the waits since the last line of a connection that worked.
    waited: Duration,
    /// The next wait.
    next: Duration,
}

impl Patience {
    fn new() -> Patience {
        Patience {
            waited: Duration::ZERO,
            next: RECONNECT_FIRST_WAIT,
        }
    }

    /// The next wait, and the wait after it. The last wait ends at `RECONNECT_GIVE_UP`: the sum
    /// of the waits never passes it.
    fn take(&mut self) -> Duration {
        let wait = self.next.min(RECONNECT_GIVE_UP.saturating_sub(self.waited));
        self.waited = self.waited.saturating_add(wait);
        self.next = self.next.saturating_mul(2).min(RECONNECT_LONGEST_WAIT);
        wait
    }
}

/// The failure of a run that the server does not have.
fn lost() -> Fault {
    Fault {
        status: Some(404),
        ..Fault::device("the run is lost: the server no longer has it, it may have restarted")
    }
}

/// Follows the output of `run` and returns the exit code of the run.
///
/// The command reads the output with `follow=true`. When the connection fails, or the server
/// ends the response before `server-result`, the command asks for the state of the run:
/// - a run that is `finished` has all its records: the command reads the rest with
///   `follow=false` and ends with the exit code of `server-result`, or with the values of the run
///   when the record does not come;
/// - a run that the server does not have (`404`) is lost: the command fails;
/// - otherwise the command waits 1, 2, 4 seconds and so on, at most 30 seconds, and reads the
///   output again from the number of records that it has. It gives up when the waits since the
///   last line of a connection that worked (a record or a keep-alive line) add up to 300 seconds.
pub fn follow(
    run: &RunAddress,
    token: &str,
    limit: Duration,
    services: &mut Services<'_>,
    printer: &mut Printer<'_>,
) -> Result<u8, Fault> {
    let mut received = 0_u64;
    let mut finished: Option<Finished> = None;
    let mut patience = Patience::new();
    loop {
        let url = run.output_url(received, finished.is_none());
        // The connection worked: a `200` whose stream gave a line.
        let mut alive = false;
        let reason = match (services.send)(&Request {
            method: Method::Get,
            url: &url,
            token,
            body: None,
            accept: NDJSON,
            limit,
        }) {
            Err(message) => format!("cannot reach the server at {}: {message}", run.base),
            Ok(response) => match response.status {
                200 => match stream(BufReader::new(response.body), printer, &mut received)? {
                    Streamed::Result(code) => return Ok(code),
                    Streamed::Cut {
                        reason,
                        alive: worked,
                    } => {
                        alive = worked;
                        reason
                    }
                },
                404 => return Err(lost()),
                // A status that says that the request may work later, or that the server fails.
                status @ (408 | 429 | 500..=599) => format!("the server answered HTTP {status}"),
                _ => return Err(http_fault(response)),
            },
        };
        // The patience counts the tries that failed. A cut after a line is not one: a proxy can
        // cut each response after some time, and the keep-alive lines of the server show that
        // every connection worked. A record is a line, so it resets the patience too. A response
        // without a line, such as a `200` that the server closes at once, does not reset it: the
        // waits then add up to `RECONNECT_GIVE_UP`.
        if alive {
            patience = Patience::new();
        }
        if let Some(values) = &finished {
            // The server holds `records` records of a finished run. A reader that has them all
            // has read the end of the output too.
            if values.records.is_none_or(|records| received >= records) {
                printer.finish(code_of(values.exit_code).unwrap_or(2));
                return ending_code(
                    values.exit_code,
                    values.stopped_by.as_deref(),
                    false,
                    printer,
                );
            }
        } else {
            match observe(run, token, services) {
                Observed::Lost => return Err(lost()),
                Observed::Finished(values) => {
                    finished = Some(values);
                    continue;
                }
                Observed::Going => {}
            }
        }
        if patience.waited >= RECONNECT_GIVE_UP {
            return Err(Fault::device(format!(
                "the connection to the server did not come back after {} seconds of waits: the run {} may still go on, check the server (last failure: {})",
                patience.waited.as_secs(),
                run.identifier,
                plain(&reason)
            )));
        }
        let wait = patience.take();
        // The JSON lines have no text of the command on standard error.
        if printer.mode != Mode::JsonLines {
            printer.note(&format!(
                "{}: reading the output again from the record {received} in {} seconds",
                plain(&reason),
                wait.as_secs()
            ));
        }
        (services.sleep)(wait);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_addresses_of_a_run_hold_its_identifier() {
        let run = RunAddress {
            base: "https://x/lab".to_string(),
            identifier: "r1".to_string(),
        };
        assert_eq!(run.run_url(), "https://x/lab/runs/r1");
        assert_eq!(run.input_url(), "https://x/lab/runs/r1/input");
        assert_eq!(run.cancel_url(), "https://x/lab/runs/r1/cancel");
        assert_eq!(
            run.output_url(12, true),
            "https://x/lab/runs/r1/output?from=12&follow=true"
        );
        assert_eq!(
            run.output_url(0, false),
            "https://x/lab/runs/r1/output?from=0&follow=false"
        );
    }

    #[test]
    fn an_identifier_is_a_safe_path_segment() {
        assert!(is_identifier("01939f2e-7c4a-7d1b-9a51-3f0c2b7e8a10"));
        assert!(is_identifier("r1"));
        for bad in [
            "",
            "a/b",
            "a?b",
            "a#b",
            "..",
            "a b",
            "\u{e9}",
            &"a".repeat(65),
        ] {
            assert!(!is_identifier(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_waits_double_up_to_the_longest_one() {
        let mut patience = Patience::new();
        let waits: Vec<u64> = (0..9).map(|_| patience.take().as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30, 30]);
        assert_eq!(
            patience.waited,
            Duration::from_secs(1 + 2 + 4 + 8 + 16 + 120)
        );
    }
}
