//! The retention of finished runs and the limits of their output. The server is a process, with
//! `tests/fake-nanoflash` as its `nanoflash` command.

#![cfg(unix)]

mod common;

use common::*;
use hyper::StatusCode;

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
