//! The runs as resources: their creation, their list, their cancellation and the errors of the
//! interface. The server is a process, with `tests/fake-nanoflash` as its `nanoflash` command.

#![cfg(unix)]

mod common;

use common::*;
use hyper::StatusCode;
use serde_json::Value;
use std::time::{Duration, Instant};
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
            "raw",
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
    assert_eq!(run["raw"], false);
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

/// `raw=true` gives the command `--raw` right after `--json`, and the run shows `raw`, in its own
/// answer, in `GET /runs/{identifier}` and in `GET /runs`. `raw=false` and no `raw` give no
/// `--raw`.
#[tokio::test]
async fn the_raw_parameter_gives_raw_mode_to_the_command() {
    let server = Server::start(&[]);
    for (query, raw) in [
        ("", false),
        ("?raw=false", false),
        ("?raw=true", true),
        ("?timeout=3s&raw=true", true),
    ] {
        let (status, _, run) = server.create("board-1", query, "exit 0\n").await;
        assert_eq!(status, StatusCode::CREATED, "{query}: {run}");
        assert_eq!(run["raw"], raw, "{query}");
        let identifier = run["identifier"].as_str().unwrap();
        let (_, records) = server.output(identifier, "?follow=true").await;
        let arguments = arguments(&records);
        let json = arguments.iter().position(|text| text == "--json").unwrap();
        assert_eq!(
            arguments.get(json + 1).map(String::as_str) == Some("--raw"),
            raw,
            "{query}: {arguments:?}"
        );
        assert_eq!(
            arguments.iter().filter(|text| *text == "--raw").count(),
            usize::from(raw),
            "{query}: {arguments:?}"
        );
        let finished = server.wait_finished(identifier).await;
        assert_eq!(finished["raw"], raw, "{query}");
        let (status, view) = server.get_run(identifier).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(view["raw"], raw, "{query}");
        let (status, _, list) = server.call("GET", "/runs", Some(TOKEN), "").await;
        assert_eq!(status, StatusCode::OK);
        let list: serde_json::Value = serde_json::from_str(&list).unwrap();
        let listed = list
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["identifier"] == identifier)
            .unwrap();
        assert_eq!(listed["raw"], raw, "{query}");
    }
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
    // The same for an identifier, with each method of the routes of a run.
    for (method, path) in [
        ("GET", "/runs/%FF"),
        ("GET", "/runs/%FF/output"),
        ("POST", "/runs/%FF/cancel"),
    ] {
        let (status, headers, body) = call(method, path, Some(TOKEN)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        problem(status, &headers, &body, "run-not-found");
    }
    let (status, headers, body) = call("GET", "/runs?colour=blue", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    problem(status, &headers, &body, "bad-parameter");
    let (status, headers, body) = call("POST", "/runs", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers["allow"], "GET,HEAD");
    problem(status, &headers, &body, "method-not-allowed");
    let (status, headers, body) = call("GET", "/runs/x/cancel", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers["allow"], "POST");
    problem(status, &headers, &body, "method-not-allowed");
    // The token comes before the identifier.
    let (status, headers, body) = call("GET", "/runs/%FF", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    problem(status, &headers, &body, "unauthorized");
}

/// The identifiers of the runs in `list`.
fn identifiers(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|run| run["identifier"].as_str().unwrap())
        .collect()
}

/// `GET /runs` for `target` (empty, or `?target=<name>`) with `token`.
async fn list_runs(server: &Server, token: &str, query: &str) -> Value {
    let (status, _, body) = server
        .call("GET", &format!("/runs{query}"), Some(token), "")
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn the_runs_list_is_newest_first_and_filtered_by_target() {
    let server = Server::start(&[("queue-length", "8")]);
    assert_eq!(list_runs(&server, TOKEN, "").await, serde_json::json!([]));
    // Back to back, so that two runs can have the same millisecond.
    let mut created = Vec::new();
    for target in ["board-1", "board-1", "board-2", "board-1", "board-2"] {
        let (status, _, run) = server.create(target, "", "exit 0\n").await;
        assert_eq!(status, StatusCode::CREATED, "{run}");
        created.push((target, run["identifier"].as_str().unwrap().to_string()));
    }
    for (_, identifier) in &created {
        server.output(identifier, "?follow=true").await;
    }

    let newest_first: Vec<&str> = created.iter().rev().map(|(_, id)| id.as_str()).collect();
    let all = list_runs(&server, TOKEN, "").await;
    assert_eq!(identifiers(&all), newest_first);
    let mut distinct = newest_first.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), 5);
    // Each member of the list is the run that `GET /runs/{identifier}` shows.
    for run in all.as_array().unwrap() {
        let (_, shown) = server.get_run(run["identifier"].as_str().unwrap()).await;
        assert_eq!(&shown, run);
        assert_eq!(run["state"], "finished");
    }

    let board_2 = list_runs(&server, TOKEN, "?target=board-2").await;
    let expected: Vec<&str> = created
        .iter()
        .rev()
        .filter(|(target, _)| *target == "board-2")
        .map(|(_, id)| id.as_str())
        .collect();
    assert_eq!(identifiers(&board_2), expected);
    assert!(
        board_2
            .as_array()
            .unwrap()
            .iter()
            .all(|run| run["target"] == "board-2")
    );
    // A run of a target that the client may not use exists, so that the filter has something to
    // hide. A target that does not exist, and a target that the client may not use, have no
    // runs in the answer: the filter never tells whether a target exists.
    let (status, _, hidden) = call(
        &server.address,
        "POST",
        "/targets/board-3/runs",
        Some(OTHER_TOKEN),
        "exit 0\n",
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{hidden}");
    let other = list_runs(&server, OTHER_TOKEN, "?target=board-3").await;
    assert_eq!(other.as_array().unwrap().len(), 1, "{other}");
    for query in ["?target=board-9", "?target=board-3"] {
        assert_eq!(
            list_runs(&server, TOKEN, query).await,
            serde_json::json!([]),
            "{query}"
        );
    }
}

/// One run has one address: the hyphenated identifier in lower case. The other spellings of the
/// same UUID name no run.
#[tokio::test]
async fn a_run_has_one_address() {
    let server = Server::start(&[]);
    let (status, _, run) = server.create("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let identifier = run["identifier"].as_str().unwrap();
    let (status, _) = server.get_run(identifier).await;
    assert_eq!(status, StatusCode::OK);
    for spelling in [
        identifier.replace('-', ""),
        identifier.to_uppercase(),
        format!("urn:uuid:{identifier}"),
    ] {
        let (status, headers, body) = server
            .call("GET", &format!("/runs/{spelling}"), Some(TOKEN), "")
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{spelling}: {body}");
        problem(status, &headers, &body, "run-not-found");
    }
}

/// A queued run is cancelled at once: it finishes without a start, and its place in the queue is
/// free. The board is not touched, so no recovery runs.
#[tokio::test]
async fn cancel_of_a_queued_run() {
    let server = Server::start(&[]);
    let (_, _, running) = server.create("board-1", "", held(&server)).await;
    server.wait_busy("board-1").await;
    let marker = server.path("ran");
    let script = format!("touch {}\n", marker.display());
    let (status, _, queued) = server.create("board-1", "", script).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(queued["state"], "queued");
    let identifier = queued["identifier"].as_str().unwrap();
    let directory = server.path("state/runs").join(identifier);
    assert!(directory.join("image.bin").exists());

    let (status, _, body) = server
        .call(
            "POST",
            &format!("/runs/{identifier}/cancel"),
            Some(TOKEN),
            "",
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let cancelled: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(cancelled["identifier"], identifier);
    // A run in the queue is finished when the answer comes.
    assert_eq!(cancelled["state"], "finished");
    assert_eq!(cancelled["stopped-by"], "cancel");
    assert_eq!(cancelled["exit-code"], Value::Null);
    assert_eq!(cancelled["started-at"], Value::Null);
    assert_eq!(cancelled["queue-position"], Value::Null);
    // The server deleted its image.
    assert!(!directory.join("image.bin").exists());
    // The output tells why the run did not start.
    let (_, records) = server.output(identifier, "").await;
    assert_eq!(
        records,
        [
            serde_json::json!({
                "record": "server-log",
                "text": "nanoflash-server: the run was cancelled before it started"
            }),
            serde_json::json!({
                "record": "server-result",
                "exit-code": null,
                "timed-out-by-server": false,
                "stopped-by": "cancel"
            }),
        ]
    );
    assert_eq!(cancelled["records"], 2);
    // A second cancel finds the run finished.
    let (status, headers, body) = server
        .call(
            "POST",
            &format!("/runs/{identifier}/cancel"),
            Some(TOKEN),
            "",
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    problem(status, &headers, &body, "run-finished");

    // The next run starts after the release, and the cancelled run never does.
    std::fs::write(server.path("release"), "").unwrap();
    let (status, records) = server.run("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(result(&records)["exit-code"], 0);
    server
        .output(running["identifier"].as_str().unwrap(), "?follow=true")
        .await;
    assert!(!marker.exists(), "the cancelled run started");
    assert!(
        !server.path("recovered").exists(),
        "the board was recovered"
    );
}

/// A cancelled run that waits in the queue leaves it at once: its place is free, and neither the
/// count of the queue nor a position counts it.
#[tokio::test]
async fn a_cancelled_queued_run_frees_its_place() {
    let server = Server::start(&[("queue-length", "1")]);
    let (_, _, running) = server.create("board-1", "", held(&server)).await;
    server.wait_busy("board-1").await;
    let (status, _, queued) = server.create("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(queued["queue-position"], 1);
    // The queue is full.
    let (status, _, _) = server.create("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let identifier = queued["identifier"].as_str().unwrap();
    let (status, _, _) = server
        .call(
            "POST",
            &format!("/runs/{identifier}/cancel"),
            Some(TOKEN),
            "",
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (_, _, body) = server.call("GET", "/targets", Some(TOKEN), "").await;
    let targets: Vec<Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(targets[0]["queued"], 0, "{body}");
    // The place is free at once: the board still waits for the first run.
    let (status, _, next) = server.create("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    assert_eq!(next["queue-position"], 1);
    let (_, _, body) = server.call("GET", "/targets", Some(TOKEN), "").await;
    let targets: Vec<Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(targets[0]["queued"], 1, "{body}");

    std::fs::write(server.path("release"), "").unwrap();
    for run in [&running, &next] {
        let (_, records) = server
            .output(run["identifier"].as_str().unwrap(), "?follow=true")
            .await;
        assert_eq!(result(&records)["exit-code"], 0);
    }
}

#[tokio::test]
async fn cancel_of_a_running_run() {
    let server = Server::start(&[]);
    let started = server.path("started");
    let script = format!(
        "echo '{{\"started\":true}}'\ntouch {}\nsleep 30\n",
        started.display()
    );
    let (status, _, run) = server.create("board-1", "", script).await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap();
    assert!(wait_file(&started).await);

    let (status, _, body) = server
        .call(
            "POST",
            &format!("/runs/{identifier}/cancel"),
            Some(TOKEN),
            "",
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let answer: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(answer["identifier"], identifier);
    // A second cancel, while the run stops, is a success too.
    let (status, _, _) = server
        .call(
            "POST",
            &format!("/runs/{identifier}/cancel"),
            Some(TOKEN),
            "",
        )
        .await;
    assert!(
        status == StatusCode::ACCEPTED || status == StatusCode::CONFLICT,
        "{status}"
    );

    let (_, records) = server.output(identifier, "?follow=true").await;
    assert_eq!(
        result(&records),
        &serde_json::json!({"record": "server-result", "exit-code": 137, "timed-out-by-server": false, "stopped-by": "cancel"})
    );
    // A client that follows the run sees why the command ended: a note before the result.
    let output = output(&records);
    let note = &output[output.len() - 2];
    assert_eq!(note["record"], "server-log", "{note}");
    assert_eq!(
        note["text"],
        "nanoflash-server: the run was cancelled, the server stopped the command"
    );
    let finished = server.wait_finished(identifier).await;
    assert_eq!(finished["exit-code"], 137);
    assert_eq!(finished["stopped-by"], "cancel");
    // The board is recovered, and the next run on it works.
    assert!(wait_file(&server.path("recovered")).await);
    let (status, records) = server.run("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(result(&records)["exit-code"], 0);
    // After the end, a cancel finds a finished run.
    let (status, headers, body) = server
        .call(
            "POST",
            &format!("/runs/{identifier}/cancel"),
            Some(TOKEN),
            "",
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    problem(status, &headers, &body, "run-finished");
}

#[tokio::test]
async fn cancel_of_a_finished_run_is_409() {
    let server = Server::start(&[]);
    let (status, _, run) = server.create("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap();
    server.wait_finished(identifier).await;
    let (status, headers, body) = server
        .call(
            "POST",
            &format!("/runs/{identifier}/cancel"),
            Some(TOKEN),
            "",
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let error = problem(status, &headers, &body, "run-finished");
    assert!(
        error["detail"].as_str().unwrap().contains(identifier),
        "{error}"
    );
    // The cancel changed nothing.
    let (_, shown) = server.get_run(identifier).await;
    assert_eq!(shown["exit-code"], 0);
    assert_eq!(shown["stopped-by"], Value::Null);
}

/// A cancel and the end of the command at the same time give one result, and the run and its last
/// record agree: the command ended by itself, or the cancel stopped it.
#[tokio::test]
async fn cancel_at_the_end_of_the_command_gives_one_consistent_result() {
    let server = Server::start(&[]);
    for attempt in 0..10 {
        let (status, _, run) = server.create("board-1", "", "exit 0\n").await;
        assert_eq!(status, StatusCode::CREATED);
        let identifier = run["identifier"].as_str().unwrap();
        let (status, _, _) = server
            .call(
                "POST",
                &format!("/runs/{identifier}/cancel"),
                Some(TOKEN),
                "",
            )
            .await;
        assert!(
            status == StatusCode::ACCEPTED || status == StatusCode::CONFLICT,
            "{status}"
        );
        // The command can be stopped in the middle of a line, which is not a record: read the
        // last record only.
        let (_, _, body) = server
            .call(
                "GET",
                &format!("/runs/{identifier}/output?follow=true"),
                Some(TOKEN),
                "",
            )
            .await;
        let last = body.lines().rfind(|line| !line.is_empty()).unwrap();
        let record: Value = serde_json::from_str(last).unwrap();
        assert_eq!(record["record"], "server-result", "{body}");
        let finished = server.wait_finished(identifier).await;
        let outcome = (
            finished["exit-code"].clone(),
            finished["stopped-by"].clone(),
        );
        // The command ended by itself, or the cancel stopped it, or the cancel came before the
        // run started: the board can still be in the recovery of the run before.
        let expected = [
            (serde_json::json!(0), Value::Null),
            (serde_json::json!(137), serde_json::json!("cancel")),
            (Value::Null, serde_json::json!("cancel")),
        ];
        assert!(
            expected.contains(&outcome),
            "attempt {attempt}: {outcome:?}"
        );
        // The last record and the run tell the same.
        assert_eq!(record["exit-code"], outcome.0, "attempt {attempt}");
        assert_eq!(record["stopped-by"], outcome.1, "attempt {attempt}");
        // A stopped command is recovered before the next run starts.
        if outcome.0 == 137 {
            assert!(wait_file(&server.path("recovered")).await);
            std::fs::remove_file(server.path("recovered")).unwrap();
        }
    }
}

/// Every client of a target sees the runs of the target, and a run of a target that a client may
/// not use does not exist for it.
#[tokio::test]
async fn access_of_two_clients() {
    let server = Server::start(&[]);
    let script = format!("{}echo '{{\"line\":1}}'\n", held(&server));
    let (status, _, shared) = server.create("board-1", "", script).await;
    assert_eq!(status, StatusCode::CREATED);
    let shared = shared["identifier"].as_str().unwrap();
    assert_eq!(
        server.get_run(shared).await.1["client"],
        "continuous-integration"
    );

    // The other client sees, reads, follows and cancels it.
    let listed = list_runs(&server, OTHER_TOKEN, "").await;
    assert_eq!(identifiers(&listed), [shared]);
    let (status, _, body) = server
        .call("GET", &format!("/runs/{shared}"), Some(OTHER_TOKEN), "")
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, body) = server
        .call(
            "GET",
            &format!("/runs/{shared}/output"),
            Some(OTHER_TOKEN),
            "",
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    records(status, &body);
    let (follow, _) = server
        .send(
            "GET",
            &format!("/runs/{shared}/output?follow=true"),
            Some(OTHER_TOKEN),
            "",
        )
        .await;
    assert_eq!(follow.status(), StatusCode::OK);
    let (status, _, body) = server
        .call(
            "POST",
            &format!("/runs/{shared}/cancel"),
            Some(OTHER_TOKEN),
            "",
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    server.wait_finished(shared).await;

    // The target board-3 is for the other client only.
    let (status, _, body) = server
        .call(
            "POST",
            "/targets/board-3/runs",
            Some(OTHER_TOKEN),
            "exit 0\n",
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let hidden: Value = serde_json::from_str(&body).unwrap();
    let hidden = hidden["identifier"].as_str().unwrap();
    for (method, path) in [
        ("GET", format!("/runs/{hidden}")),
        ("GET", format!("/runs/{hidden}/output")),
        ("POST", format!("/runs/{hidden}/cancel")),
    ] {
        let (status, headers, body) = server.call(method, &path, Some(TOKEN), "").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        let error = problem(status, &headers, &body, "run-not-found");
        assert!(
            error["detail"].as_str().unwrap().contains(hidden),
            "{error}"
        );
    }
    let listed = list_runs(&server, TOKEN, "").await;
    assert_eq!(identifiers(&listed), [shared]);
    // The other client sees both.
    let listed = list_runs(&server, OTHER_TOKEN, "").await;
    assert_eq!(identifiers(&listed), [hidden, shared]);
}

#[tokio::test]
async fn unknown_and_malformed_identifiers_are_404() {
    let server = Server::start(&[]);
    let unknown = uuid::Uuid::now_v7().to_string();
    for (method, path) in [
        ("GET", format!("/runs/{unknown}")),
        ("GET", format!("/runs/{unknown}/output")),
        ("POST", format!("/runs/{unknown}/cancel")),
        ("GET", "/runs/not-a-uuid".to_string()),
        ("GET", "/runs/not-a-uuid/output".to_string()),
        ("POST", "/runs/x/cancel".to_string()),
        ("GET", "/runs/..%2F..%2Fetc".to_string()),
    ] {
        let (status, headers, body) = server.call(method, &path, Some(TOKEN), "").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        problem(status, &headers, &body, "run-not-found");
    }
    // The wait of a helper is bounded.
    let start = Instant::now();
    server.get_run(&unknown).await;
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// A run that waits for the board longer than the queue wait finishes by itself, without a client
/// and without touching the board.
#[tokio::test]
async fn queue_wait_finishes_a_queued_run_without_a_client() {
    let server = Server::start(&[("queue-wait", "\"500ms\"")]);
    let (_, _, running) = server.create("board-1", "", held(&server)).await;
    server.wait_busy("board-1").await;
    let marker = server.path("ran");
    let script = format!("touch {}\n", marker.display());
    let (status, _, queued) = server.create("board-1", "", script).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(queued["state"], "queued");
    let identifier = queued["identifier"].as_str().unwrap();

    // No client follows the run.
    let finished = server.wait_finished(identifier).await;
    assert_eq!(finished["exit-code"], Value::Null);
    assert_eq!(finished["stopped-by"], "queue-wait");
    assert_eq!(finished["started-at"], Value::Null);
    assert_eq!(finished["queue-position"], Value::Null);
    let (_, records) = server.output(identifier, "").await;
    assert_eq!(
        records,
        [
            serde_json::json!({
                "record": "server-log",
                "text": "nanoflash-server: the target \"board-1\" stayed busy for 500ms, the run did not start"
            }),
            serde_json::json!({
                "record": "server-result",
                "exit-code": null,
                "timed-out-by-server": false,
                "stopped-by": "queue-wait"
            }),
        ]
    );
    // The place is free, the image is gone, and the board was not touched.
    assert!(
        !server
            .path("state/runs")
            .join(identifier)
            .join("image.bin")
            .exists()
    );
    std::fs::write(server.path("release"), "").unwrap();
    let (_, records) = server
        .output(running["identifier"].as_str().unwrap(), "?follow=true")
        .await;
    assert_eq!(result(&records)["exit-code"], 0);
    assert!(!marker.exists(), "the run that waited too long started");
    assert!(!server.path("recovered").exists());
}

/// The first versions of the interface used `POST /targets/{name}/run`. The server reads the
/// image within the limits of the new interface, as the released client sends it before it reads
/// an answer, and then answers `410` with the message that this client shows to its user. The
/// answer does not need a token, and the server does not queue a run.
#[tokio::test]
async fn the_old_endpoint_answers_410_after_reading_the_body() {
    // The buffers of a loopback connection can hold this image, so this case alone does not see a
    // handler that answers before it reads the body. The case of a slow body below sees it.
    let server = Server::start(&[
        ("client-timeout", "\"1s\""),
        ("maximum-image-size", "\"8 MiB\""),
    ]);
    let head = |length: usize| {
        format!(
            "POST /targets/board-1/run HTTP/1.1\r\nhost: test\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n"
        )
    };

    let image = vec![b'a'; 4 << 20];
    let (status, headers, body) = raw_exchange(&server, &head(image.len()), &image).await;
    assert_eq!(status, StatusCode::GONE, "{body}");
    let value = problem(status, &headers, &body, "client-too-old");
    assert_eq!(
        value["detail"],
        "this server has a new interface: update nanoflash to use it"
    );
    assert_eq!(value["error"], value["detail"]);

    // An empty body is also answered with 410: the client is the cause, not the image.
    let (status, headers, body) = raw_exchange(&server, &head(0), b"").await;
    assert_eq!(status, StatusCode::GONE, "{body}");
    problem(status, &headers, &body, "client-too-old");

    // The limits of the upload still hold.
    // The length that the head declares is enough: the server answers before it reads.
    let (status, headers, body) = raw_exchange(&server, &head(8 << 20 | 1), b"").await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    problem(status, &headers, &body, "image-too-large");
    let (status, headers, body) = raw_exchange(&server, &head(100), b"exit 0\n").await;
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{body}");
    problem(status, &headers, &body, "image-too-slow");

    // The server queued no run.
    let (status, _, list) = server.call("GET", "/runs", Some(TOKEN), "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list, "[]");
}
