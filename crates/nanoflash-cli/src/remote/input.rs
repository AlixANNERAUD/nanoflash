//! The standard input of the command, forwarded to the run on the server.
//!
//! The command sends each complete line of its standard input with `POST /runs/<identifier>/input`,
//! one request at a time, as the local `nanoflash run` sends the lines of its standard input to
//! the device in line mode. The reader of the lines is the one of the monitor, so a line has the
//! same ending (`\n`) on both paths.

use super::client::{Method, Request, Response};
use super::{JSON, MAXIMUM_BODY, Shared, http_fault, plain, retry_wait};
use crate::monitor::console::next_line;
use serde_json::Value;
use std::io::{BufRead, Read};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// How long one request of the input can take.
const INPUT_LIMIT: Duration = Duration::from_secs(30);
/// How many times the command sends the same piece of a line. The server answers `503` when the
/// pipe of the command is full, and the command waits for the time that the server gives.
const INPUT_ATTEMPTS: u32 = 10;
/// The most bytes that the server takes in one request of input.
const MAXIMUM_INPUT: usize = 64 * 1024;

/// What forwards the lines of `source` to the run at `url`.
pub struct InputForwarder {
    /// The address that takes the input of the run.
    pub url: String,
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
    /// `INPUT_ATTEMPTS` tries the command stops. A failure of the connection also stops it: the
    /// server may have the line already, and a second copy would reach the board twice.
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

    /// Sends `piece`, again from the bytes that the server did not write when it answers `503`.
    fn send_piece(
        &self,
        piece: &[u8],
        send: &mut dyn FnMut(&Request<'_>) -> Result<Response, String>,
        sleep: &mut dyn FnMut(Duration),
    ) -> Sent {
        let mut rest = piece;
        for _ in 0..INPUT_ATTEMPTS {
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
                404 | 409 => return Sent::Ended,
                503 => {
                    let wait = retry_wait(response.retry_after.as_deref());
                    let written = written(response.body);
                    rest = rest.get(written.min(rest.len())..).unwrap_or_default();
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
        /// The body of each request.
        bodies: Vec<Vec<u8>>,
        waits: Vec<Duration>,
        notes: Vec<String>,
        /// The method, the address, the token and the type that the requests had.
        first: Option<(Method, String, String, &'static str, Duration)>,
    }

    fn forward(source: &'static [u8], script: Vec<Result<Response, String>>) -> Outcome {
        let forwarder = InputForwarder {
            url: "http://lab/runs/r1/input".to_string(),
            token: "tok".to_string(),
            source: Box::new(io::BufReader::new(Cursor::new(source))),
            shared: Shared::new(),
        };
        let mut script = script.into_iter();
        let (mut bodies, mut waits, mut notes) = (Vec::new(), Vec::new(), Vec::new());
        let mut first = None;
        forwarder.forward(
            &mut |request| {
                bodies.push(request.body.unwrap_or_default().to_vec());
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

    #[test]
    fn a_conflict_ends_the_forwarding_quietly() {
        for status in [409, 404] {
            let outcome = forward(
                b"one\ntwo\n",
                vec![
                    Ok(response(status, None, "{}")),
                    Ok(response(204, None, "")),
                ],
            );
            assert_eq!(outcome.bodies, [b"one\n".to_vec()], "{status}");
            assert!(outcome.notes.is_empty(), "{status}");
        }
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
