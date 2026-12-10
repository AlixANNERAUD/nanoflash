//! The standard input of the command, forwarded to the run on the server.
//!
//! The command sends each complete line of its standard input with `POST /runs/<identifier>/input`,
//! one request at a time, as the local `nanoflash run` sends the lines of its standard input to
//! the device in line mode. The reader of the lines is the one of the monitor, so a line has the
//! same ending (`\n`) on both paths.

use super::client::{Method, Request, Response};
use super::{JSON, LIST_LIMIT, MAXIMUM_BODY, Shared, http_fault, plain, retry_wait};
use crate::monitor::console::next_line;
use serde_json::Value;
use std::io::{BufRead, Read};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// How long one request of the input can take.
const INPUT_LIMIT: Duration = Duration::from_secs(30);
/// How many times in a row the command sends the same piece of a line without a byte written.
/// The server answers `503` when the pipe of the command is full, and the command waits for the
/// time that the server gives. A try that writes bytes does not count.
const INPUT_ATTEMPTS: u32 = 10;
/// The most bytes that the server takes in one request of input.
const MAXIMUM_INPUT: usize = 64 * 1024;
/// The first wait before the command sends a line again to a run that is `queued`. The wait
/// doubles up to `QUEUED_LONGEST_WAIT`. The run itself bounds the number of waits: the server
/// ends a queued run at its `queue-wait`.
const QUEUED_FIRST_WAIT: Duration = Duration::from_secs(1);
/// The longest wait before the command sends a line again to a run that is `queued`.
const QUEUED_LONGEST_WAIT: Duration = Duration::from_secs(5);

/// What forwards the lines of `source` to the run at `url`.
pub struct InputForwarder {
    /// The address that takes the input of the run.
    pub url: String,
    /// The address of the run: the state of the run tells why the server refused an input.
    pub run_url: String,
    /// The token of the server.
    pub token: String,
    /// The lines come from here: the standard input.
    pub source: Box<dyn BufRead + Send>,
    /// What the printer and the handler of a signal share. The forwarder stops when the command
    /// has finished, and its notes go through it.
    pub shared: Arc<Shared>,
}

/// How the command sent a piece of a line.
enum Sent {
    /// The server took it.
    Taken,
    /// The run cannot take input: it ended, or the server no longer has it. Nothing more is
    /// sent, and nothing is said: the output of the run tells how it ended.
    Ended,
    /// The piece did not go. The text says why.
    Failed(String),
}

impl InputForwarder {
    /// Sends the lines of the source until the source ends, the run cannot take input, or a
    /// request fails. `send`, `sleep` and `note` are the HTTP client, the sleep and the line of
    /// standard error: the tests give others.
    ///
    /// A line that the server did not take because the pipe was full is sent again after the
    /// wait that the server asks for, from the first byte that the server did not write. After
    /// `INPUT_ATTEMPTS` tries in a row that wrote nothing the command stops. A failure of the
    /// connection also stops it: the server may have the line already, and a second copy would
    /// reach the board twice.
    pub fn forward(
        mut self,
        send: &mut dyn FnMut(&Request<'_>) -> Result<Response, String>,
        sleep: &mut dyn FnMut(Duration),
        note: &mut dyn FnMut(&str),
    ) {
        while let Some(line) = next_line(&mut self.source) {
            for piece in line.chunks(MAXIMUM_INPUT) {
                // The command has finished: nothing is sent, and nothing is said.
                if self.shared.ended.load(Ordering::SeqCst) {
                    return;
                }
                match self.send_piece(piece, send, sleep) {
                    Sent::Taken => {}
                    Sent::Ended => return,
                    Sent::Failed(message) => {
                        note(&plain(&format!(
                            "cannot send standard input to the run on the server: {message}"
                        )));
                        return;
                    }
                }
            }
        }
    }

    /// Sends `piece`.
    ///
    /// - `503` (`input-full`): sends again, after the wait that the server asks for, from the
    ///   first byte that the server did not write.
    /// - `409` of a run that is `finished`: the run cannot take input any more. The forwarding
    ///   ends.
    /// - `409` of another cause: the server refuses input to a run that is not `running`. The
    ///   command asks for the state of the run. A run that is `queued` has not started: the
    ///   command waits and sends the same bytes again, so that input that comes before the start
    ///   reaches the run. A run that is `running` has a command that closed its standard input,
    ///   unless it started after the refusal: the command sends once more, and a second refusal
    ///   ends the forwarding. A run that is `finished` or lost ends it too.
    fn send_piece(
        &self,
        piece: &[u8],
        send: &mut dyn FnMut(&Request<'_>) -> Result<Response, String>,
        sleep: &mut dyn FnMut(Duration),
    ) -> Sent {
        let mut rest = piece;
        let mut tries = 0;
        let mut queued_wait = QUEUED_FIRST_WAIT;
        let mut running_seen = false;
        while tries < INPUT_ATTEMPTS {
            if self.shared.ended.load(Ordering::SeqCst) {
                return Sent::Ended;
            }
            let response = match send(&Request {
                method: Method::Post,
                url: &self.url,
                token: &self.token,
                body: Some(rest),
                accept: JSON,
                limit: INPUT_LIMIT,
            }) {
                Ok(response) => response,
                Err(message) => return Sent::Failed(message),
            };
            match response.status {
                204 => return Sent::Taken,
                404 => return Sent::Ended,
                409 => {
                    if problem_slug(response.body).as_deref() == Some("run-finished") {
                        return Sent::Ended;
                    }
                    match self.state(send) {
                        Ok(State::Queued) => {
                            running_seen = false;
                            sleep(queued_wait);
                            queued_wait = queued_wait.saturating_mul(2).min(QUEUED_LONGEST_WAIT);
                        }
                        Ok(State::Running) if !running_seen => running_seen = true,
                        Ok(State::Running | State::Finished | State::Lost) => return Sent::Ended,
                        Err(message) => return Sent::Failed(message),
                    }
                }
                503 => {
                    let wait = retry_wait(response.retry_after.as_deref());
                    let written = written(response.body).min(rest.len());
                    // Only a try that wrote nothing counts: a pipe that takes bytes moves on.
                    tries = if written > 0 { 0 } else { tries + 1 };
                    rest = rest.get(written..).unwrap_or_default();
                    if rest.is_empty() {
                        return Sent::Taken;
                    }
                    sleep(wait);
                }
                _ => return Sent::Failed(http_fault(response).message),
            }
        }
        Sent::Failed(format!(
            "the pipe of the command on the server stayed full for {INPUT_ATTEMPTS} tries"
        ))
    }

    /// Asks the server for the state of the run.
    fn state(
        &self,
        send: &mut dyn FnMut(&Request<'_>) -> Result<Response, String>,
    ) -> Result<State, String> {
        let response = send(&Request {
            method: Method::Get,
            url: &self.run_url,
            token: &self.token,
            body: None,
            accept: JSON,
            limit: LIST_LIMIT,
        })?;
        match response.status {
            404 => return Ok(State::Lost),
            200 => {}
            _ => return Err(http_fault(response).message),
        }
        let mut bytes = Vec::new();
        response
            .body
            .take(MAXIMUM_BODY)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read the state of the run: {error}"))?;
        let run: Value = serde_json::from_slice(&bytes)
            .map_err(|error| format!("the state of the run cannot be read: {error}"))?;
        match run.get("state").and_then(Value::as_str) {
            Some("queued") => Ok(State::Queued),
            Some("running") => Ok(State::Running),
            Some("finished") => Ok(State::Finished),
            _ => Err("the state of the run is not one that the command knows".to_string()),
        }
    }
}

/// What the server says of the run when it refuses an input.
enum State {
    /// The run waits for its board.
    Queued,
    /// The command of the run is on the board.
    Running,
    /// The run is over.
    Finished,
    /// The server does not have the run.
    Lost,
}

/// The last part of the `type` of a problem detail, after the `#`: `run-finished`.
fn problem_slug(body: impl Read) -> Option<String> {
    let mut bytes = Vec::new();
    let _ = body.take(MAXIMUM_BODY).read_to_end(&mut bytes);
    let problem: Value = serde_json::from_slice(&bytes).ok()?;
    let kind = problem.get("type")?.as_str()?;
    kind.rsplit_once('#').map(|(_, slug)| slug.to_string())
}

/// The number of bytes that the server wrote before it answered `input-full`: the member
/// `written` of the problem detail. Without it, no byte was written.
fn written(body: impl Read) -> usize {
    let mut bytes = Vec::new();
    let _ = body.take(MAXIMUM_BODY).read_to_end(&mut bytes);
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|detail| detail.get("written").and_then(Value::as_u64))
        .and_then(|written| usize::try_from(written).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Cursor};

    fn response(status: u16, retry_after: Option<&str>, body: &str) -> Response {
        Response {
            status,
            retry_after: retry_after.map(String::from),
            location: None,
            body: Box::new(Cursor::new(body.as_bytes().to_vec())),
        }
    }

    /// What `forward` sent, waited for and said.
    struct Outcome {
        /// The body of each `POST`, in order.
        bodies: Vec<Vec<u8>>,
        /// The method and the last segment of the address of each request: `input` or `r1`.
        requests: Vec<(Method, String)>,
        waits: Vec<Duration>,
        notes: Vec<String>,
        /// The method, the address, the token and the type that the requests had.
        first: Option<(Method, String, String, &'static str, Duration)>,
    }

    fn forward(source: &'static [u8], script: Vec<Result<Response, String>>) -> Outcome {
        let forwarder = InputForwarder {
            url: "http://lab/runs/r1/input".to_string(),
            run_url: "http://lab/runs/r1".to_string(),
            token: "tok".to_string(),
            source: Box::new(io::BufReader::new(Cursor::new(source))),
            shared: Shared::new(),
        };
        let mut script = script.into_iter();
        let (mut bodies, mut waits, mut notes) = (Vec::new(), Vec::new(), Vec::new());
        let mut requests = Vec::new();
        let mut first = None;
        forwarder.forward(
            &mut |request| {
                if request.method == Method::Post {
                    bodies.push(request.body.unwrap_or_default().to_vec());
                }
                requests.push((
                    request.method,
                    request
                        .url
                        .rsplit('/')
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                ));
                first.get_or_insert((
                    request.method,
                    request.url.to_string(),
                    request.token.to_string(),
                    request.accept,
                    request.limit,
                ));
                script
                    .next()
                    .unwrap_or_else(|| Err("the script has no more responses".to_string()))
            },
            &mut |duration| waits.push(duration),
            &mut |text| notes.push(text.to_string()),
        );
        Outcome {
            bodies,
            requests,
            waits,
            notes,
            first,
        }
    }

    #[test]
    fn input_lines_are_forwarded_one_request_each_in_order() {
        let outcome = forward(
            b"one\r\ntwo\nlast",
            vec![
                Ok(response(204, None, "")),
                Ok(response(204, None, "")),
                Ok(response(204, None, "")),
            ],
        );
        // Each line ends with a line feed, whatever its ending was.
        assert_eq!(
            outcome.bodies,
            [b"one\n".to_vec(), b"two\n".to_vec(), b"last\n".to_vec()]
        );
        assert!(outcome.waits.is_empty());
        assert!(outcome.notes.is_empty());
        assert_eq!(
            outcome.first,
            Some((
                Method::Post,
                "http://lab/runs/r1/input".to_string(),
                "tok".to_string(),
                JSON,
                INPUT_LIMIT
            ))
        );
    }

    #[test]
    fn nothing_is_sent_after_the_command_has_finished() {
        let shared = Shared::new();
        shared.ended.store(true, Ordering::SeqCst);
        let forwarder = InputForwarder {
            url: "http://lab/runs/r1/input".to_string(),
            run_url: "http://lab/runs/r1".to_string(),
            token: "tok".to_string(),
            source: Box::new(io::BufReader::new(Cursor::new(&b"one\ntwo\n"[..]))),
            shared,
        };
        let mut sent = 0;
        forwarder.forward(
            &mut |_| {
                sent += 1;
                Ok(response(204, None, ""))
            },
            &mut |_| {},
            &mut |_| panic!("no note"),
        );
        assert_eq!(sent, 0);
    }

    #[test]
    fn a_source_without_lines_sends_nothing() {
        let outcome = forward(b"", Vec::new());
        assert!(outcome.bodies.is_empty());
        assert!(outcome.notes.is_empty());
    }

    /// The answer `409` of the server, with the problem type `slug`.
    fn conflict(slug: &str) -> Result<Response, String> {
        Ok(response(
            409,
            None,
            &format!(r#"{{"type":"https://x/#{slug}","detail":"the run does not take input"}}"#),
        ))
    }

    /// The state of the run `r1`.
    fn state(state: &str) -> Result<Response, String> {
        Ok(response(
            200,
            None,
            &format!(r#"{{"identifier":"r1","state":"{state}"}}"#),
        ))
    }

    #[test]
    fn a_finished_run_ends_the_forwarding_quietly() {
        let outcome = forward(
            b"one\ntwo\n",
            vec![conflict("run-finished"), Ok(response(204, None, ""))],
        );
        // No state request, no second line, no note.
        assert_eq!(outcome.bodies, [b"one\n".to_vec()]);
        assert_eq!(outcome.requests.len(), 1);
        assert!(outcome.waits.is_empty());
        assert!(outcome.notes.is_empty());
        // A run that the server does not have ends it too.
        let outcome = forward(
            b"one\ntwo\n",
            vec![Ok(response(404, None, "{}")), Ok(response(204, None, ""))],
        );
        assert_eq!(outcome.bodies, [b"one\n".to_vec()]);
        assert!(outcome.notes.is_empty());
    }

    #[test]
    fn a_line_sent_while_the_run_is_queued_reaches_the_run_once_it_starts() {
        let outcome = forward(
            b"one\ntwo\n",
            vec![
                // The run waits for its board: the server refuses, and the command waits.
                conflict("run-not-running"),
                state("queued"),
                conflict("run-not-running"),
                state("queued"),
                // The run has started.
                Ok(response(204, None, "")),
                Ok(response(204, None, "")),
            ],
        );
        assert_eq!(
            outcome.bodies,
            [
                b"one\n".to_vec(),
                b"one\n".to_vec(),
                b"one\n".to_vec(),
                b"two\n".to_vec()
            ]
        );
        // The same bytes go again each time, and the waits grow from 1 second.
        assert_eq!(
            outcome.waits,
            [Duration::from_secs(1), Duration::from_secs(2)]
        );
        let kinds: Vec<(Method, &str)> = outcome
            .requests
            .iter()
            .map(|(method, segment)| (*method, segment.as_str()))
            .collect();
        assert_eq!(
            kinds[..4],
            [
                (Method::Post, "input"),
                (Method::Get, "r1"),
                (Method::Post, "input"),
                (Method::Get, "r1")
            ]
        );
        assert!(outcome.notes.is_empty());
    }

    #[test]
    fn the_waits_for_a_queued_run_stop_growing_at_the_longest_one() {
        let mut script = Vec::new();
        for _ in 0..6 {
            script.push(conflict("run-not-running"));
            script.push(state("queued"));
        }
        script.push(Ok(response(204, None, "")));
        let outcome = forward(b"one\n", script);
        let seconds: Vec<u64> = outcome.waits.iter().map(Duration::as_secs).collect();
        assert_eq!(seconds, [1, 2, 4, 5, 5, 5]);
        assert_eq!(outcome.bodies.len(), 7);
    }

    #[test]
    fn a_run_that_is_not_running_after_a_conflict_ends_the_forwarding_quietly() {
        // The command of the run closed its standard input: the run is `running` and the server
        // refuses twice. The command sends once more, in case the run started after the first
        // refusal, and then ends the forwarding.
        let outcome = forward(
            b"one\ntwo\n",
            vec![
                conflict("run-not-running"),
                state("running"),
                conflict("run-not-running"),
                state("running"),
                Ok(response(204, None, "")),
            ],
        );
        assert_eq!(outcome.bodies, [b"one\n".to_vec(), b"one\n".to_vec()]);
        assert!(outcome.waits.is_empty());
        assert!(outcome.notes.is_empty());

        // A run that started after the refusal takes the line the second time.
        let outcome = forward(
            b"one\n",
            vec![
                conflict("run-not-running"),
                state("running"),
                Ok(response(204, None, "")),
            ],
        );
        assert_eq!(outcome.bodies.len(), 2);

        // A run that finished, or that the server lost, ends it at once.
        for last in [state("finished"), Ok(response(404, None, "{}"))] {
            let outcome = forward(
                b"one\ntwo\n",
                vec![
                    conflict("run-not-running"),
                    last,
                    Ok(response(204, None, "")),
                ],
            );
            assert_eq!(outcome.bodies, [b"one\n".to_vec()]);
            assert!(outcome.notes.is_empty());
        }
    }

    #[test]
    fn a_state_that_cannot_be_asked_stops_the_forwarding_with_a_note() {
        let outcome = forward(
            b"one\ntwo\n",
            vec![
                conflict("run-not-running"),
                Err("connection reset".to_string()),
            ],
        );
        assert_eq!(outcome.bodies, [b"one\n".to_vec()]);
        assert_eq!(
            outcome.notes,
            ["cannot send standard input to the run on the server: connection reset"]
        );
    }

    #[test]
    fn the_wait_for_a_queued_run_ends_when_the_command_has_finished() {
        let shared = Shared::new();
        let forwarder = InputForwarder {
            url: "http://lab/runs/r1/input".to_string(),
            run_url: "http://lab/runs/r1".to_string(),
            token: "tok".to_string(),
            source: Box::new(io::BufReader::new(Cursor::new(&b"one\n"[..]))),
            shared: Arc::clone(&shared),
        };
        let mut posts = 0;
        forwarder.forward(
            &mut |request| {
                if request.method == Method::Post {
                    posts += 1;
                    conflict("run-not-running")
                } else {
                    state("queued")
                }
            },
            // The command finishes while the forwarder waits.
            &mut |_| shared.ended.store(true, Ordering::SeqCst),
            &mut |_| panic!("no note"),
        );
        assert_eq!(posts, 1);
    }

    #[test]
    fn a_full_input_sends_the_rest_after_retry_after() {
        let full = |written: u64| {
            Ok(response(
                503,
                Some("1"),
                &format!(
                    r#"{{"type":"https://x/#input-full","detail":"the pipe is full","written":{written}}}"#
                ),
            ))
        };
        let outcome = forward(
            b"hello\nnext\n",
            vec![
                full(2),
                Ok(response(204, None, "")),
                Ok(response(204, None, "")),
            ],
        );
        assert_eq!(
            outcome.bodies,
            [b"hello\n".to_vec(), b"llo\n".to_vec(), b"next\n".to_vec()]
        );
        assert_eq!(outcome.waits, [Duration::from_secs(1)]);
        assert!(outcome.notes.is_empty());

        // A `written` that covers the line ends it, and one that is too large is the same.
        let outcome = forward(b"hello\n", vec![full(6)]);
        assert_eq!(outcome.bodies.len(), 1);
        let outcome = forward(b"hello\n", vec![full(u64::MAX)]);
        assert_eq!(outcome.bodies.len(), 1);
    }

    #[test]
    fn a_pipe_that_stays_full_stops_the_forwarding_after_the_attempts() {
        let script = (0..20)
            .map(|_| Ok(response(503, Some("1"), r#"{"written":0}"#)))
            .collect();
        let outcome = forward(b"hello\nnext\n", script);
        assert_eq!(outcome.bodies.len() as u32, INPUT_ATTEMPTS);
        assert!(outcome.bodies.iter().all(|body| body == b"hello\n"));
        assert_eq!(outcome.waits.len() as u32, INPUT_ATTEMPTS);
        assert_eq!(outcome.notes.len(), 1);
        assert!(
            outcome.notes[0].contains("stayed full"),
            "{:?}",
            outcome.notes
        );
    }

    #[test]
    fn a_try_that_writes_bytes_does_not_count_toward_the_attempts() {
        // Each refusal writes one byte: the line of 20 bytes needs more refusals than the
        // attempts, and it still arrives.
        let mut script: Vec<Result<Response, String>> = (0..19)
            .map(|_| Ok(response(503, Some("1"), r#"{"written":1}"#)))
            .collect();
        script.push(Ok(response(204, None, "")));
        let outcome = forward(b"aaaaaaaaaaaaaaaaaaa\n", script);
        assert_eq!(outcome.bodies.len(), 20);
        assert_eq!(outcome.bodies[19], b"\n".to_vec());
        assert!(outcome.notes.is_empty(), "{:?}", outcome.notes);
    }

    #[test]
    fn a_failure_stops_the_forwarding_with_one_note() {
        let outcome = forward(
            b"one\ntwo\n",
            vec![
                Err("connection reset".to_string()),
                Ok(response(204, None, "")),
            ],
        );
        assert_eq!(outcome.bodies, [b"one\n".to_vec()]);
        assert_eq!(
            outcome.notes,
            ["cannot send standard input to the run on the server: connection reset"]
        );

        let outcome = forward(
            b"one\ntwo\n",
            vec![Ok(response(
                400,
                None,
                r#"{"type":"https://x/#bad-parameter","detail":"bad \u001b[2J"}"#,
            ))],
        );
        assert_eq!(outcome.bodies.len(), 1);
        // The text of the server has no control character.
        assert_eq!(outcome.notes.len(), 1);
        assert!(!outcome.notes[0].contains('\u{1b}'), "{:?}", outcome.notes);
        assert!(
            outcome.notes[0].contains("(HTTP 400)"),
            "{:?}",
            outcome.notes
        );
    }

    #[test]
    fn a_line_of_more_than_the_longest_body_goes_in_pieces() {
        // The reader of the lines cuts a long line at 65536 bytes, and adds the line feed when
        // the line ends there: the line has one byte more than a request takes.
        let outcome = forward(
            Box::leak(vec![b'x'; MAXIMUM_INPUT].into_boxed_slice()),
            vec![Ok(response(204, None, "")), Ok(response(204, None, ""))],
        );
        let sizes: Vec<usize> = outcome.bodies.iter().map(Vec::len).collect();
        assert_eq!(sizes, [MAXIMUM_INPUT, 1]);
    }
}
