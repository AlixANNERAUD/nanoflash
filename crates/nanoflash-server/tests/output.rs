//! The output of a run: the start index, the follow mode, the cut and resumed reads, the headers
//! and the followers that do not read. The server is a process, with `tests/fake-nanoflash` as its
//! `nanoflash` command.

#![cfg(unix)]

mod common;

use common::*;
use http_body_util::BodyExt;
use hyper::StatusCode;
use serde_json::Value;
use std::time::{Duration, Instant};

/// Wait at most 10 s until the output of `identifier` has at least `count` records.
async fn wait_records(server: &Server, identifier: &str, count: usize) -> Vec<Value> {
    let start = Instant::now();
    loop {
        let (status, records) = server.output(identifier, "").await;
        assert_eq!(status, StatusCode::OK, "{records:?}");
        if records.len() >= count {
            return records;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the output has {} of {count} records: {records:?}",
            records.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A script that prints the lines `{"line":0}` to `{"line":19}`, writes the file `marker`, waits
/// for the file `release`, then prints the lines 20 to 39.
fn two_parts(server: &Server) -> String {
    format!(
        "i=0\nwhile [ $i -lt 20 ]; do echo \"{{\\\"line\\\":$i}}\"; i=$((i + 1)); done\ntouch {}\nwhile [ ! -e {} ]; do sleep 0.05; done\nwhile [ $i -lt 40 ]; do echo \"{{\\\"line\\\":$i}}\"; i=$((i + 1)); done\n",
        server.path("marker").display(),
        server.path("release").display()
    )
}

/// `from` gives the records after the first `from` ones: while the run waits, and after its end.
#[tokio::test]
async fn every_from_gives_the_rest() {
    let server = Server::start(&[]);
    let (status, _, run) = server.create("board-1", "", two_parts(&server)).await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap();
    assert!(wait_file(&server.path("marker")).await);
    // The arguments of the command, then 20 lines.
    let all = wait_records(&server, identifier, 21).await;
    for from in 0..=all.len() {
        let (status, rest) = server.output(identifier, &format!("?from={from}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rest, all[from..], "while the run waits, from {from}");
    }

    std::fs::write(server.path("release"), "").unwrap();
    let (_, all) = server.output(identifier, "?follow=true").await;
    // The arguments, 40 lines and the result.
    assert_eq!(all.len(), 42, "{all:?}");
    for from in 0..=all.len() {
        let (status, rest) = server.output(identifier, &format!("?from={from}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rest, all[from..], "after the end, from {from}");
    }
}

/// The complete lines of the response to `GET path` that the client reads until it has `cut`
/// complete lines, or until the response ends. Then it drops the connection. The second value
/// tells that the response ended.
async fn read_cut(server: &Server, path: &str, cut: usize) -> (Vec<String>, bool) {
    let (response, connection) = server.send("GET", path, Some(TOKEN), "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let mut lines = Vec::new();
    // The bytes after the last line end: an incomplete line.
    let mut pending = String::new();
    let mut ended = false;
    while lines.len() < cut {
        let frame = tokio::time::timeout(Duration::from_secs(20), body.frame())
            .await
            .expect("the response stalled");
        let Some(frame) = frame else {
            ended = true;
            break;
        };
        if let Some(data) = frame.unwrap().data_ref() {
            pending.push_str(&String::from_utf8_lossy(data));
            while let Some(end) = pending.find('\n') {
                let line: String = pending.drain(..=end).collect();
                let line = line.trim_end_matches('\n');
                if !line.is_empty() {
                    lines.push(line.to_string());
                }
            }
        }
    }
    drop(body);
    connection.abort();
    (lines, ended)
}

/// A client that reads, is cut and asks again with `from` gets the same records as a client that
/// stays.
#[tokio::test]
async fn a_followed_read_equals_reads_cut_and_resumed() {
    let server = Server::start(&[]);
    // 60 lines in about 1.5 s: the reads overlap the run.
    let script = "i=0\nwhile [ $i -lt 60 ]; do echo \"{\\\"line\\\":$i}\"; i=$((i + 1)); sleep 0.025; done\n";
    let (status, _, run) = server.create("board-1", "", script).await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap().to_string();

    let followed = {
        let address = server.address.clone();
        let path = format!("/runs/{identifier}/output?follow=true");
        tokio::spawn(async move {
            let (status, _, body) = call(&address, "GET", &path, Some(TOKEN), "").await;
            records(status, &body)
        })
    };

    // A fixed seed: the same cuts in every run.
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    let mut lines: Vec<String> = Vec::new();
    let mut reads = 0;
    loop {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let cut = 1 + usize::try_from((state >> 33) % 7).unwrap();
        let path = format!("/runs/{identifier}/output?follow=true&from={}", lines.len());
        let (read, ended) = read_cut(&server, &path, cut).await;
        lines.extend(read);
        reads += 1;
        if ended {
            break;
        }
    }
    let resumed: Vec<Value> = lines
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let followed = followed.await.unwrap();
    assert!(reads > 3, "the reads were not cut: {reads}");
    assert_eq!(followed.len(), 62, "{followed:?}");
    assert_eq!(resumed, followed);
}

/// Without `follow`, the response ends with the records that exist, also for a run that waits.
#[tokio::test]
async fn follow_false_ends_at_once() {
    let server = Server::start(&[]);
    let (_, _, running) = server.create("board-1", "", held(&server)).await;
    server.wait_busy("board-1").await;
    let (status, _, queued) = server.create("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(queued["state"], "queued");
    let identifier = queued["identifier"].as_str().unwrap();

    let path = format!("/runs/{identifier}/output");
    let (status, _, body) = tokio::time::timeout(
        Duration::from_secs(1),
        server.call("GET", &path, Some(TOKEN), ""),
    )
    .await
    .expect("the response of a run in the queue did not end");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "");

    std::fs::write(server.path("release"), "").unwrap();
    for run in [&running, &queued] {
        let (_, records) = server
            .output(run["identifier"].as_str().unwrap(), "?follow=true")
            .await;
        assert_eq!(result(&records)["exit-code"], 0);
    }
}

/// A followed read of a finished run gives its records and ends at once: it never waits for the
/// empty line that tells the server is alive.
#[tokio::test]
async fn a_followed_read_of_a_finished_run_ends_at_once() {
    let server = Server::start(&[]);
    let (status, _, run) = server.create("board-1", "", "echo '{\"line\":1}'\n").await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap();
    // The followed read ends with the run.
    server.output(identifier, "?follow=true").await;
    let (status, records) = tokio::time::timeout(
        Duration::from_secs(1),
        server.output(identifier, "?follow=true"),
    )
    .await
    .expect("the followed read of a finished run did not end");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(records.len(), 3, "{records:?}");
    assert_eq!(result(&records)["exit-code"], 0);
}

/// `from` is at most the number of records: after the last record, the response is empty.
#[tokio::test]
async fn from_above_records_is_400() {
    let server = Server::start(&[]);
    let (status, _, run) = server.create("board-1", "", "echo '{\"line\":1}'\n").await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap();
    let (_, all) = server.output(identifier, "?follow=true").await;
    // The arguments of the command, the line and the result.
    let records = u64::try_from(all.len()).unwrap();
    assert_eq!(records, 3, "{all:?}");

    let path = format!("/runs/{identifier}/output?from={}", records + 1);
    let (status, headers, body) = server.call("GET", &path, Some(TOKEN), "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error = problem(status, &headers, &body, "bad-parameter");
    assert!(
        error["detail"].as_str().unwrap().contains("from"),
        "{error}"
    );

    let path = format!("/runs/{identifier}/output?from={records}");
    let (status, _, body) = server.call("GET", &path, Some(TOKEN), "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "");
}

#[tokio::test]
async fn malformed_output_parameters_are_400() {
    let server = Server::start(&[]);
    let (status, _, run) = server.create("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap();
    server.output(identifier, "?follow=true").await;
    for query in [
        "from=-1",
        "from=x",
        "from=",
        "follow=",
        "from=18446744073709551616",
        "follow=yes",
        "from=1&from=2",
        "follow=true&follow=false",
        "colour=1",
    ] {
        let path = format!("/runs/{identifier}/output?{query}");
        let (status, headers, body) = server.call("GET", &path, Some(TOKEN), "").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
        problem(status, &headers, &body, "bad-parameter");
    }
}

#[tokio::test]
async fn output_headers() {
    let server = Server::start(&[]);
    let (_, _, running) = server.create("board-1", "", held(&server)).await;
    server.wait_busy("board-1").await;
    let (_, _, queued) = server.create("board-1", "", "exit 0\n").await;
    let identifier = queued["identifier"].as_str().unwrap();

    // The head of the response comes at once, also for a run that did not start.
    let path = format!("/runs/{identifier}/output?follow=true");
    let (response, _connection) = tokio::time::timeout(
        Duration::from_secs(1),
        server.send("GET", &path, Some(TOKEN), ""),
    )
    .await
    .expect("the head of the response did not come");
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(headers["content-type"], "application/x-ndjson");
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["x-accel-buffering"], "no");
    assert!(!headers.contains_key("content-encoding"));

    std::fs::write(server.path("release"), "").unwrap();
    let body = tokio::time::timeout(Duration::from_secs(10), response.into_body().collect())
        .await
        .expect("the response did not end")
        .unwrap()
        .to_bytes();
    let (_, records) = (
        StatusCode::OK,
        records(StatusCode::OK, std::str::from_utf8(&body).unwrap()),
    );
    assert_eq!(result(&records)["exit-code"], 0);
    let (_, records) = server
        .output(running["identifier"].as_str().unwrap(), "?follow=true")
        .await;
    assert_eq!(result(&records)["exit-code"], 0);
}

/// A client that leaves does not change the run: the command goes on, and the records that the
/// client did not read are there.
#[tokio::test]
async fn a_cut_follower_does_not_stop_the_run() {
    let server = Server::start(&[]);
    let pid_file = server.path("pid");
    let script = format!(
        "echo $$ > {}\nn=0\nwhile [ ! -e {} ] && [ $n -lt 200 ]; do echo \"{{\\\"tick\\\":$n}}\"; n=$((n + 1)); sleep 0.05; done\n",
        pid_file.display(),
        server.path("release").display()
    );
    let (status, _, run) = server.create("board-1", "", script).await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap();

    // Read the arguments of the command and two ticks, then leave.
    let path = format!("/runs/{identifier}/output?follow=true");
    let (read, ended) = read_cut(&server, &path, 3).await;
    assert!(!ended);
    assert_eq!(read.len(), 3, "{read:?}");
    assert!(wait_file(&pid_file).await);
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(running(pid), "the command stopped when the client left");

    // The records after the ones that the client read follow them without a gap.
    let (status, rest) = server
        .output(identifier, &format!("?from={}&follow=false", read.len()))
        .await;
    assert_eq!(status, StatusCode::OK);
    let ticks: Vec<u64> = read
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .chain(rest)
        .filter_map(|record| record["tick"].as_u64())
        .collect();
    assert!(ticks.len() >= 6, "{ticks:?}");
    assert!(
        ticks.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "a gap in {ticks:?}"
    );

    std::fs::write(server.path("release"), "").unwrap();
    let (_, records) = server.output(identifier, "?follow=true").await;
    assert_eq!(result(&records)["exit-code"], 0);
}

#[tokio::test]
async fn two_followers_get_the_same_records() {
    let server = Server::start(&[]);
    let script =
        "i=0\nwhile [ $i -lt 30 ]; do echo \"{\\\"line\\\":$i}\"; i=$((i + 1)); sleep 0.02; done\n";
    let (status, _, run) = server.create("board-1", "", script).await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap();
    let (first, second) = tokio::join!(
        server.output(identifier, "?follow=true"),
        server.output(identifier, "?follow=true"),
    );
    assert_eq!(first.0, StatusCode::OK);
    assert_eq!(first.1.len(), 32, "{:?}", first.1);
    assert_eq!(first, second);
}

/// A client that does not read loses its connection after the client timeout, and the run does
/// not wait for it: the command ends, and the other clients get the output.
#[tokio::test]
async fn a_follower_that_does_not_read_loses_its_connection_and_slows_nothing() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // The client timeout is long for the time that the command needs on a slow machine.
    let client_timeout = Duration::from_secs(8);
    let server = Server::start(&[("client-timeout", "\"8s\"")]);
    // About 16 MiB of whole lines: more than the buffers of the connection.
    let script = "yes '{\"line\":\"a line of output\"}' | head -n 600000\n";
    let (status, _, run) = server.create("board-1", "", script).await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap();

    let mut stalled = tokio::net::TcpStream::connect(&server.address)
        .await
        .unwrap();
    let request = format!(
        "GET /runs/{identifier}/output?follow=true HTTP/1.1\r\nhost: test\r\nauthorization: Bearer {TOKEN}\r\n\r\n"
    );
    stalled.write_all(request.as_bytes()).await.unwrap();

    // The run is not slowed down: it ends with its own exit code before the server cuts the
    // connection. A run that waited for the follower would end after the client timeout at the
    // earliest.
    let start = Instant::now();
    let finished = server.wait_finished(identifier).await;
    assert!(start.elapsed() < client_timeout, "{finished}");
    assert_eq!(finished["exit-code"], 0);
    assert_eq!(finished["stopped-by"], Value::Null);

    // The server closes the connection of the client that does not read, after the client
    // timeout. The client must not read before: reading would free the buffers and end the
    // stall. The log tells when the server closed the connection.
    let wait = Instant::now();
    while !log(&server).contains("closed, the client stopped reading") {
        assert!(
            wait.elapsed() < Duration::from_secs(30),
            "the connection stayed open: {}",
            log(&server)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut received = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), stalled.read_to_end(&mut received))
        .await
        .expect("the connection stayed open")
        .ok();
    assert!(received.starts_with(b"HTTP/1.1 200"));
    // The records are all there for a client that reads.
    let (status, records) = server.output(identifier, "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result(&records)["exit-code"], 0);
}
