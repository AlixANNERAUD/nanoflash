//! The runs as resources: their creation, their list, their cancellation and the errors of the
//! interface. The server is a process, with `tests/fake-nanoflash` as its `nanoflash` command.

#![cfg(unix)]

mod common;

use common::*;
use hyper::StatusCode;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Whether `text` is a time in RFC 3339, UTC, with milliseconds: `2026-12-09T10:00:00.000Z`.
fn is_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 24
        && bytes.iter().enumerate().all(|(index, &byte)| match index {
            4 | 7 => byte == b'-',
            10 => byte == b'T',
            13 | 16 => byte == b':',
            19 => byte == b'.',
            23 => byte == b'Z',
            _ => byte.is_ascii_digit(),
        })
}

#[tokio::test]
async fn creation_answers_201_with_the_run_and_its_location() {
    let server = Server::start(&[]);
    let (status, headers, run) = server
        .create(
            "board-1",
            "?until=READY&fail-on=PANIC&fail-on=ERROR&timeout=3s",
            "exit 0\n",
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(headers["cache-control"], "no-store");

    let identifier = run["identifier"].as_str().unwrap();
    let parsed = uuid::Uuid::parse_str(identifier).unwrap();
    assert_eq!(parsed.get_version_num(), 7, "{identifier}");
    // The reference is relative: it resolves with or without a prefix in the path.
    let location = headers["location"].to_str().unwrap();
    assert_eq!(location, format!("../../runs/{identifier}"));
    assert_eq!(
        resolve("/targets/board-1/runs", location),
        format!("/runs/{identifier}")
    );
    assert_eq!(
        resolve("/prefix/targets/board-1/runs", location),
        format!("/prefix/runs/{identifier}")
    );

    let mut members: Vec<&str> = run
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    members.sort_unstable();
    assert_eq!(
        members,
        [
            "client",
            "created-at",
            "exit-code",
            "fail-on",
            "finished-at",
            "identifier",
            "queue-position",
            "records",
            "started-at",
            "state",
            "stopped-by",
            "target",
            "timeout",
            "until",
        ]
    );
    assert_eq!(run["client"], "continuous-integration");
    assert_eq!(run["target"], "board-1");
    assert_eq!(run["until"], "READY");
    assert_eq!(run["fail-on"], serde_json::json!(["PANIC", "ERROR"]));
    assert_eq!(run["timeout"], "3s");
    let created = run["created-at"].as_str().unwrap();
    assert!(is_time(created), "{created}");
    let created: jiff::Timestamp = created.parse().unwrap();
    assert!(
        (jiff::Timestamp::now().as_second() - created.as_second()).abs() < 60,
        "{created}"
    );

    // The output of the run is at the address of the identifier.
    let (status, records) = server.output(identifier, "?follow=true").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result(&records)["exit-code"], 0);
}

/// A request with `Expect: 100-continue` is refused before the client sends its image: the server
/// answers `503` and never `100 Continue`.
#[tokio::test]
async fn expect_continue_with_a_full_queue_gives_503_before_the_upload() {
    let server = Server::start(&[("queue-length", "1")]);
    let (status, _, running) = server.create("board-1", "", held(&server)).await;
    assert_eq!(status, StatusCode::CREATED);
    server.wait_busy("board-1").await;
    let (status, _, queued) = server.create("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(queued["state"], "queued");

    let mut stream = TcpStream::connect(&server.address).await.unwrap();
    let request = format!(
        "POST /targets/board-1/runs HTTP/1.1\r\nhost: test\r\nauthorization: Bearer {TOKEN}\r\nexpect: 100-continue\r\ncontent-length: 100\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut received = vec![0; 4096];
    let length = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut received))
        .await
        .expect("no answer within 2 s")
        .unwrap();
    let answer = String::from_utf8_lossy(&received[..length]);
    assert!(answer.starts_with("HTTP/1.1 503"), "{answer}");
    assert!(!answer.contains("100 Continue"), "{answer}");
    assert!(answer.contains("queue-full"), "{answer}");

    std::fs::write(server.path("release"), "").unwrap();
    for run in [&running, &queued] {
        let (_, records) = server
            .output(run["identifier"].as_str().unwrap(), "?follow=true")
            .await;
        assert_eq!(result(&records)["exit-code"], 0);
    }
}

/// A queued run has its place in the queue, and the target counts the queued runs.
#[tokio::test]
async fn queue_positions_and_the_queued_count() {
    let server = Server::start(&[("queue-length", "3")]);
    let (_, _, running) = server.create("board-1", "", held(&server)).await;
    server.wait_busy("board-1").await;
    let (_, _, first) = server.create("board-1", "", "exit 0\n").await;
    let (_, _, second) = server.create("board-1", "", "exit 0\n").await;
    assert_eq!(first["state"], "queued");
    assert_eq!(first["queue-position"], 1);
    assert_eq!(second["state"], "queued");
    assert_eq!(second["queue-position"], 2);

    let (status, _, body) = server.call("GET", "/targets", Some(TOKEN), "").await;
    assert_eq!(status, StatusCode::OK);
    let targets: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    let board = targets.iter().find(|target| target["name"] == "board-1");
    let board = board.unwrap();
    assert_eq!(board["busy"], true);
    assert_eq!(board["queued"], 2);
    let other = targets.iter().find(|target| target["name"] == "board-2");
    assert_eq!(other.unwrap()["queued"], 0);

    std::fs::write(server.path("release"), "").unwrap();
    for run in [&running, &first, &second] {
        let (_, records) = server
            .output(run["identifier"].as_str().unwrap(), "?follow=true")
            .await;
        assert_eq!(result(&records)["exit-code"], 0);
    }
}

/// Every error is a problem detail: the errors of the handlers, and the rejections of the
/// router, of the path and of the query.
#[tokio::test]
async fn every_error_is_a_problem() {
    let server = Server::start(&[]);
    let call = |method: &'static str, path: &'static str, token: Option<&'static str>| {
        let server = &server;
        async move { server.call(method, path, token, "").await }
    };

    let (status, headers, body) = call("GET", "/other", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    problem(status, &headers, &body, "not-found");
    // The path is strict: no trailing slash.
    let (status, headers, body) = call("GET", "/targets/", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    problem(status, &headers, &body, "not-found");

    let (status, headers, body) = call("GET", "/targets/board-1/runs", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers["allow"], "POST");
    problem(status, &headers, &body, "method-not-allowed");
    let (status, headers, body) = call("POST", "/targets", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers["allow"], "GET,HEAD");
    problem(status, &headers, &body, "method-not-allowed");

    // The token comes first.
    let (status, headers, body) = call("POST", "/targets/board-1/runs", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers["www-authenticate"], "Bearer");
    problem(status, &headers, &body, "unauthorized");

    let (status, headers, body) = server
        .call(
            "POST",
            "/targets/board-1/runs?colour=blue",
            Some(TOKEN),
            "exit 0",
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    problem(status, &headers, &body, "bad-parameter");

    // A name that is not valid text names no target: the path rejection of axum is a problem too.
    let (status, headers, body) = server
        .call("POST", "/targets/%FF/runs", Some(TOKEN), "exit 0")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    problem(status, &headers, &body, "unknown-target");
}
