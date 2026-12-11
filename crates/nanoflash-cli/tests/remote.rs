//! End-to-end tests of `nanoflash run --remote`, against a fake HTTP server.
//!
//! The fake server is a `TcpListener` on a local port. It handles each connection on its own
//! thread. It answers a request with the first reply of its script that no request used and whose
//! route matches the request line, and it records the request. A reply without a route matches
//! every request. A request without a reply gets `404`. A test that needs no request, such as a
//! missing token, checks that the record is empty.
#![cfg(feature = "remote")]

use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TOKEN: &str = "test-token-0123";
const IMAGE: &[u8] = b"\x7fELF-not-really-an-image\x00\x01\x02";

/// What the fake server got.
#[derive(Debug, Clone)]
struct Recorded {
    /// The method and the target, such as `POST /targets/board-1/runs?until=done`.
    request_line: String,
    /// The header names in lower case, with their values.
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Recorded {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// How the fake server sends the body.
enum Body {
    /// One piece, with a length.
    Fixed(String),
    /// The lines as chunks, with the end of the stream when `complete`. Without it, the server
    /// closes the connection after the last chunk, as a server that died would.
    Stream { lines: Vec<String>, complete: bool },
    /// The lines as chunks, then the connection stays open until the client closes it, as a
    /// server does while a run goes on.
    Hold(Vec<String>),
    /// Lines of device output, without end, as fast as the client takes them. When a write does
    /// not finish within a short time, the client has stopped reading: the flag is set and the
    /// connection stays open until the client closes it.
    Flood(Arc<AtomicBool>),
}

struct Reply {
    /// The start of the request line that the reply answers, such as `POST /runs/r1/input`. The
    /// reply answers every request without it.
    route: Option<String>,
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Body,
}

impl Reply {
    /// The answer of the creation of a run: `201` and the run, in the state `queued`.
    fn created(identifier: &str) -> Reply {
        Reply {
            route: None,
            status: 201,
            headers: Vec::new(),
            body: Body::Fixed(
                serde_json::json!({
                    "identifier": identifier,
                    "target": "board-1",
                    "state": "queued",
                })
                .to_string(),
            ),
        }
    }

    /// The reply answers only the requests whose line starts with `prefix`.
    fn route(mut self, prefix: &str) -> Reply {
        self.route = Some(prefix.to_string());
        self
    }

    /// A successful run that streams `lines`.
    fn stream(lines: &[&str]) -> Reply {
        Reply {
            route: None,
            status: 200,
            headers: Vec::new(),
            body: Body::Stream {
                lines: lines.iter().map(|line| format!("{line}\n")).collect(),
                complete: true,
            },
        }
    }

    /// A stream that stops without its end.
    fn cut(lines: &[&str]) -> Reply {
        let Reply {
            route,
            status,
            headers,
            body,
        } = Reply::stream(lines);
        let Body::Stream { lines, .. } = body else {
            unreachable!("stream makes a stream")
        };
        Reply {
            route,
            status,
            headers,
            body: Body::Stream {
                lines,
                complete: false,
            },
        }
    }

    /// A run that sends `lines` and then goes on for ever.
    fn hold(lines: &[&str]) -> Reply {
        Reply {
            route: None,
            status: 200,
            headers: Vec::new(),
            body: Body::Hold(lines.iter().map(|line| format!("{line}\n")).collect()),
        }
    }

    /// A run that sends device output without end, and sets `stalled` when the client stops
    /// reading.
    fn flood(stalled: &Arc<AtomicBool>) -> Reply {
        Reply {
            route: None,
            status: 200,
            headers: Vec::new(),
            body: Body::Flood(Arc::clone(stalled)),
        }
    }

    /// An error response with the problem detail of the contract.
    fn error(status: u16, message: &str) -> Reply {
        Reply {
            route: None,
            status,
            headers: Vec::new(),
            body: Body::Fixed(
                serde_json::json!({
                    "type": "https://example.test/problems#error",
                    "title": "Error",
                    "status": status,
                    "detail": message,
                    "error": message,
                })
                .to_string(),
            ),
        }
    }

    /// The answer `503` of the creation when the queue of the target is full: the problem
    /// `queue-full`.
    fn queue_full(message: &str) -> Reply {
        Reply {
            route: None,
            status: 503,
            headers: Vec::new(),
            body: Body::Fixed(
                serde_json::json!({
                    "type": "https://example.test/problems#queue-full",
                    "title": "Queue full",
                    "status": 503,
                    "detail": message,
                    "error": message,
                })
                .to_string(),
            ),
        }
    }

    /// `204 No Content`.
    #[cfg(unix)]
    fn no_content() -> Reply {
        Reply {
            route: None,
            status: 204,
            headers: Vec::new(),
            body: Body::Fixed(String::new()),
        }
    }

    /// A problem detail with the type `slug`, such as `run-not-running` for the status `409`.
    #[cfg(unix)]
    fn problem(status: u16, slug: &str) -> Reply {
        Reply {
            route: None,
            status,
            headers: Vec::new(),
            body: Body::Fixed(
                serde_json::json!({
                    "type": format!("https://example.test/problems#{slug}"),
                    "title": "Problem",
                    "status": status,
                    "detail": "the run does not take input",
                    "error": "the run does not take input",
                })
                .to_string(),
            ),
        }
    }

    /// An error response of the old interface: the member `error` and no `type`.
    fn old_error(status: u16, message: &str) -> Reply {
        Reply {
            route: None,
            status,
            headers: Vec::new(),
            body: Body::Fixed(serde_json::json!({ "error": message }).to_string()),
        }
    }

    /// A response with a JSON body.
    fn json(body: &str) -> Reply {
        Reply {
            route: None,
            status: 200,
            headers: Vec::new(),
            body: Body::Fixed(body.to_string()),
        }
    }

    fn with_header(mut self, name: &'static str, value: &str) -> Reply {
        self.headers.push((name, value.to_string()));
        self
    }
}

struct Server {
    /// `http://127.0.0.1:<port>`.
    address: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl Server {
    fn requests(&self) -> Vec<Recorded> {
        self.requests
            .lock()
            .expect("the record is not poisoned")
            .clone()
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        308 => "Permanent Redirect",
        401 => "Unauthorized",
        404 => "Not Found",
        413 => "Payload Too Large",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

/// The replies of the script that no request used yet.
type Script = Mutex<Vec<Option<Reply>>>;

/// Takes the first unused reply that answers `request_line`.
fn take_reply(script: &Script, request_line: &str) -> Reply {
    let mut script = script.lock().expect("the script is not poisoned");
    for slot in script.iter_mut() {
        let matches = slot.as_ref().is_some_and(|reply| {
            reply
                .route
                .as_deref()
                .is_none_or(|prefix| request_line.starts_with(prefix))
        });
        if matches && let Some(reply) = slot.take() {
            return reply;
        }
    }
    Reply::old_error(404, "the fake server has no reply for this request")
}

fn handle(stream: TcpStream, script: &Script, log: &Mutex<Vec<Recorded>>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let request_line = format!(
        "{} {}",
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default()
    );
    let mut headers = Vec::new();
    loop {
        line.clear();
        reader.read_line(&mut line)?;
        let text = line.trim_end();
        if text.is_empty() {
            break;
        }
        if let Some((name, value)) = text.split_once(':') {
            headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let reply = take_reply(script, &request_line);
    log.lock()
        .expect("the record is not poisoned")
        .push(Recorded {
            request_line,
            headers,
            body,
        });

    let mut head = format!(
        "HTTP/1.1 {} {}\r\nConnection: close\r\n",
        reply.status,
        reason(reply.status)
    );
    let reply = &reply;
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    let mut out = stream;
    match &reply.body {
        Body::Fixed(text) => {
            head.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}",
                text.len()
            ));
            out.write_all(head.as_bytes())?;
        }
        Body::Stream { lines, complete } => {
            head.push_str(
                "Content-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\n\r\n",
            );
            out.write_all(head.as_bytes())?;
            for line in lines {
                out.write_all(format!("{:x}\r\n{line}\r\n", line.len()).as_bytes())?;
            }
            if *complete {
                out.write_all(b"0\r\n\r\n")?;
            }
        }
        Body::Flood(stalled) => {
            head.push_str(
                "Content-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\n\r\n",
            );
            out.write_all(head.as_bytes())?;
            out.set_write_timeout(Some(Duration::from_millis(500)))?;
            // A line of 1 KiB, as a chunk. At most 512 MiB: far more than the buffers of the
            // pipe and of the two sockets hold, so the loop ends by the stall.
            let line = format!("{{\"line\":\"{}\"}}\n", "x".repeat(1000));
            let chunk = format!("{:x}\r\n{line}\r\n", line.len());
            for _ in 0..(512 * 1024) {
                if out.write_all(chunk.as_bytes()).is_err() {
                    stalled.store(true, Ordering::SeqCst);
                    break;
                }
            }
            out.set_write_timeout(None)?;
            out.set_read_timeout(Some(Duration::from_secs(30)))?;
            let mut sink = [0_u8; 64];
            while matches!(reader.read(&mut sink), Ok(count) if count > 0) {}
            return Ok(());
        }
        Body::Hold(lines) => {
            head.push_str(
                "Content-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\n\r\n",
            );
            out.write_all(head.as_bytes())?;
            for line in lines {
                out.write_all(format!("{:x}\r\n{line}\r\n", line.len()).as_bytes())?;
            }
            out.flush()?;
            // The client sends nothing more. The read ends when it closes the connection. The
            // timeout is long: a test run under load can wait for the client for more than the
            // 10 seconds of the request, and a server that gave up then ended the run with exit
            // code 2 instead of the signal with 6.
            out.set_read_timeout(Some(Duration::from_secs(30)))?;
            let mut sink = [0_u8; 64];
            while matches!(reader.read(&mut sink), Ok(count) if count > 0) {}
            return Ok(());
        }
    }
    out.flush()?;
    out.shutdown(Shutdown::Both)
}

/// Starts a server with the replies of `replies`.
fn serve(replies: Vec<Reply>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local port is free");
    let address = format!(
        "http://{}",
        listener.local_addr().expect("the listener has an address")
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&requests);
    let script: Arc<Script> = Arc::new(Mutex::new(replies.into_iter().map(Some).collect()));
    // The threads end with the test process: a test that sends fewer requests leaves the
    // listener waiting in `accept`.
    std::thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            let (script, log) = (Arc::clone(&script), Arc::clone(&log));
            std::thread::spawn(move || {
                let _ = handle(stream, &script, &log);
            });
        }
    });
    Server { address, requests }
}

/// A scratch directory under `target`, removed when dropped.
fn scratch() -> tempfile::TempDir {
    let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch");
    fs::create_dir_all(&parent).expect("the scratch directory can be created");
    tempfile::tempdir_in(parent).expect("a scratch directory can be created")
}

fn image(directory: &Path) -> PathBuf {
    let path = directory.join("firmware.elf");
    fs::write(&path, IMAGE).expect("the image can be written");
    path
}

/// Runs the binary `program` with `arguments` and the token `token`, without the proxy
/// variables of the machine.
fn run_program(program: &str, arguments: &[&str], token: Option<&str>) -> Output {
    command_without_proxy(program, arguments, token)
        .output()
        .expect("the binary runs")
}

/// The command of `run_program`, not started yet.
fn command_without_proxy(program: &str, arguments: &[&str], token: Option<&str>) -> Command {
    let mut command = Command::new(program);
    command.args(arguments);
    for name in [
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
    ] {
        command.env_remove(name);
    }
    match token {
        Some(token) => command.env("NANOFLASH_TOKEN", token),
        None => command.env_remove("NANOFLASH_TOKEN"),
    };
    command
}

fn run(arguments: &[&str], token: Option<&str>) -> Output {
    run_program(env!("CARGO_BIN_EXE_nanoflash"), arguments, token)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn path_text(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

const RESULT_0: &str = r#"{"record":"server-result","exit-code":0,"timed-out-by-server":false}"#;
const RESULT_3: &str = r#"{"record":"server-result","exit-code":3,"timed-out-by-server":false}"#;

#[test]
fn the_output_is_printed_and_the_exit_code_is_the_one_of_the_server() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![
        Reply::created("r1"),
        Reply::stream(&[
            r#"{"timestamp":"2026-12-07T10:00:00.000Z","event":"connected","port":"/dev/ttyACM0"}"#,
            r#"{"timestamp":"2026-12-07T10:00:01.000Z","line":"hello"}"#,
            r#"{"timestamp":"2026-12-07T10:00:02.000Z","line":"world"}"#,
            r#"{"record":"server-log","text":"cargo test: 1 test failed"}"#,
            RESULT_3,
        ]),
    ]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "hello\nworld\n");
    assert_eq!(
        text(&output.stderr),
        "connected to /dev/ttyACM0\ncargo test: 1 test failed\n"
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let creation = &requests[0];
    assert_eq!(creation.request_line, "POST /targets/board-1/runs");
    assert_eq!(
        creation.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(creation.header("accept"), Some("application/json"));
    assert_eq!(creation.body, IMAGE);
    let output = &requests[1];
    assert_eq!(
        output.request_line,
        "GET /runs/r1/output?from=0&follow=true"
    );
    assert_eq!(output.header("accept"), Some("application/x-ndjson"));
    assert!(output.body.is_empty());
    for request in &requests {
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {TOKEN}").as_str())
        );
    }
}

#[test]
fn the_token_is_sent_in_no_other_place() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![Reply::created("r1"), Reply::stream(&[RESULT_0])]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(0));
    for request in &server.requests() {
        assert!(!request.request_line.contains(TOKEN));
    }
    assert!(!text(&output.stdout).contains(TOKEN));
    assert!(!text(&output.stderr).contains(TOKEN));
}

#[test]
fn the_end_conditions_are_percent_encoded_in_the_query() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![Reply::created("r1"), Reply::stream(&[RESULT_0])]);
    let output = run(
        &[
            "run",
            "--remote",
            &format!("{}/lab/", server.address),
            "--target",
            "board.1_a-b",
            "--until",
            "all tests passed",
            "--fail-on",
            "panicked at",
            "--fail-on",
            "a&b=c",
            "--timeout",
            "30s",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        server.requests()[0].request_line,
        "POST /lab/targets/board.1_a-b/runs?until=all%20tests%20passed&fail-on=panicked%20at&fail-on=a%26b%3Dc&timeout=30s"
    );
    assert_eq!(
        server.requests()[1].request_line,
        "GET /lab/runs/r1/output?from=0&follow=true"
    );
}

#[test]
fn json_lines_pass_through_unchanged() {
    let directory = scratch();
    let image = image(directory.path());
    let lines = [
        r#"{"timestamp":"2026-12-07T10:00:00.000Z","event":"connected","port":"/dev/ttyACM0"}"#,
        r#"{"timestamp":"2026-12-07T10:00:01.000Z","line":"hello"}"#,
        r#"{"record":"server-log","text":"stderr of the remote command"}"#,
        r#"{"timestamp":"2026-12-07T10:00:02.000Z","defmt":{"level":"info","message":"x","device_timestamp":null,"location":null}}"#,
        RESULT_3,
    ];
    let server = serve(vec![Reply::created("r1"), Reply::stream(&lines)]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            "--json",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(text(&output.stdout), format!("{}\n", lines.join("\n")));
    assert_eq!(text(&output.stderr), "");
}

#[test]
fn a_missing_token_is_an_input_error_and_nothing_is_sent() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![Reply::created("r1"), Reply::stream(&[RESULT_0])]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        None,
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"");
    let message = text(&output.stderr);
    assert!(
        message.starts_with("error: the environment variable NANOFLASH_TOKEN is not set"),
        "{message}"
    );
    assert!(server.requests().is_empty());

    // The same with an empty token and with JSON.
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            "--json",
            path_text(&image),
        ],
        Some(""),
    );
    assert_eq!(output.status.code(), Some(1));
    let last: Value = serde_json::from_slice(&output.stdout).expect("one JSON line");
    assert_eq!(last["event"], "error");
    assert_eq!(last["errors"][0]["class"], "input");
    assert!(server.requests().is_empty());
}

#[test]
fn a_stream_that_ends_without_a_result_asks_for_the_run_and_reports_a_lost_one() {
    let directory = scratch();
    let image = image(directory.path());
    // The server has no run `r1` any more when the command asks for it: it restarted.
    let lost = || Reply::error(404, "no run r1").route("GET /runs/r1");
    let cut = || Reply::cut(&[r#"{"line":"partial output"}"#]).route("GET /runs/r1/output");
    let server = serve(vec![Reply::created("r1"), cut(), lost()]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "partial output\n");
    assert_eq!(
        text(&output.stderr),
        "error: the run is lost: the server no longer has it, it may have restarted\n"
    );

    let server = serve(vec![Reply::created("r1"), cut(), lost()]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            "--json",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(2));
    let out = text(&output.stdout);
    let mut lines = out.lines();
    assert_eq!(lines.next(), Some(r#"{"line":"partial output"}"#));
    let last: Value = serde_json::from_str(lines.next().expect("an error line")).unwrap();
    assert_eq!(last["event"], "error");
    assert_eq!(last["errors"][0]["class"], "device");
    assert_eq!(lines.next(), None);
}

#[test]
fn the_output_is_resumed_after_a_cut() {
    let directory = scratch();
    let image = image(directory.path());
    let state =
        Reply::json(r#"{"identifier":"r1","state":"running","records":2}"#).route("GET /runs/r1");
    let server = serve(vec![
        Reply::created("r1"),
        Reply::cut(&[r#"{"line":"a"}"#, r#"{"line":"b"}"#]).route("GET /runs/r1/output?from=0"),
        state,
        Reply::stream(&[r#"{"line":"c"}"#, RESULT_3]).route("GET /runs/r1/output?from=2"),
    ]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    // Each record is printed once.
    assert_eq!(text(&output.stdout), "a\nb\nc\n");
    assert!(
        text(&output.stderr).contains("reading the output again from the record 2 in 1 seconds"),
        "{}",
        text(&output.stderr)
    );
    let lines: Vec<String> = server
        .requests()
        .iter()
        .map(|request| request.request_line.clone())
        .collect();
    assert_eq!(
        lines,
        [
            "POST /targets/board-1/runs",
            "GET /runs/r1/output?from=0&follow=true",
            "GET /runs/r1",
            "GET /runs/r1/output?from=2&follow=true",
        ]
    );
}

#[test]
fn the_errors_before_the_run_print_their_message_and_status() {
    let directory = scratch();
    let image = image(directory.path());
    for (status, message, words) in [
        (401, "token not accepted", "refused the token"),
        (404, "no target named board-1", "no such target"),
        (413, "image of 9000000 bytes, limit 4000000", "too large"),
    ] {
        let server = serve(vec![Reply::error(status, message)]);
        let output = run(
            &[
                "run",
                "--remote",
                &server.address,
                "--target",
                "board-1",
                path_text(&image),
            ],
            Some(TOKEN),
        );
        assert_eq!(output.status.code(), Some(1), "{status}");
        assert_eq!(output.stdout, b"", "{status}");
        let error = text(&output.stderr);
        assert!(error.starts_with("error: "), "{error}");
        assert!(error.contains(words), "{error}");
        assert!(
            error.contains(&format!("(HTTP {status}): {message}")),
            "{error}"
        );
        assert_eq!(server.requests().len(), 1, "{status}");
    }
}

#[test]
fn an_old_server_is_told_apart_from_an_unknown_target() {
    let directory = scratch();
    let image = image(directory.path());
    let arguments = |address: &str| {
        run(
            &[
                "run",
                "--remote",
                address,
                "--target",
                "board-1",
                path_text(&image),
            ],
            Some(TOKEN),
        )
    };
    // A server of the old interface has no path for a run: `404` and a body without `type`.
    let server = serve(vec![Reply::old_error(404, "no such address")]);
    let output = arguments(&server.address);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stderr),
        "error: the server is older than this client: update nanoflash-server\n"
    );
    assert_eq!(server.requests().len(), 1);

    // A server of this interface answers an unknown target with a problem detail.
    let server = serve(vec![Reply::error(404, "no target named board-1")]);
    let output = arguments(&server.address);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("(HTTP 404): no target named board-1"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_redirect_names_the_address_to_use() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![Reply {
        route: None,
        status: 308,
        headers: vec![(
            "Location",
            "https://lab.example/targets/board-1/runs".to_string(),
        )],
        body: Body::Fixed(String::new()),
    }]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("https://lab.example/targets/board-1/runs"),
        "{}",
        text(&output.stderr)
    );
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn a_full_queue_is_an_error_unless_the_command_waits() {
    let directory = scratch();
    let image = image(directory.path());
    let busy = || Reply::queue_full("the queue holds 8 runs").with_header("Retry-After", "0");

    let server = serve(vec![
        busy(),
        Reply::created("r1"),
        Reply::stream(&[RESULT_0]),
    ]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(
        text(&output.stderr).contains("(HTTP 503): the queue holds 8 runs"),
        "{}",
        text(&output.stderr)
    );
    assert_eq!(server.requests().len(), 1);

    // With a wait, the command sends the same image again and says so on standard error.
    let server = serve(vec![
        busy(),
        busy(),
        Reply::created("r1"),
        Reply::stream(&[r#"{"line":"ran"}"#, RESULT_0]),
    ]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            "--queue-wait",
            "1m",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "ran\n");
    assert_eq!(
        text(&output.stderr)
            .matches("the queue of the server is full (HTTP 503)")
            .count(),
        2
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    assert!(requests[..3].iter().all(|request| request.body == IMAGE));
    assert_eq!(
        requests[3].request_line,
        "GET /runs/r1/output?from=0&follow=true"
    );

    // A wait that the server asks for and the option does not allow ends the command at once.
    let server = serve(vec![
        Reply::queue_full("the queue holds 8 runs").with_header("Retry-After", "120"),
        Reply::created("r1"),
        Reply::stream(&[RESULT_0]),
    ]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            "--queue-wait",
            "5s",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn a_server_that_is_not_there_is_a_failure_of_the_device() {
    let directory = scratch();
    let image = image(directory.path());
    // A server that closes each connection at once, before it reads the request. A port that
    // is closed again could be taken by another test before the command connects.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            drop(stream);
        }
    });
    let output = run(
        &[
            "run",
            "--remote",
            &address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(
        text(&output.stderr).starts_with(&format!("error: cannot reach the server at {address}")),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn the_targets_are_listed() {
    let body = r#"[{"name":"nano33ble-1","busy":false},{"name":"esp32-s3-lab","busy":true}]"#;
    let server = serve(vec![Reply::json(body), Reply::json(body)]);
    let output = run(
        &["run", "--remote", &server.address, "--list-targets"],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "nano33ble-1   free\nesp32-s3-lab  busy\n"
    );

    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--list-targets",
            "--json",
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(0));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["ok"], true);
    assert_eq!(document["targets"][0]["name"], "nano33ble-1");
    assert_eq!(document["targets"][1]["busy"], true);

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.request_line, "GET /targets");
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {TOKEN}").as_str())
        );
        assert!(request.body.is_empty());
    }
}

#[test]
fn listing_the_targets_needs_the_token_and_reports_a_refusal() {
    let server = serve(vec![Reply::error(401, "token not accepted")]);
    let output = run(
        &["run", "--remote", &server.address, "--list-targets"],
        None,
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(server.requests().is_empty());

    let output = run(
        &["run", "--remote", &server.address, "--list-targets"],
        Some("wrong"),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("(HTTP 401): token not accepted"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn the_options_of_a_local_board_are_refused_with_remote() {
    let directory = scratch();
    let image = image(directory.path());
    for option in [["--port", "/dev/ttyACM0"], ["--board", "board.toml"]] {
        let output = run(
            &[
                "run",
                "--remote",
                "http://127.0.0.1:1",
                "--target",
                "board-1",
                option[0],
                option[1],
                path_text(&image),
            ],
            Some(TOKEN),
        );
        assert_eq!(output.status.code(), Some(1));
        assert!(
            text(&output.stderr).contains("cannot be used with"),
            "{}",
            text(&output.stderr)
        );
    }
    // The options of the remote mode need --remote, and a run needs --target.
    let output = run(
        &["run", "--target", "board-1", path_text(&image)],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("--remote"),
        "{}",
        text(&output.stderr)
    );
    let output = run(
        &["run", "--remote", "http://127.0.0.1:1", path_text(&image)],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("--target"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn cargo_nanoflash_accepts_the_remote_mode_as_a_cargo_runner() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![
        Reply::created("r1"),
        Reply::stream(&[r#"{"line":"from the board"}"#, RESULT_0]),
    ]);
    // Cargo runs `cargo-nanoflash nanoflash <runner arguments> <executable>`: the image is the
    // last argument.
    let output = run_program(
        env!("CARGO_BIN_EXE_cargo-nanoflash"),
        &[
            "nanoflash",
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "from the board\n");
    assert_eq!(server.requests()[0].body, IMAGE);
}

#[test]
fn the_end_conditions_are_refused_before_the_request_as_on_a_local_run() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![Reply::created("r1"), Reply::stream(&[RESULT_0])]);
    for (option, value, words) in [
        ("--timeout", "1.5s", "is not an integer"),
        ("--timeout", "0s", "is zero"),
        ("--timeout", "169h", "longer than 7 days"),
        ("--until", "", "needs a text"),
        ("--fail-on", "", "needs a text"),
    ] {
        let output = run(
            &[
                "run",
                "--remote",
                &server.address,
                "--target",
                "board-1",
                option,
                value,
                path_text(&image),
            ],
            Some(TOKEN),
        );
        assert_eq!(output.status.code(), Some(1), "{option} {value}");
        let error = text(&output.stderr);
        assert!(error.contains(option) && error.contains(words), "{error}");
    }
    // A time with a space is valid, as on a local run, and goes to the server in seconds.
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            "--timeout",
            "2 m",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].request_line,
        "POST /targets/board-1/runs?timeout=120s"
    );
}

#[test]
fn the_result_record_is_printed_as_a_note_and_its_line_is_not_output() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![
        Reply::created("r1"),
        Reply::stream(&[
            r#"{"timestamp":"2026-12-07T10:00:01.000Z","line":"thread main panicked"}"#,
            r#"{"timestamp":"2026-12-07T10:00:01.000Z","event":"result","result":"failed","matched":"panicked","line":"thread main panicked"}"#,
            r#"{"record":"server-result","exit-code":4,"timed-out-by-server":false}"#,
        ]),
    ]);
    let output = run(
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(text(&output.stdout), "thread main panicked\n");
    assert_eq!(text(&output.stderr), "result: failed, found \"panicked\"\n");
}

#[test]
fn a_target_name_that_is_not_a_path_segment_is_refused_before_the_request() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![Reply::created("r1"), Reply::stream(&[RESULT_0])]);
    for name in ["..", ".", "a/b", "my board"] {
        let output = run(
            &[
                "run",
                "--remote",
                &server.address,
                "--target",
                name,
                path_text(&image),
            ],
            Some(TOKEN),
        );
        assert_eq!(output.status.code(), Some(1), "{name}");
        assert!(
            text(&output.stderr).contains("is not the name of a target"),
            "{}",
            text(&output.stderr)
        );
    }
    assert!(server.requests().is_empty());
}

/// Whether the command sends an `http://` request to a proxy of the environment. It must not:
/// the proxy would read the token and the image. The proxy of the test is a listener that
/// records whether anything connects.
#[test]
fn an_http_address_does_not_use_the_proxy_of_the_environment() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![Reply::created("r1"), Reply::stream(&[RESULT_0])]);
    let proxy = TcpListener::bind("127.0.0.1:0").expect("a local port is free");
    let proxy_address = format!("http://{}", proxy.local_addr().expect("an address"));
    proxy.set_nonblocking(true).expect("the listener can poll");
    let mut command = command_without_proxy(
        env!("CARGO_BIN_EXE_nanoflash"),
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    for name in ["http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"] {
        command.env(name, &proxy_address);
    }
    let output = command.output().expect("the binary runs");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(server.requests().len(), 2);
    assert!(
        proxy.accept().is_err(),
        "the command connected to the proxy"
    );
}

/// What the test waits for before it sends the signal.
#[cfg(unix)]
enum Ready {
    /// This many bytes on standard output.
    Output(usize),
    /// A line on standard error.
    ErrorLine,
}

/// Starts the command against a server that sends `replies` and takes a cancel, waits until `ready`, sends it
/// `signal`, and returns its output. A run that the server holds open, or a queue that is full,
/// can end only by the signal.
#[cfg(unix)]
fn run_until_signal(
    mut replies: Vec<Reply>,
    extra: &[&str],
    ready: &Ready,
    signal: &str,
) -> (Output, Server, String) {
    let directory = scratch();
    let image = image(directory.path());
    // The server takes the cancel that the signal sends, unless a reply of the test answers it
    // first.
    replies.push(Reply {
        status: 202,
        ..Reply::json("{}").route("POST /runs/r1/cancel")
    });
    let server = serve(replies);
    let mut arguments = vec!["run", "--remote", &server.address, "--target", "board-1"];
    arguments.extend_from_slice(extra);
    arguments.push(path_text(&image));
    let mut command =
        command_without_proxy(env!("CARGO_BIN_EXE_nanoflash"), &arguments, Some(TOKEN));
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the binary starts");
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = BufReader::new(child.stderr.take().expect("piped"));
    let mut before = (String::new(), String::new());
    match ready {
        Ready::Output(count) => {
            let mut bytes = vec![0; *count];
            stdout.read_exact(&mut bytes).expect("the output comes");
            before.0 = text(&bytes);
        }
        Ready::ErrorLine => {
            stderr
                .read_line(&mut before.1)
                .expect("the error line comes");
        }
    }
    let status = Command::new("kill")
        .args([&format!("-{signal}"), &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(status.success());
    let mut rest = String::new();
    stdout.read_to_string(&mut rest).expect("the output ends");
    stderr
        .read_to_string(&mut before.1)
        .expect("the error output ends");
    let status = child.wait().expect("the command ends");
    let output = Output {
        status,
        stdout: format!("{}{rest}", before.0).into_bytes(),
        stderr: before.1.clone().into_bytes(),
    };
    (output, server, before.1)
}

#[cfg(unix)]
#[test]
fn a_signal_during_a_run_with_end_conditions_exits_with_6() {
    for signal in ["INT", "TERM", "HUP"] {
        let (output, server, _) = run_until_signal(
            vec![Reply::created("r1"), Reply::hold(&[r#"{"line":"hello"}"#])],
            &["--until", "all tests passed"],
            &Ready::Output(6),
            signal,
        );
        assert_eq!(
            output.status.code(),
            Some(6),
            "{signal}: {}",
            text(&output.stderr)
        );
        assert_eq!(text(&output.stdout), "hello\n");
        assert_eq!(
            text(&output.stderr),
            "result: interrupted, the run was not complete\n",
            "{signal}"
        );
        // The creation, the output and the cancel.
        assert_eq!(server.requests().len(), 3);
    }
}

#[cfg(unix)]
#[test]
fn a_signal_closes_an_open_device_line_before_the_result() {
    let (output, _, _) = run_until_signal(
        vec![
            Reply::created("r1"),
            Reply::hold(&[r#"{"line":"login: ","complete":false}"#]),
        ],
        &["--until", "all tests passed"],
        &Ready::Output(7),
        "INT",
    );
    assert_eq!(output.status.code(), Some(6), "{}", text(&output.stderr));
    // The line feed that closes the line is on standard output, before the result.
    assert_eq!(text(&output.stdout), "login: \n");
    assert_eq!(
        text(&output.stderr),
        "result: interrupted, the run was not complete\n"
    );
}

#[cfg(unix)]
#[test]
fn a_signal_in_the_json_mode_ends_with_the_result_record() {
    let (output, _, _) = run_until_signal(
        vec![Reply::created("r1"), Reply::hold(&[r#"{"line":"hello"}"#])],
        &["--timeout", "1h", "--json"],
        &Ready::Output(r#"{"line":"hello"}"#.len() + 1),
        "INT",
    );
    assert_eq!(output.status.code(), Some(6), "{}", text(&output.stderr));
    let output_text = text(&output.stdout);
    let lines: Vec<&str> = output_text.lines().collect();
    assert_eq!(lines.len(), 2, "{output_text}");
    assert_eq!(lines[0], r#"{"line":"hello"}"#);
    let record: Value = serde_json::from_str(lines[1]).expect("the last line is JSON");
    assert_eq!(record["event"], "result");
    assert_eq!(record["result"], "interrupted");
    assert_eq!(text(&output.stderr), "");
}

#[cfg(unix)]
#[test]
fn a_signal_during_a_run_without_end_conditions_exits_with_0_as_a_local_run_does() {
    let (output, _, _) = run_until_signal(
        vec![Reply::created("r1"), Reply::hold(&[r#"{"line":"hello"}"#])],
        &[],
        &Ready::Output(6),
        "INT",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stderr), "");
}

#[cfg(unix)]
#[test]
fn a_signal_while_the_command_waits_for_a_place_in_the_queue_exits_with_6() {
    // The server has a full queue and asks the command to come back in 30 seconds. The command
    // waits, and the signal ends the wait.
    let busy = Reply::queue_full("queue full").with_header("Retry-After", "30");
    let (output, server, _) = run_until_signal(
        vec![busy],
        &["--until", "done", "--queue-wait", "10m"],
        &Ready::ErrorLine,
        "TERM",
    );
    assert_eq!(output.status.code(), Some(6), "{}", text(&output.stderr));
    assert_eq!(output.stdout, b"");
    assert_eq!(
        text(&output.stderr),
        "the queue of the server is full (HTTP 503): sending again in 30 seconds, after 0 of 600 seconds of --queue-wait\nresult: interrupted, the run was not complete\n"
    );
    assert_eq!(server.requests().len(), 1);
}

/// A reader that stops reading standard output blocks the command inside a write. A signal
/// must still end it. The test gives the command a pipe that nobody reads, and a server that
/// floods it with output until the server sees the stall.
#[cfg(unix)]
#[test]
fn a_signal_ends_the_command_while_standard_output_is_full() {
    let directory = scratch();
    let image = image(directory.path());
    let stalled = Arc::new(AtomicBool::new(false));
    let server = serve(vec![Reply::created("r1"), Reply::flood(&stalled)]);
    let mut command = command_without_proxy(
        env!("CARGO_BIN_EXE_nanoflash"),
        &[
            "run",
            "--remote",
            &server.address,
            "--target",
            "board-1",
            "--until",
            "never appears",
            path_text(&image),
        ],
        Some(TOKEN),
    );
    // The pipe is open, and the test never reads it.
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the binary starts");
    // The command stops reading the connection when its write blocks, then the buffers of the
    // sockets fill, and the server sees a write that does not end.
    let start = std::time::Instant::now();
    while !stalled.load(Ordering::SeqCst) {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the server never saw the stall"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let status = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(status.success());
    // The handler waits `SIGNAL_LIMIT` (3 seconds) at most for the lock that the blocked write
    // holds. Then it ends the command with 6. Poll until the command ends: the limit is far above that.
    let signalled = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("the child can be polled") {
            break status;
        }
        if signalled.elapsed() > Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the command was still running 15 s after the signal");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(6));
}

/// Runs the command with `input` on a pipe that stays open, against a server with `replies` and
/// a hold of the output. When the server has seen `inputs` requests of input, the command gets
/// `SIGINT`. Returns the output and the server.
#[cfg(unix)]
fn run_with_piped_input(replies: Vec<Reply>, input: &[u8], inputs: usize) -> (Output, Server) {
    run_with_piped_input_and_options(replies, &[], input, inputs)
}

/// `run_with_piped_input` with more options for the command.
#[cfg(unix)]
fn run_with_piped_input_and_options(
    mut replies: Vec<Reply>,
    options: &[&str],
    input: &[u8],
    inputs: usize,
) -> (Output, Server) {
    let directory = scratch();
    let image = image(directory.path());
    // The server takes the cancel that the signal sends.
    replies.push(Reply {
        status: 202,
        ..Reply::json("{}").route("POST /runs/r1/cancel")
    });
    let server = serve(replies);
    let mut arguments = vec![
        "run",
        "--remote",
        &server.address,
        "--target",
        "board-1",
        path_text(&image),
    ];
    arguments.extend_from_slice(options);
    let mut command =
        command_without_proxy(env!("CARGO_BIN_EXE_nanoflash"), &arguments, Some(TOKEN));
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the binary starts");
    // The pipe stays open until the end of the test: the command does not see an end of input.
    let mut stdin = child.stdin.take().expect("piped");
    stdin.write_all(input).expect("the input can be written");
    let count = || {
        server
            .requests()
            .iter()
            .filter(|request| request.request_line == "POST /runs/r1/input")
            .count()
    };
    let start = std::time::Instant::now();
    while count() < inputs {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the server got {} requests of input",
            count()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(status.success());
    let output = child.wait_with_output().expect("the command ends");
    drop(stdin);
    (output, server)
}

/// The bodies of the requests of input that `server` got, in order.
#[cfg(unix)]
fn input_bodies(server: &Server) -> Vec<Vec<u8>> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.request_line == "POST /runs/r1/input")
        .map(|request| request.body)
        .collect()
}

/// Each line of standard input goes to the server in its own request, in order, while the run
/// goes on.
#[cfg(unix)]
#[test]
fn standard_input_lines_reach_the_server() {
    let (output, server) = run_with_piped_input(
        vec![
            Reply::created("r1"),
            Reply::hold(&[r#"{"line":"hello"}"#]).route("GET /runs/r1/output"),
            Reply::no_content().route("POST /runs/r1/input"),
            Reply::no_content().route("POST /runs/r1/input"),
        ],
        b"one\ntwo\n",
        2,
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        input_bodies(&server),
        [b"one\n".to_vec(), b"two\n".to_vec()]
    );
    for request in server
        .requests()
        .iter()
        .filter(|request| request.request_line == "POST /runs/r1/input")
    {
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {TOKEN}").as_str())
        );
    }
}

/// With `--raw`, the creation request has `raw=true`, and a pipe on standard input gives its
/// bytes to the server unchanged: the carriage return, the line feed and the byte of Ctrl-C
/// (`0x03`, which is a byte like the others without a terminal).
#[cfg(unix)]
#[test]
fn raw_standard_input_reaches_the_server_unchanged() {
    let (output, server) = run_with_piped_input_and_options(
        vec![
            Reply::created("r1"),
            Reply::hold(&[r#"{"line":"hello"}"#]).route("GET /runs/r1/output"),
            Reply::no_content().route("POST /runs/r1/input"),
        ],
        &["--raw"],
        b"ab\r\n\x03no end",
        1,
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let creation = &server.requests()[0];
    assert_eq!(creation.request_line, "POST /targets/board-1/runs?raw=true");
    assert_eq!(input_bodies(&server).concat(), b"ab\r\n\x03no end");
}

/// With `--raw`, a standard input that closes at once does not end the run. The command goes on
/// until the run ends and exits with the code of the run. It sends no input.
#[test]
fn a_closed_standard_input_under_raw_does_not_change_the_exit_code() {
    let directory = scratch();
    let image = image(directory.path());
    let server = serve(vec![
        Reply::created("r1"),
        Reply::stream(&[r#"{"line":"hello"}"#, RESULT_3]),
    ]);
    let arguments = [
        "run",
        "--remote",
        &server.address,
        "--target",
        "board-1",
        "--raw",
        path_text(&image),
    ];
    let mut command =
        command_without_proxy(env!("CARGO_BIN_EXE_nanoflash"), &arguments, Some(TOKEN));
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the binary starts");
    // The pipe closes at once: the command reads an end of input.
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("the command ends");
    assert_eq!(output.status.code(), Some(3), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "hello\n");
    let requests = server.requests();
    assert_eq!(
        requests[0].request_line,
        "POST /targets/board-1/runs?raw=true"
    );
    assert!(
        requests
            .iter()
            .all(|request| request.request_line != "POST /runs/r1/input"),
        "{requests:?}"
    );
}

/// Without `--raw`, the creation request has no new parameter: an older server must work.
#[cfg(unix)]
#[test]
fn without_raw_the_creation_request_has_no_raw_parameter() {
    let (_, server) = run_with_piped_input(
        vec![
            Reply::created("r1"),
            Reply::hold(&[r#"{"line":"hello"}"#]).route("GET /runs/r1/output"),
            Reply::no_content().route("POST /runs/r1/input"),
        ],
        b"one\n",
        1,
    );
    assert_eq!(
        server.requests()[0].request_line,
        "POST /targets/board-1/runs"
    );
}

/// Input that comes before the run starts is not lost: the server refuses it while the run is
/// queued, and the command sends it again until the run takes it.
#[cfg(unix)]
#[test]
fn input_given_before_the_run_starts_reaches_the_run() {
    let queued = Reply::json(r#"{"identifier":"r1","state":"queued","queue-position":1}"#)
        .route("GET /runs/r1");
    let (output, server) = run_with_piped_input(
        vec![
            Reply::created("r1"),
            Reply::hold(&[r#"{"line":"hello"}"#]).route("GET /runs/r1/output"),
            Reply::problem(409, "run-not-running").route("POST /runs/r1/input"),
            queued,
            Reply::no_content().route("POST /runs/r1/input"),
        ],
        b"start\n",
        2,
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    // The same line goes twice: refused while queued, taken after the wait.
    assert_eq!(
        input_bodies(&server),
        [b"start\n".to_vec(), b"start\n".to_vec()]
    );
    let lines: Vec<String> = server
        .requests()
        .iter()
        .map(|request| request.request_line.clone())
        .filter(|line| !line.starts_with("GET /runs/r1/output"))
        .collect();
    assert_eq!(
        lines[..4],
        [
            "POST /targets/board-1/runs",
            "POST /runs/r1/input",
            "GET /runs/r1",
            "POST /runs/r1/input"
        ]
    );
    // The command says nothing about the refusal.
    assert_eq!(text(&output.stderr), "");
}

/// A signal asks the server to cancel the run, and the command ends with 6 within the limit of
/// the handler.
#[cfg(unix)]
#[test]
fn a_signal_cancels_the_run_on_the_server() {
    let (output, server, _) = run_until_signal(
        vec![
            Reply::created("r1"),
            Reply::hold(&[r#"{"line":"hello"}"#]).route("GET /runs/r1/output"),
        ],
        &["--until", "all tests passed"],
        &Ready::Output(6),
        "INT",
    );
    assert_eq!(output.status.code(), Some(6), "{}", text(&output.stderr));
    // The server confirmed the cancel: the command says nothing about it.
    assert_eq!(
        text(&output.stderr),
        "result: interrupted, the run was not complete\n"
    );
    let requests = server.requests();
    let cancels: Vec<&Recorded> = requests
        .iter()
        .filter(|request| request.request_line == "POST /runs/r1/cancel")
        .collect();
    assert_eq!(cancels.len(), 1, "{requests:?}");
    assert_eq!(
        cancels[0].header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );

    // A server that refuses the cancel: the command says that the run ends at its time limit.
    let (output, _, _) = run_until_signal(
        vec![
            Reply::created("r1"),
            Reply::hold(&[r#"{"line":"hello"}"#]).route("GET /runs/r1/output"),
            Reply::error(503, "the server is stopping").route("POST /runs/r1/cancel"),
        ],
        &["--until", "all tests passed"],
        &Ready::Output(6),
        "TERM",
    );
    assert_eq!(output.status.code(), Some(6), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stderr),
        "the server did not confirm the cancel: the run ends at its time limit on the server\nresult: interrupted, the run was not complete\n"
    );
}

/// The run reports its result, and the server has not sent `server-result` yet: it does that
/// after the command exited and its output is read. A signal in between must print no second
/// result and must not replace the exit code with 6.
#[cfg(unix)]
#[test]
fn a_signal_after_the_result_of_the_run_adds_no_result() {
    const RESULT: &str = r#"{"event":"result","result":"passed","matched":"done","line":"done"}"#;
    let reply = || Reply::hold(&[r#"{"line":"done"}"#, RESULT]);

    // Text: the note is on standard error. The signal comes after it.
    let (output, _, _) = run_until_signal(
        vec![Reply::created("r1"), reply()],
        &["--until", "done"],
        &Ready::ErrorLine,
        "INT",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "done\n");
    assert_eq!(text(&output.stderr), "result: passed, found \"done\"\n");

    // JSON: the two lines are on standard output. The signal comes after them.
    let both = format!("{}\n{RESULT}\n", r#"{"line":"done"}"#);
    let (output, _, _) = run_until_signal(
        vec![Reply::created("r1"), reply()],
        &["--until", "done", "--json"],
        &Ready::Output(both.len()),
        "INT",
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), both);
    assert_eq!(text(&output.stderr), "");
}
