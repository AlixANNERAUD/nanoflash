//! The server as a process, with `tests/fake-nanoflash` as its `nanoflash` command.
//!
//! The image of each request is a shell script that the fake command runs: it chooses the
//! output, the duration and the exit code of the run. The scripts write to files in the
//! directory of the test to show the order of the jobs.

#![cfg(unix)]

mod common;

use bytes::Bytes;
use common::*;
use http_body_util::BodyExt;
use http_body_util::Full;
use hyper::Request;
use hyper::StatusCode;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[tokio::test]
async fn health_needs_no_token() {
    let server = Server::start(&[]);
    let (status, _, body) = server.call("GET", "/health", None, "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "ok");
}

#[tokio::test]
async fn authentication() {
    let server = Server::start(&[]);
    let (status, headers, body) = server.call("GET", "/targets", None, "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers["www-authenticate"], "Bearer");
    let error = problem(status, &headers, &body, "unauthorized");
    assert!(error["detail"].as_str().unwrap().contains("Authorization"));

    let (response, _) = server.send("GET", "/targets", None, "").await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let (status, headers, body) = server
        .call("GET", "/targets", Some("wrong-token"), "")
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers["www-authenticate"], "Bearer");
    let error = problem(status, &headers, &body, "unauthorized");
    assert_eq!(error["detail"], "unknown token");

    // A malformed header.
    let stream = TcpStream::connect(&server.address).await.unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(connection);
    let request = Request::get("/targets")
        .header("host", &server.address)
        .header("authorization", format!("Basic {TOKEN}"))
        .body(Full::new(Bytes::new()))
        .unwrap();
    let response = sender.send_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // The scheme is not case sensitive.
    let request = Request::get("/targets")
        .header("host", &server.address)
        .header("authorization", format!("bearer {TOKEN}"))
        .body(Full::new(Bytes::new()))
        .unwrap();
    let response = sender.send_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let (status, headers, body) = server.call("GET", "/targets", Some(TOKEN), "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(
        body,
        "[{\"name\":\"board-1\",\"busy\":false,\"queued\":0},{\"name\":\"board-2\",\"busy\":false,\"queued\":0}]"
    );
    let (_, _, body) = server.call("GET", "/targets", Some(OTHER_TOKEN), "").await;
    let list: Vec<Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(list.len(), 3);

    // The creation of a run needs a token too.
    let (status, _, _) = server
        .call("POST", "/targets/board-1/runs", None, "exit 0")
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn errors_before_the_run() {
    let server = Server::start(&[]);
    let refused = |path: String, body: String| {
        let server = &server;
        async move {
            let (status, headers, text) = server.call("POST", &path, Some(TOKEN), body).await;
            (status, headers, text)
        }
    };
    let (status, headers, body) = refused("/targets/board-3/runs".into(), "exit 0".into()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let error = problem(status, &headers, &body, "forbidden-target");
    assert!(error["detail"].as_str().unwrap().contains("board-3"));

    let (status, headers, body) = refused("/targets/board-9/runs".into(), "exit 0".into()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let error = problem(status, &headers, &body, "unknown-target");
    assert!(error["detail"].as_str().unwrap().contains("board-9"));

    let (status, headers, body) = refused("/targets/board-1/runs".into(), "#".repeat(4097)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let error = problem(status, &headers, &body, "image-too-large");
    assert!(error["detail"].as_str().unwrap().contains("4 KiB"));

    for query in [
        "?timeout=soon",
        "?timeout=0s",
        "?colour=blue",
        "?until=",
        "?until=a&until=b",
        "?fail-on=a%0Ab",
    ] {
        let (status, headers, body) =
            refused(format!("/targets/board-1/runs{query}"), "exit 0".into()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        problem(status, &headers, &body, "bad-parameter");
    }
    let (status, headers, body) = refused("/targets/board-1/runs".into(), String::new()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    problem(status, &headers, &body, "empty-image");

    let (status, headers, body) = server
        .call("GET", "/targets/board-1/runs", Some(TOKEN), "")
        .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers["allow"], "POST");
    problem(status, &headers, &body, "method-not-allowed");
    let (status, headers, body) = server.call("GET", "/other", Some(TOKEN), "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    problem(status, &headers, &body, "not-found");
}

/// An image sent in chunks, without its length, is refused once it passes the maximum.
#[tokio::test]
async fn image_limit_while_it_streams() {
    let server = Server::start(&[]);
    let mut stream = TcpStream::connect(&server.address).await.unwrap();
    let header = format!(
        "POST /targets/board-1/runs HTTP/1.1\r\nhost: {}\r\nauthorization: Bearer {TOKEN}\r\ntransfer-encoding: chunked\r\n\r\n",
        server.address
    );
    stream.write_all(header.as_bytes()).await.unwrap();
    let chunk = format!("400\r\n{}\r\n", "#".repeat(0x400));
    let mut response = Vec::new();
    // Five chunks of 1 KiB pass the maximum of 4 KiB. The server may answer and close the
    // connection before the last chunk.
    for _ in 0..5 {
        if stream.write_all(chunk.as_bytes()).await.is_err() {
            break;
        }
    }
    let _ = stream.read_to_end(&mut response).await;
    let response = String::from_utf8_lossy(&response);
    assert!(
        response.starts_with("HTTP/1.1 413"),
        "unexpected response: {response}"
    );
}

#[tokio::test]
async fn streamed_lines_and_result() {
    let server = Server::start(&[]);
    let script = "echo '{\"line\":1}'\necho 'a warning' >&2\necho '{\"line\":2}'\nexit 3\n";
    let (status, _, run) = server
        .create(
            "board-2",
            "?until=READY&fail-on=PANIC&fail-on=ERROR%20%22X%5C&timeout=1h",
            script,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let created = run["identifier"].as_str().unwrap();
    // The timeout of 1 h is clamped to the maximum of 10 s.
    assert_eq!(run["timeout"], "10s");
    assert_eq!(run["fail-on"], serde_json::json!(["PANIC", "ERROR \"X\\"]));
    let (response, _) = server
        .send(
            "GET",
            &format!("/runs/{created}/output?follow=true"),
            Some(TOKEN),
            "",
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "application/x-ndjson");
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let records: Vec<Value> = std::str::from_utf8(&body)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();

    let arguments = arguments(&records);
    assert_eq!(arguments[0], "run");
    // The image is `<state>/runs/<identifier>/image.bin`.
    let image = Path::new(&arguments[1]);
    let run_directory = image.parent().unwrap();
    assert_eq!(run_directory.parent().unwrap(), server.path("state/runs"));
    let identifier = run_directory.file_name().unwrap().to_str().unwrap();
    assert_eq!(identifier, created);
    assert_eq!(image.file_name().unwrap(), "image.bin");
    assert_eq!(
        arguments[2..],
        [
            "--board",
            &server.path("board.toml").display().to_string(),
            "--board-identifier",
            "two",
            "--port",
            "/dev/null",
            "--json",
            "--until=READY",
            "--fail-on=PANIC",
            "--fail-on=ERROR \"X\\",
            "--timeout",
            "10s",
        ]
    );

    let output = output(&records);
    let lines: Vec<&Value> = output
        .iter()
        .filter(|record| record.get("line").is_some())
        .collect();
    assert_eq!(
        lines,
        [
            &serde_json::json!({"line": 1}),
            &serde_json::json!({"line": 2})
        ]
    );
    assert!(output.contains(&serde_json::json!({"record": "server-log", "text": "a warning"})));
    assert_eq!(
        result(&output),
        &serde_json::json!({"record": "server-result", "exit-code": 3, "timed-out-by-server": false, "stopped-by": null})
    );
    assert_eq!(output.len(), 4);

    // The run is finished when the response ends, and the server deleted the image before that:
    // the directory of the run keeps the output only. The wait is a bound for a slow machine.
    let names = wait_for_names(run_directory, &["output.ndjson"]).await;
    assert_eq!(names, ["output.ndjson"], "{names:?}");
    // The output file holds the records that the client got.
    assert_eq!(
        std::fs::read(run_directory.join("output.ndjson")).unwrap(),
        body
    );
}

/// The sorted names in `directory`, as soon as they are `expected`, or after 5 s.
async fn wait_for_names(directory: &Path, expected: &[&str]) -> Vec<String> {
    let start = Instant::now();
    loop {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        if names == expected || start.elapsed() > Duration::from_secs(5) {
            return names;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// An empty line of the command is not a record: the response has none.
#[tokio::test]
async fn empty_lines_of_the_command_are_not_sent() {
    let server = Server::start(&[]);
    let (status, records) = server
        .run("board-1", "", "echo\necho '{\"line\":1}'\n")
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        output(&records),
        [
            serde_json::json!({"line": 1}),
            serde_json::json!({"record": "server-result", "exit-code": 0, "timed-out-by-server": false, "stopped-by": null})
        ]
    );
}

/// The runs do not survive a restart: the server deletes the runs of the process before, and the
/// jobs of an older server.
#[tokio::test]
async fn a_restart_deletes_the_runs() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (path, _) = write_configuration(directory.path(), &[]);
    let state = directory.path().join("state");
    std::fs::create_dir_all(state.join("runs/old")).unwrap();
    std::fs::write(state.join("runs/old/output.ndjson"), "{}\n").unwrap();
    std::fs::create_dir_all(state.join("jobs/job-old")).unwrap();
    let server = Server::launch(directory, server_command(&path));
    assert!(!state.join("runs/old").exists());
    assert!(!state.join("jobs/job-old").exists());
    // The directory of the runs is there for the next runs.
    assert!(state.join("runs").is_dir());
    drop(server);
}

#[tokio::test]
async fn jobs_on_one_target_run_one_after_the_other() {
    let server = Server::start(&[]);
    let log = server.path("order");
    let script = format!(
        "echo start >> {0}\nsleep 0.3\necho end >> {0}\n",
        log.display()
    );
    let (first, second) = tokio::join!(
        server.run("board-1", "", &script),
        server.run("board-1", "", &script)
    );
    assert_eq!(first.0, StatusCode::CREATED);
    assert_eq!(second.0, StatusCode::CREATED);
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "start\nend\nstart\nend\n"
    );
}

#[tokio::test]
async fn jobs_on_two_targets_run_at_once() {
    let server = Server::start(&[]);
    let log = server.path("order");
    // Each job waits until both have started: one after the other, they would write
    // start, end, start, end.
    let script = format!(
        "echo start >> {0}\ni=0\nwhile [ \"$(grep -c start {0})\" -lt 2 ] && [ $i -lt 100 ]; do sleep 0.05; i=$((i + 1)); done\necho end >> {0}\n",
        log.display()
    );
    let (first, second) = tokio::join!(
        server.run("board-1", "", &script),
        server.run("board-2", "", &script)
    );
    assert_eq!(first.0, StatusCode::CREATED);
    assert_eq!(second.0, StatusCode::CREATED);
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "start\nstart\nend\nend\n"
    );
}

/// With a queue of one place, a run that runs and a run that waits are accepted, and the next
/// request is refused at once.
#[tokio::test]
async fn full_queue() {
    let server = Server::start(&[("queue-length", "1")]);
    let (status, _, running) = server.create("board-1", "", held(&server)).await;
    assert_eq!(status, StatusCode::CREATED, "{running}");
    server.wait_busy("board-1").await;
    let (status, _, queued) = server.create("board-1", "", "exit 0").await;
    assert_eq!(status, StatusCode::CREATED, "{queued}");
    assert_eq!(queued["state"], "queued");

    let (status, headers, body) = server
        .call("POST", "/targets/board-1/runs", Some(TOKEN), "exit 0")
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(headers["retry-after"], "5");
    let error = problem(status, &headers, &body, "queue-full");
    assert!(error["detail"].as_str().unwrap().contains("full"), "{body}");

    std::fs::write(server.path("release"), "").unwrap();
    for run in [&running, &queued] {
        let (_, records) = server
            .output(run["identifier"].as_str().unwrap(), "?follow=true")
            .await;
        assert_eq!(result(&records)["exit-code"], 0);
    }
}

#[tokio::test]
async fn bounded_wait() {
    let server = Server::start(&[("queue-wait", "\"500ms\"")]);
    let script = held(&server);
    let running = server.run("board-1", "", &script);
    let waiting = async {
        server.wait_busy("board-1").await;
        let (status, headers, body) = server
            .call("POST", "/targets/board-1/run", Some(TOKEN), "exit 0")
            .await;
        std::fs::write(server.path("release"), "").unwrap();
        (status, headers, body)
    };
    let (running, (status, headers, body)) = tokio::join!(running, waiting);
    assert_eq!(running.0, StatusCode::CREATED);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(headers.contains_key("retry-after"));
    assert!(body.contains("busy"), "{body}");
}

/// No client follows the run: it ends at its deadline all the same, and the board is recovered.
#[tokio::test]
async fn deadline_stops_the_command_and_recovers() {
    let server = Server::start(&[("default-timeout", "\"1s\""), ("flash-allowance", "\"0s\"")]);
    let start = Instant::now();
    let (status, _, run) = server
        .create("board-1", "", "echo '{\"started\":true}'\nsleep 10\n")
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let identifier = run["identifier"].as_str().unwrap();
    let finished = server.wait_finished(identifier).await;
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(finished["exit-code"], 137);
    assert_eq!(finished["stopped-by"], "deadline");

    let (status, records) = server.output(identifier, "").await;
    assert_eq!(status, StatusCode::OK);
    let output = output(&records);
    assert_eq!(output[0], serde_json::json!({"started": true}));
    assert_eq!(output[1]["record"], "server-log");
    assert_eq!(
        result(&output),
        &serde_json::json!({"record": "server-result", "exit-code": 137, "timed-out-by-server": true, "stopped-by": "deadline"})
    );
    assert!(wait_file(&server.path("recovered")).await);
}

#[tokio::test]
async fn device_error_recovers() {
    let server = Server::start(&[]);
    let (status, records) = server.run("board-1", "", "exit 2\n").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(result(&records)["exit-code"], 2);
    assert!(wait_file(&server.path("recovered")).await);
}

#[tokio::test]
async fn success_does_not_recover() {
    let server = Server::start(&[]);
    let (_, records) = server.run("board-1", "", "exit 0\n").await;
    assert_eq!(result(&records)["exit-code"], 0);
    // A recovery of the first job would run before the second job starts.
    let (_, records) = server.run("board-1", "", "exit 1\n").await;
    assert_eq!(result(&records)["exit-code"], 1);
    assert!(!server.path("recovered").exists());
}

#[tokio::test]
async fn disconnect_stops_the_command() {
    let server = Server::start(&[]);
    let pid_file = server.path("pid");
    let script = format!(
        "echo $$ > {}\nwhile true; do echo '{{\"tick\":true}}'; sleep 0.05; done\n",
        pid_file.display()
    );
    let (response, connection) = server
        .send("POST", "/targets/board-1/run", Some(TOKEN), script)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let mut received = Vec::new();
    while !String::from_utf8_lossy(&received).contains("tick") {
        let frame = body.frame().await.unwrap().unwrap();
        received.extend_from_slice(frame.data_ref().unwrap());
    }
    drop(body);
    connection.abort();

    assert!(wait_stopped(&pid_file).await, "the command still runs");
    // A stop for a disconnect also recovers the board.
    assert!(wait_file(&server.path("recovered")).await);
}

/// Start the server with the configuration `text` in `directory`, and return its error.
fn configuration_error(directory: &Path, text: &str) -> String {
    let path = directory.join("server.toml");
    std::fs::write(&path, text).unwrap();
    let output = Command::new(binary())
        .arg("--configuration")
        .arg(&path)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn configuration_errors() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (_, text) = write_configuration(directory.path(), &[]);

    let error = configuration_error(directory.path(), &format!("colour = \"blue\"\n{text}"));
    assert!(error.contains("unknown field `colour`"), "{error}");

    let error = configuration_error(
        directory.path(),
        &text.replace("name = \"board-3\"", "name = \"board-1\""),
    );
    assert!(
        error.contains("target[2].name: two targets are named \"board-1\""),
        "{error}"
    );

    let error = configuration_error(
        directory.path(),
        &text.replace(&hash(TOKEN), "not-a-digest"),
    );
    assert!(error.contains("client[0].token-sha256"), "{error}");

    let error = configuration_error(
        directory.path(),
        &text.replace("[\"board-1\", \"board-2\"]", "[\"board-1\", \"board-7\"]"),
    );
    assert!(
        error.contains("client[0].targets: no target is named \"board-7\""),
        "{error}"
    );

    let error = configuration_error(
        directory.path(),
        &text.replacen(
            "manifest = \"board.toml\"",
            "manifest = \"missing.toml\"",
            1,
        ),
    );
    assert!(error.contains("target[0].manifest: cannot read"), "{error}");
    assert!(error.contains("missing.toml"), "{error}");

    let output = Command::new(binary()).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--configuration"));
}

#[test]
fn hash_token() {
    assert_eq!(
        hash("secret"),
        "2bb80d537b1da3e38bd30361aa855686bde0eacd7162fef6a25fe97bf527a25b"
    );
    let output = Command::new(binary())
        .arg("hash-token")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
}

#[tokio::test]
async fn disconnect_in_the_queue_drops_the_job() {
    let server = Server::start(&[]);
    let script = held(&server);
    let running = server.run("board-1", "", &script);
    let leaving = async {
        server.wait_busy("board-1").await;
        let marker = server.path("ran");
        let address = server.address.clone();
        let script = format!("touch {}\n", marker.display());
        let waiting = tokio::spawn(async move {
            send(
                &address,
                "POST",
                "/targets/board-1/run",
                Some(TOKEN),
                script,
            )
            .await
        });
        // Let the request reach the queue, then disconnect.
        tokio::time::sleep(Duration::from_millis(300)).await;
        waiting.abort();
        let _ = waiting.await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        std::fs::write(server.path("release"), "").unwrap();
        marker
    };
    let (running, marker) = tokio::join!(running, leaving);
    assert_eq!(running.0, StatusCode::CREATED);
    // A job that started after the release would run before this one ends.
    let (status, _) = server.run("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(!marker.exists(), "the job of the disconnected client ran");
}
