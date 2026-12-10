//! The input of a run: the bytes that a client sends reach the standard input of the command, in
//! order, and a command that does not read gives a `503`. The server is a process, with
//! `tests/fake-nanoflash` as its `nanoflash` command: the script of each test is the firmware.

#![cfg(unix)]

mod common;

use common::*;
use hyper::StatusCode;
use std::path::Path;
use std::time::{Duration, Instant};

/// A script that copies its standard input to the file `file`, until it is stopped.
fn copy_to(file: &Path) -> String {
    format!("cat > {}\n", file.display())
}

/// Create a run of `script` on `board-1` and wait until it runs. Return its identifier.
async fn start(server: &Server, script: &str) -> String {
    let (status, _, run) = server.create("board-1", "", script.to_string()).await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let identifier = run["identifier"].as_str().unwrap().to_string();
    wait_running(server, &identifier).await;
    identifier
}

/// Wait at most 10 s until the run `identifier` is running.
async fn wait_running(server: &Server, identifier: &str) {
    let start = Instant::now();
    loop {
        let (status, run) = server.get_run(identifier).await;
        assert_eq!(status, StatusCode::OK, "{run}");
        if run["state"] == "running" {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the run did not start: {run}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `POST /runs/{identifier}/input`.
async fn input(
    server: &Server,
    identifier: &str,
    body: impl Into<bytes::Bytes>,
) -> (StatusCode, hyper::HeaderMap, String) {
    server
        .call(
            "POST",
            &format!("/runs/{identifier}/input"),
            Some(TOKEN),
            body,
        )
        .await
}

/// Send requests of 64 KiB until one answers `503`: the pipe of the command is full. The size of
/// the pipe depends on the system, so the test sends at most 64 requests (4 MiB). Return the
/// answer, and the time that the request waited.
async fn fill_pipe(server: &Server, identifier: &str) -> (hyper::HeaderMap, String, Duration) {
    for _ in 0..64 {
        let start = Instant::now();
        let (status, headers, body) = input(server, identifier, vec![b'a'; 65536]).await;
        if status == StatusCode::SERVICE_UNAVAILABLE {
            return (headers, body, start.elapsed());
        }
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    panic!("the pipe of the command did not fill");
}

/// Wait at most 10 s until the file `path` holds `expected`.
async fn wait_content(path: &Path, expected: &[u8]) {
    let start = Instant::now();
    loop {
        let content = std::fs::read(path).unwrap_or_default();
        if content == expected {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the file {} holds {} bytes, not the {} that the test expects",
            path.display(),
            content.len(),
            expected.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Cancel the run, and wait until it is finished.
async fn cancel(server: &Server, identifier: &str) {
    let (status, _, body) = server
        .call(
            "POST",
            &format!("/runs/{identifier}/cancel"),
            Some(TOKEN),
            "",
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    server.wait_finished(identifier).await;
}

/// Three inputs arrive in the order in which the client sent them.
#[tokio::test]
async fn input_reaches_the_command_in_order() {
    let server = Server::start(&[]);
    let file = server.path("received");
    let identifier = start(&server, &copy_to(&file)).await;
    for text in ["a\n", "b\n", "c\n"] {
        let (status, _, body) = input(&server, &identifier, text).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert_eq!(body, "");
    }
    wait_content(&file, b"a\nb\nc\n").await;
    cancel(&server, &identifier).await;
    assert_eq!(std::fs::read(&file).unwrap(), b"a\nb\nc\n");
}

/// The lock of the run keeps the bytes of two requests apart.
#[tokio::test]
async fn two_concurrent_inputs_do_not_mix() {
    let server = Server::start(&[]);
    let file = server.path("received");
    let identifier = start(&server, &copy_to(&file)).await;
    let block = |letter: u8| {
        let mut block = vec![letter; 32767];
        block.push(b'\n');
        block
    };
    let (first, second) = tokio::join!(
        input(&server, &identifier, block(b'a')),
        input(&server, &identifier, block(b'b')),
    );
    assert_eq!(first.0, StatusCode::NO_CONTENT, "{}", first.2);
    assert_eq!(second.0, StatusCode::NO_CONTENT, "{}", second.2);
    let a_then_b = [block(b'a'), block(b'b')].concat();
    let b_then_a = [block(b'b'), block(b'a')].concat();
    let start = Instant::now();
    let content = loop {
        let content = std::fs::read(&file).unwrap_or_default();
        if content.len() >= a_then_b.len() {
            break content;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the file holds {} bytes",
            content.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    cancel(&server, &identifier).await;
    assert!(
        content == a_then_b || content == b_then_a,
        "the blocks of the two inputs are mixed"
    );
}

/// An empty body is a success, and the command gets no byte.
#[tokio::test]
async fn an_empty_input_is_accepted_and_writes_nothing() {
    let server = Server::start(&[]);
    let file = server.path("received");
    let identifier = start(&server, &copy_to(&file)).await;
    assert!(wait_file(&file).await);
    let (status, _, body) = input(&server, &identifier, "").await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(std::fs::read(&file).unwrap(), b"");
    // The pipe still works after an empty input.
    let (status, _, body) = input(&server, &identifier, "x\n").await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    wait_content(&file, b"x\n").await;
    cancel(&server, &identifier).await;
}

/// A run that waits for its board, and a run that ended, take no input.
#[tokio::test]
async fn input_to_a_queued_or_finished_run_is_409() {
    let server = Server::start(&[]);
    let (status, _, first) = server.create("board-1", "", held(&server)).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    server.wait_busy("board-1").await;
    let (status, _, queued) = server.create("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED, "{queued}");
    assert_eq!(queued["state"], "queued");
    let queued = queued["identifier"].as_str().unwrap();

    let (status, headers, body) = input(&server, queued, "a\n").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    problem(status, &headers, &body, "run-not-running");

    std::fs::write(server.path("release"), "").unwrap();
    let finished = server.wait_finished(queued).await;
    assert_eq!(finished["state"], "finished");
    let (status, headers, body) = input(&server, queued, "a\n").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    problem(status, &headers, &body, "run-finished");
}

/// At most 64 KiB for each request.
#[tokio::test]
async fn input_above_64_kib_is_413() {
    let server = Server::start(&[]);
    let file = server.path("received");
    let identifier = start(&server, &copy_to(&file)).await;
    assert!(wait_file(&file).await);
    let (status, headers, body) = input(&server, &identifier, vec![b'a'; 65537]).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    problem(status, &headers, &body, "input-too-large");
    // The refused input reached nothing.
    assert_eq!(std::fs::read(&file).unwrap(), b"");
    let (status, _, body) = input(&server, &identifier, vec![b'a'; 65536]).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    wait_content(&file, &vec![b'a'; 65536]).await;
    cancel(&server, &identifier).await;
}

/// A command that does not read fills the pipe. The next request waits for the client timeout, then
/// gives a `503` that tells how many bytes it wrote.
#[tokio::test]
async fn a_command_that_does_not_read_gives_503_within_the_client_timeout() {
    let server = Server::start(&[("client-timeout", "\"1s\"")]);
    let identifier = start(&server, "sleep 10\n").await;
    let (headers, body, waited) = fill_pipe(&server, &identifier).await;
    let value = problem(
        StatusCode::SERVICE_UNAVAILABLE,
        &headers,
        &body,
        "input-full",
    );
    assert_eq!(headers["retry-after"], "1");
    let written = value["written"].as_u64().unwrap();
    assert!(written <= 65536, "{written}");
    assert!(
        waited >= Duration::from_secs(1) && waited <= Duration::from_secs(3),
        "the answer took {waited:?}"
    );
    cancel(&server, &identifier).await;
}

/// A body that stops before its announced length gives a `408` after the client timeout, and
/// nothing reaches the command.
#[tokio::test]
async fn a_body_that_stops_gives_408_within_the_client_timeout() {
    let server = Server::start(&[("client-timeout", "\"1s\"")]);
    let file = server.path("received");
    let identifier = start(&server, &copy_to(&file)).await;
    assert!(wait_file(&file).await);
    let head = format!(
        "POST /runs/{identifier}/input HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Bearer {TOKEN}\r\ncontent-length: 100\r\n\r\n"
    );
    let start = Instant::now();
    let (status, headers, body) = raw_exchange(&server, &head, b"abc").await;
    let waited = start.elapsed();
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{body}");
    problem(status, &headers, &body, "input-too-slow");
    assert!(
        waited >= Duration::from_secs(1) && waited <= Duration::from_secs(3),
        "the answer took {waited:?}"
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"");
    cancel(&server, &identifier).await;
}

/// A command that closed its standard input takes no more input.
#[tokio::test]
async fn a_command_that_closed_its_input_gives_409() {
    let server = Server::start(&[]);
    let identifier = start(&server, "exec 0<&-\nsleep 10\n").await;
    // The script closes its input a moment after it starts: until then, a byte is accepted.
    let start = Instant::now();
    loop {
        let (status, headers, body) = input(&server, &identifier, "a\n").await;
        if status == StatusCode::CONFLICT {
            let value = problem(status, &headers, &body, "run-not-running");
            let detail = value["detail"].as_str().unwrap();
            assert!(
                detail.contains("closed its standard input or ended"),
                "{detail}"
            );
            break;
        }
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the input of the command stayed open"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    cancel(&server, &identifier).await;
}

/// A request that waits for a full pipe does not hold the run back: the run ends when its command
/// ends, and the request gets a `409`, not a wait for the client timeout.
#[tokio::test]
async fn a_blocked_input_does_not_hold_the_run_back() {
    // The client timeout is 3 s: the cancel must end the request far before.
    let server = Server::start(&[("client-timeout", "\"3s\"")]);
    let identifier = start(&server, "sleep 10\n").await;
    fill_pipe(&server, &identifier).await;
    let blocked = {
        let address = server.address.clone();
        let path = format!("/runs/{identifier}/input");
        tokio::spawn(
            async move { call(&address, "POST", &path, Some(TOKEN), vec![b'b'; 65536]).await },
        )
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!blocked.is_finished(), "the request did not wait");

    let start = Instant::now();
    cancel(&server, &identifier).await;
    let (status, headers, body) = blocked.await.unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the run and the request ended after {:?}",
        start.elapsed()
    );
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let slug = if body.contains("run-finished") {
        "run-finished"
    } else {
        "run-not-running"
    };
    problem(status, &headers, &body, slug);
}
