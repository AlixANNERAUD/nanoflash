//! The limits of the server: clients that stop reading or sending, too many connections,
//! processes that the command starts, a second server on the same state directory, and the stop
//! of the server.

#![cfg(unix)]

mod common;

use common::*;
use http_body_util::BodyExt;
use hyper::StatusCode;
use serde_json::Value;
use std::process::Command;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Read from `stream` until the server closes it, for at most 5 s. Return what was read.
async fn read_until_closed(stream: &mut TcpStream) -> Option<String> {
    let mut received = Vec::new();
    match tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut received)).await {
        Ok(_) => Some(String::from_utf8_lossy(&received).into_owned()),
        Err(_) => None,
    }
}

/// Create a run of `script` on `target`, and start to follow its output. Return the response, as
/// soon as its head is there, and the task of its connection.
async fn follow(
    server: &Server,
    target: &str,
    script: String,
) -> (
    hyper::Response<hyper::body::Incoming>,
    tokio::task::JoinHandle<()>,
) {
    let (status, _, run) = server.create(target, "", script).await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let path = format!(
        "/runs/{}/output?follow=true",
        run["identifier"].as_str().unwrap()
    );
    let (response, connection) = server.send("GET", &path, Some(TOKEN), "").await;
    assert_eq!(response.status(), StatusCode::OK);
    (response, connection)
}

/// Stop the process whose identifier is in the file `path`, if the file exists.
fn kill_process(path: &std::path::Path) {
    if let Some(pid) = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse().ok())
    {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}

/// The end of a script that waits until its process in a new session wrote its identifier to
/// `path`, then exits. Before that, the process can still be in the group of the command, which
/// the server stops when the command ends.
fn session_started(path: &std::path::Path) -> String {
    format!(
        "i=0\nwhile [ ! -s {} ] && [ $i -lt 100 ]; do sleep 0.05; i=$((i + 1)); done\nexit 0\n",
        path.display()
    )
}

/// When a process of a new session holds the output open after the command ended, the server
/// stops reading about 2 s after the last line. The bound of the test is 3.5 s, for slow machines.
#[tokio::test]
async fn output_held_open_after_the_end() {
    let server = Server::start(&[]);
    let holder = server.path("holder");
    // The process sends one line 1 s after the end of the command, then holds the output open.
    let script = format!(
        "setsid sh -c 'echo $$ > {}; sleep 1; echo \"{{\\\"line\\\":\\\"late\\\"}}\"; exec sleep 10' &\n{}",
        holder.display(),
        session_started(&holder)
    );
    let (response, _connection) = follow(&server, "board-1", script).await;
    let mut body = response.into_body();
    let mut received = Vec::new();
    let mut late = None;
    while let Some(frame) = tokio::time::timeout(Duration::from_secs(20), body.frame())
        .await
        .expect("the response did not end")
    {
        received.extend_from_slice(frame.unwrap().data_ref().unwrap());
        if late.is_none() && String::from_utf8_lossy(&received).contains("late") {
            late = Some(Instant::now());
        }
    }
    let silence = late.expect("no late line").elapsed();
    kill_process(&holder);
    let records: Vec<Value> = String::from_utf8(received)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let output = output(&records);
    assert!(
        output.contains(&serde_json::json!({"line": "late"})),
        "{output:?}"
    );
    assert!(output.contains(&serde_json::json!({
        "record": "server-log",
        "text": "nanoflash-server: the output stayed open after the command ended, the server stopped reading it"
    })), "{output:?}");
    assert_eq!(result(&output)["exit-code"], 0);
    assert!(
        silence >= Duration::from_millis(1500) && silence <= Duration::from_millis(3500),
        "the server read the output for {silence:?} after the last line"
    );
}

/// A process of a new session floods the output after the command ended with exit code 0.
/// Without the limit, the server would read until the longer of the client timeout and 10 s,
/// because every line is a change. With `maximum-output-size`, it stops reading at the limit: the
/// run is finished within 5 s, and the result tells it.
#[tokio::test]
async fn output_limit_stops_a_flood_after_the_end() {
    let server = Server::start(&[
        ("maximum-output-size", "\"64 KiB\""),
        ("client-timeout", "\"30s\""),
    ]);
    let holder = server.path("holder");
    // The flood starts 0.3 s after the end of the command.
    let script = format!(
        "setsid sh -c 'echo $$ > {}; sleep 0.3; exec yes \"{{\\\"line\\\":\\\"flood\\\"}}\"' &\n{}",
        holder.display(),
        session_started(&holder)
    );
    let start = Instant::now();
    let (status, _, run) = server.create("board-1", "", script).await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let identifier = run["identifier"].as_str().unwrap();
    let (followed, records) = server.output(identifier, "?follow=true").await;
    let elapsed = start.elapsed();
    kill_process(&holder);
    assert_eq!(followed, StatusCode::OK, "{records:?}");
    assert!(
        elapsed < Duration::from_secs(5),
        "the run took {elapsed:?} to finish"
    );
    let last = result(&records);
    assert_eq!(last["exit-code"], 0, "{last}");
    assert_eq!(last["stopped-by"], "output-limit", "{last}");
    let output = output(&records);
    let note = &output[output.len() - 2];
    assert!(
        note["text"]
            .as_str()
            .unwrap()
            .contains("maximum-output-size (64 KiB)"),
        "{note}"
    );
    assert_eq!(server.get_run(identifier).await.1["state"], "finished");
}

#[tokio::test]
async fn processes_of_the_command_stop_at_the_deadline() {
    let server = Server::start(&[("default-timeout", "\"1s\""), ("flash-allowance", "\"0s\"")]);
    let grandchild = server.path("grandchild");
    let script = format!("sleep 30 &\necho $! > {}\nwait\n", grandchild.display());
    let (status, records) = server.run("board-1", "", &script).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(records.last().unwrap()["timed-out-by-server"], true);
    assert_eq!(records.last().unwrap()["stopped-by"], "deadline");
    assert!(
        wait_stopped(&grandchild).await,
        "the process of the command still runs"
    );
}

/// `SIGTERM` stops the jobs and their processes, sends the last records, and ends the server. A
/// run that waits in the queue never starts: its follower gets a note, the last record without an
/// exit code, and the end of the response.
#[tokio::test]
async fn stop_of_the_server() {
    let mut server = Server::start(&[]);
    let command = server.path("command");
    let grandchild = server.path("grandchild");
    let script = format!(
        "echo $$ > {}\nsleep 30 &\necho $! > {}\necho '{{\"started\":true}}'\nwait\n",
        command.display(),
        grandchild.display()
    );
    let (response, _connection) = follow(&server, "board-1", script).await;
    let mut body = response.into_body();
    let mut received = Vec::new();
    while !String::from_utf8_lossy(&received).contains("started") {
        let frame = body.frame().await.unwrap().unwrap();
        received.extend_from_slice(frame.data_ref().unwrap());
    }
    // The board is busy: this run waits in the queue, and a client follows it.
    let marker = server.path("queued-ran");
    let (queued, _queued_connection) =
        follow(&server, "board-1", format!("touch {}\n", marker.display())).await;
    let queued_body = queued.into_body();

    let pid = nix::unistd::Pid::from_raw(i32::try_from(server.child.id()).unwrap());
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).unwrap();
    let rest = tokio::time::timeout(Duration::from_secs(10), body.collect())
        .await
        .expect("the response did not end")
        .unwrap()
        .to_bytes();
    received.extend_from_slice(&rest);
    let queued_rest = tokio::time::timeout(Duration::from_secs(10), queued_body.collect())
        .await
        .expect("the response of the queued run did not end")
        .unwrap()
        .to_bytes();
    let queued_records: Vec<Value> = String::from_utf8(queued_rest.to_vec())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        queued_records,
        [
            serde_json::json!({
                "record": "server-log",
                "text": "nanoflash-server: the server stops, the run did not start"
            }),
            serde_json::json!({
                "record": "server-result",
                "exit-code": null,
                "timed-out-by-server": false,
                "stopped-by": "shutdown"
            }),
        ]
    );
    assert!(!marker.exists(), "the queued run started");
    let records: Vec<Value> = String::from_utf8(received)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let output = output(&records);
    assert!(output.contains(&serde_json::json!({
        "record": "server-log",
        "text": "nanoflash-server: the server stops, it stopped the command"
    })));
    assert_eq!(
        result(&output),
        &serde_json::json!({"record": "server-result", "exit-code": 137, "timed-out-by-server": false, "stopped-by": "shutdown"})
    );

    let start = Instant::now();
    let status = loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            break status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the server still runs"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(status.success(), "{status:?}");
    assert!(wait_stopped(&command).await);
    assert!(wait_stopped(&grandchild).await);
    // The stop of the server does not recover the board.
    assert!(!server.path("recovered").exists());
}

/// A client of the old endpoint that is slow does not hold the server back: when the server stops,
/// the handler answers `503 server-stopping` at once, not after the client timeout.
#[tokio::test]
async fn stop_of_the_server_ends_a_slow_request_to_the_old_endpoint() {
    let mut server = Server::start(&[]);
    let head = "POST /targets/board-1/run HTTP/1.1\r\nhost: test\r\nconnection: close\r\ncontent-length: 100\r\n\r\n";
    let mut stream = TcpStream::connect(&server.address).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(b"abc").await.unwrap();
    // The handler waits for the rest of the body.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let pid = nix::unistd::Pid::from_raw(i32::try_from(server.child.id()).unwrap());
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).unwrap();
    let mut received = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut received))
        .await
        .expect("the handler did not answer when the server stopped")
        .ok();
    let text = String::from_utf8_lossy(&received);
    assert!(text.starts_with("HTTP/1.1 503"), "{text}");
    assert!(text.contains("server-stopping"), "{text}");
    let status = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = server.child.try_wait().unwrap() {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the server still runs");
    assert!(status.success(), "{status:?}");
}

/// Past the maximum, the server accepts no connection until one ends.
#[tokio::test]
async fn connection_limit() {
    let server = Server::start(&[("maximum-connections", "2")]);
    let first = TcpStream::connect(&server.address).await.unwrap();
    let _second = TcpStream::connect(&server.address).await.unwrap();
    let waiting = tokio::time::timeout(
        Duration::from_millis(500),
        server.call("GET", "/health", None, ""),
    )
    .await;
    assert!(waiting.is_err(), "a third connection was served");
    drop(first);
    let (status, _, _) = tokio::time::timeout(
        Duration::from_secs(5),
        server.call("GET", "/health", None, ""),
    )
    .await
    .expect("no connection was served after one ended");
    assert_eq!(status, StatusCode::OK);
}

/// With few file descriptors, the server pauses after each failed accept instead of trying
/// again at once, and serves again once connections end.
#[tokio::test]
async fn accept_errors_pause() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (path, _) = write_configuration(directory.path(), &[]);
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg("ulimit -n 32 && exec \"$0\" --configuration \"$1\"")
        .arg(binary())
        .arg(&path);
    let server = Server::launch(directory, command);
    let mut streams = Vec::new();
    for _ in 0..40 {
        streams.push(TcpStream::connect(&server.address).await.unwrap());
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let errors = log(&server).matches("cannot accept a connection").count();
    assert!(
        errors > 0,
        "no accept error: the limit is too high for the test"
    );
    assert!(errors <= 10, "{errors} accept errors in 1 s");
    drop(streams);
    let (status, _, _) = tokio::time::timeout(
        Duration::from_secs(5),
        server.call("GET", "/health", None, ""),
    )
    .await
    .expect("the server does not serve again");
    assert_eq!(status, StatusCode::OK);
}

/// A client that does not send the header of its request within the client timeout is
/// disconnected.
#[tokio::test]
async fn header_timeout() {
    let server = Server::start(&[("client-timeout", "\"1s\"")]);
    let mut silent = TcpStream::connect(&server.address).await.unwrap();
    assert!(read_until_closed(&mut silent).await.is_some());
    let mut partial = TcpStream::connect(&server.address).await.unwrap();
    partial
        .write_all(b"GET /health HTTP/1.1\r\nhost: test\r\n")
        .await
        .unwrap();
    assert!(read_until_closed(&mut partial).await.is_some());
}

/// A client that stops in the middle of its image gets 408 after the client timeout.
#[tokio::test]
async fn upload_timeout() {
    let server = Server::start(&[("client-timeout", "\"1s\"")]);
    let mut stream = TcpStream::connect(&server.address).await.unwrap();
    let request = format!(
        "POST /targets/board-1/run HTTP/1.1\r\nhost: test\r\nauthorization: Bearer {TOKEN}\r\ncontent-length: 100\r\n\r\nexit 0\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let response = read_until_closed(&mut stream).await.expect("no answer");
    assert!(response.starts_with("HTTP/1.1 408"), "{response}");
}

/// The runs of a stopped server do not survive: a server that cannot delete them does not
/// start, because no task would ever delete them. The test needs a user that the permissions
/// bind, so it does nothing for the superuser.
#[tokio::test]
async fn a_server_that_cannot_delete_the_old_runs_does_not_start() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (path, _) = write_configuration(directory.path(), &[]);
    let old = directory.path().join("state/runs/old");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("output.ndjson"), "{}\n").unwrap();
    // A directory that nobody can write to keeps its file.
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o500)).unwrap();
    let mut child = server_command(&path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // A server that starts does not end: the test gives it 10 s to refuse.
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let ended = child.try_wait().unwrap().is_some();
    if !ended {
        let _ = child.kill();
    }
    let output = child.wait_with_output();
    let kept = old.join("output.ndjson").exists();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o700)).unwrap();
    let output = output.unwrap();
    if !kept {
        // The superuser deleted the file in spite of the permissions: nothing to check.
        return;
    }
    assert!(ended, "the server started with runs of a stopped server");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("state-directory: cannot delete")
            && stderr.contains("state/runs")
            && stderr.contains("which a stopped server left"),
        "{stderr}"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("listening"));
}

/// A second server refuses the state directory of the first, and a server deletes only the
/// jobs that a stopped server left in the directory of the jobs.
#[tokio::test]
async fn state_directory() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (path, _) = write_configuration(directory.path(), &[]);
    let state = directory.path().join("state");
    std::fs::create_dir_all(state.join("jobs/job-old")).unwrap();
    std::fs::create_dir_all(state.join("job-other")).unwrap();
    let server = Server::launch(directory, server_command(&path));
    assert!(!state.join("jobs/job-old").exists());
    assert!(state.join("job-other").exists());

    let output = server_command(&path).output().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("another server uses"), "{stderr}");
    drop(server);
}
