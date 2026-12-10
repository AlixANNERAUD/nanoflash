//! The retention of finished runs and the limits of their output. The server is a process, with
//! `tests/fake-nanoflash` as its `nanoflash` command.

#![cfg(unix)]

mod common;

use common::*;
use hyper::StatusCode;
use serde_json::Value;
use std::time::{Duration, Instant};

/// A script that prints one line of about 200 bytes.
const SHORT: &str = "printf '{\"line\":\"%s\"}\\n' \"$(head -c 200 /dev/zero | tr '\\0' x)\"\n";

/// Wait at most 10 s until `GET /runs/{identifier}` answers `404`.
async fn wait_gone(server: &Server, identifier: &str) -> Value {
    let start = Instant::now();
    loop {
        let (status, body) = server.get_run(identifier).await;
        if status == StatusCode::NOT_FOUND {
            return body;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the run {identifier} stayed: {status} {body}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The directory of the run `identifier`.
fn directory_of(server: &Server, identifier: &str) -> std::path::PathBuf {
    server.path(&format!("state/runs/{identifier}"))
}

/// Create a run of `script` on `target`, and return its identifier.
async fn create(server: &Server, target: &str, script: &str) -> String {
    let (status, _, run) = server.create(target, "", script.to_string()).await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    run["identifier"].as_str().unwrap().to_string()
}

/// A finished run answers for `run-retention`, then its run and its output are `404`, and its
/// directory is gone.
#[tokio::test]
async fn a_finished_run_expires_after_run_retention() {
    // The retention is long enough for the checks before the expiry on a slow machine. The wait
    // for the expiry polls, so that it does not depend on a fixed sleep.
    let server = Server::start(&[("run-retention", "\"3s\"")]);
    let identifier = create(&server, "board-1", "exit 0\n").await;
    let run = server.wait_finished(&identifier).await;
    assert_eq!(run["state"], "finished");
    let (status, records) = server.output(&identifier, "").await;
    assert_eq!(status, StatusCode::OK, "{records:?}");
    assert!(directory_of(&server, &identifier).exists());
    wait_gone(&server, &identifier).await;
    let (status, headers, body) = server
        .call("GET", &format!("/runs/{identifier}"), Some(TOKEN), "")
        .await;
    problem(status, &headers, &body, "run-not-found");
    let (status, headers, body) = server
        .call(
            "GET",
            &format!("/runs/{identifier}/output"),
            Some(TOKEN),
            "",
        )
        .await;
    problem(status, &headers, &body, "run-not-found");
    assert!(!directory_of(&server, &identifier).exists());
}

/// A script that prints lines without end: its output reaches `maximum-output-size`, and the
/// server stops it. The output of the run is longer than the maximum by its last records.
const FLOOD: &str = "yes '{\"line\":\"x\"}'\n";

/// Past `run-storage-size`, the oldest finished runs go first, whatever their age. Each finished
/// run counts 4096 bytes besides its output, and the size is not smaller than
/// `maximum-output-size` plus 4096 bytes.
#[tokio::test]
async fn the_storage_size_deletes_the_oldest_finished_runs_first() {
    let server = Server::start(&[
        ("run-storage-size", "\"6 KiB\""),
        ("maximum-output-size", "\"1 KiB\""),
    ]);
    let mut identifiers = Vec::new();
    for _ in 0..3 {
        let identifier = create(&server, "board-1", SHORT).await;
        let run = server.wait_finished(&identifier).await;
        assert_eq!(run["exit-code"], 0, "{run}");
        identifiers.push(identifier);
    }
    // A run counts about 650 + 4096 bytes: two of them pass the size, so the older of two goes.
    wait_gone(&server, &identifiers[0]).await;
    assert!(!directory_of(&server, &identifiers[0]).exists());
    let (status, run) = server.get_run(&identifiers[2]).await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert!(directory_of(&server, &identifiers[2]).exists());
}

/// A run that is not finished stays, whatever the total: the size counts finished runs only.
/// Once it is finished, it is the oldest and goes first.
#[tokio::test]
async fn an_active_run_is_never_deleted() {
    let server = Server::start(&[
        ("run-storage-size", "\"6 KiB\""),
        ("maximum-output-size", "\"2 KiB\""),
    ]);
    let script = format!("{SHORT}{SHORT}{SHORT}{SHORT}{}", held(&server));
    let active = create(&server, "board-1", &script).await;
    let file = directory_of(&server, &active).join("output.ndjson");
    let start = Instant::now();
    while std::fs::metadata(&file).map(|data| data.len()).unwrap_or(0) < 800 {
        assert!(start.elapsed() < Duration::from_secs(10), "no output");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // A finished run that passes the size alone: its removal shows that a sweep ran.
    let flooded = create(&server, "board-2", FLOOD).await;
    wait_gone(&server, &flooded).await;
    let (status, run) = server.get_run(&active).await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["state"], "running", "{run}");
    assert!(file.exists());
    // The active run finishes and stays: it is alone under the size. Another run that passes
    // the size alone makes the sweep delete the finished run, and then the new one.
    std::fs::write(server.path("release"), "").unwrap();
    server.wait_finished(&active).await;
    let flooded = create(&server, "board-2", FLOOD).await;
    wait_gone(&server, &active).await;
    wait_gone(&server, &flooded).await;
    assert!(!directory_of(&server, &active).exists());
}

/// A command that prints lines without end reaches `maximum-output-size`. The server stops it,
/// writes a note and the result, and recovers the board.
#[tokio::test]
async fn output_limit_stops_the_command_and_recovers() {
    let server = Server::start(&[("maximum-output-size", "\"64 KiB\"")]);
    let (status, _, run) = server
        .create("board-1", "", "yes '{\"line\":\"x\"}'\n".to_string())
        .await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let identifier = run["identifier"].as_str().unwrap();
    let (followed, records) = server.output(identifier, "?follow=true").await;
    assert_eq!(followed, StatusCode::OK);
    let output = output(&records);
    let last = result(&records);
    assert_eq!(last["exit-code"], 137, "{last}");
    assert_eq!(last["stopped-by"], "output-limit", "{last}");
    let note = &output[output.len() - 2];
    assert_eq!(note["record"], "server-log", "{note}");
    let text = note["text"].as_str().unwrap();
    assert!(text.contains("maximum-output-size (64 KiB)"), "{text}");
    assert!(text.contains("the server stopped the command"), "{text}");
    assert!(wait_file(&server.path("recovered")).await);
    // The output file passes the maximum by the last records only.
    let file = server.path(&format!("state/runs/{identifier}/output.ndjson"));
    let length = std::fs::metadata(&file).unwrap().len();
    assert!(
        (62 * 1024..=64 * 1024 + 512).contains(&length),
        "the output has {length} bytes"
    );
    let run = server.wait_finished(identifier).await;
    assert_eq!(run["stopped-by"], "output-limit", "{run}");
    assert_eq!(run["exit-code"], 137, "{run}");
}
