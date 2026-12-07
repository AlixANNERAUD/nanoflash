//! The server as a process, with `tests/fake-nanoflash` as its `nanoflash` command.
//!
//! The image of each request is a shell script that the fake command runs: it chooses the
//! output, the duration and the exit code of the run. The scripts write to files in the
//! directory of the test to show the order of the jobs.

#![cfg(unix)]

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TOKEN: &str = "token-of-the-continuous-integration";
const OTHER_TOKEN: &str = "token-of-another-client";

const MANIFEST: &str = "\
[[board]]
identifier = \"one\"
protocol = \"samba\"
chip = \"nrf52840\"

[[board]]
identifier = \"two\"
protocol = \"samba\"
chip = \"nrf52840\"
";

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_nanoflash-server")
}

/// The digest of `token`, from `nanoflash-server hash-token`.
fn hash(token: &str) -> String {
    let mut child = Command::new(binary())
        .arg("hash-token")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{token}\n").as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// A server process and the directory of its configuration, state and files.
struct Server {
    child: Child,
    address: String,
    directory: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// Start a server. `settings` replace the default values of the top-level fields.
    fn start(settings: &[(&str, &str)]) -> Server {
        let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let (path, _) = write_configuration(directory.path(), settings);
        let log = std::fs::File::create(directory.path().join("server.log")).unwrap();
        let mut child = Command::new(binary())
            .arg("--configuration")
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let Some(address) = line.trim().strip_prefix("listening on http://") else {
            let mut log = String::new();
            let _ = std::fs::File::open(directory.path().join("server.log"))
                .and_then(|mut file| file.read_to_string(&mut log));
            panic!("the server did not start: {line:?}, log: {log}");
        };
        Server {
            address: address.to_string(),
            child,
            directory,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    /// Send a request and return the response with its body, and the task of the connection.
    async fn send(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: impl Into<Bytes>,
    ) -> (Response<Incoming>, tokio::task::JoinHandle<()>) {
        send(&self.address, method, path, token, body).await
    }

    /// Send a request and read the whole response.
    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: impl Into<Bytes>,
    ) -> (StatusCode, hyper::HeaderMap, String) {
        call(&self.address, method, path, token, body).await
    }

    /// Run `script` on `target` and return the status and the records of the response.
    async fn run(&self, target: &str, query: &str, script: &str) -> (StatusCode, Vec<Value>) {
        let path = format!("/targets/{target}/run{query}");
        let (status, _, body) = self
            .call("POST", &path, Some(TOKEN), script.to_string())
            .await;
        let records = if status == StatusCode::OK {
            body.lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        } else {
            vec![serde_json::from_str(&body).unwrap()]
        };
        (status, records)
    }

    /// Wait until `target` is busy.
    async fn wait_busy(&self, target: &str) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            let (_, _, body) = self.call("GET", "/targets", Some(TOKEN), "").await;
            let list: Vec<Value> = serde_json::from_str(&body).unwrap();
            if list
                .iter()
                .any(|entry| entry["name"] == target && entry["busy"] == true)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{target} never became busy");
    }
}

/// Send a request to the server at `address` and return the response with its body, and the
/// task of the connection.
async fn send(
    address: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: impl Into<Bytes>,
) -> (Response<Incoming>, tokio::task::JoinHandle<()>) {
    let stream = TcpStream::connect(address).await.unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    let connection = tokio::spawn(async move {
        let _ = connection.await;
    });
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", address);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let request = request.body(Full::new(body.into())).unwrap();
    (sender.send_request(request).await.unwrap(), connection)
}

/// Send a request to the server at `address` and read the whole response.
async fn call(
    address: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: impl Into<Bytes>,
) -> (StatusCode, hyper::HeaderMap, String) {
    let (response, _) = send(address, method, path, token, body).await;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8(body.to_vec()).unwrap())
}

/// Write the configuration, the manifest and return the path of the configuration and its text.
fn write_configuration(directory: &Path, settings: &[(&str, &str)]) -> (PathBuf, String) {
    std::fs::write(directory.join("board.toml"), MANIFEST).unwrap();
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-nanoflash");
    let mut fields: Vec<(String, String)> = [
        ("listen", "\"127.0.0.1:0\""),
        ("state-directory", "\"state\""),
        ("maximum-image-size", "\"4 KiB\""),
        ("default-timeout", "\"5s\""),
        ("maximum-timeout", "\"10s\""),
        ("flash-allowance", "\"5s\""),
        ("queue-length", "2"),
        ("queue-wait", "\"10s\""),
        ("recover-timeout", "\"5s\""),
    ]
    .iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect();
    fields.push((
        "command".to_string(),
        format!("{:?}", fake.display().to_string()),
    ));
    for (key, value) in settings {
        match fields.iter_mut().find(|(known, _)| known == key) {
            Some(field) => field.1 = value.to_string(),
            None => fields.push((key.to_string(), value.to_string())),
        }
    }
    let mut text: String = fields
        .iter()
        .map(|(key, value)| format!("{key} = {value}\n"))
        .collect();
    let recovered = directory.join("recovered");
    text.push_str(&format!(
        "
[[target]]
name = \"board-1\"
manifest = \"board.toml\"
port = \"/dev/null\"
recover = [\"sh\", \"-c\", \"echo recovered >> {}\"]

[[target]]
name = \"board-2\"
manifest = \"board.toml\"
board = \"two\"
port = \"/dev/null\"

[[target]]
name = \"board-3\"
manifest = \"board.toml\"
port = \"/dev/null\"

[[client]]
name = \"continuous-integration\"
token-sha256 = \"{}\"
targets = [\"board-1\", \"board-2\"]

[[client]]
name = \"other\"
token-sha256 = \"{}\"
targets = [\"*\"]
",
        recovered.display(),
        hash(TOKEN),
        hash(OTHER_TOKEN),
    ));
    let path = directory.join("server.toml");
    std::fs::write(&path, &text).unwrap();
    (path, text)
}

/// The records of a run without the one of the arguments of the fake command, which is the
/// first line of its standard output. A `server-log` record of the standard error can come
/// before it.
fn output(records: &[Value]) -> Vec<Value> {
    let output: Vec<Value> = records
        .iter()
        .filter(|record| record.get("arguments").is_none())
        .cloned()
        .collect();
    assert_eq!(output.len() + 1, records.len(), "{records:?}");
    output
}

/// The arguments the fake command got.
fn arguments(records: &[Value]) -> Vec<String> {
    records
        .iter()
        .find_map(|record| record.get("arguments"))
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|argument| argument.as_str().unwrap().to_string())
        .collect()
}

fn result(records: &[Value]) -> &Value {
    let last = records.last().unwrap();
    assert_eq!(last["record"], "server-result", "{records:?}");
    last
}

/// Wait at most 5 s until `path` exists.
async fn wait_file(path: &Path) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if path.exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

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
    let error: Value = serde_json::from_str(&body).unwrap();
    assert!(error["error"].as_str().unwrap().contains("Authorization"));

    let (response, _) = server.send("GET", "/targets", None, "").await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let (status, _, body) = server
        .call("GET", "/targets", Some("wrong-token"), "")
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, "{\"error\":\"unknown token\"}");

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

    let (status, headers, body) = server.call("GET", "/targets", Some(TOKEN), "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(
        body,
        "[{\"name\":\"board-1\",\"busy\":false},{\"name\":\"board-2\",\"busy\":false}]"
    );
    let (_, _, body) = server.call("GET", "/targets", Some(OTHER_TOKEN), "").await;
    let list: Vec<Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(list.len(), 3);

    // The run needs a token too.
    let (status, _, _) = server
        .call("POST", "/targets/board-1/run", None, "exit 0")
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn errors_before_the_run() {
    let server = Server::start(&[]);
    let (status, records) = server.run("board-3", "", "exit 0").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(records[0]["error"].as_str().unwrap().contains("board-3"));

    let (status, records) = server.run("board-9", "", "exit 0").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(records[0]["error"].as_str().unwrap().contains("board-9"));

    let image = "#".repeat(4097);
    let (status, records) = server.run("board-1", "", &image).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(records[0]["error"].as_str().unwrap().contains("4 KiB"));

    for query in [
        "?timeout=soon",
        "?timeout=0s",
        "?colour=blue",
        "?until=",
        "?until=a&until=b",
        "?fail-on=a%0Ab",
    ] {
        let (status, records) = server.run("board-1", query, "exit 0").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert!(records[0]["error"].is_string(), "{query}");
    }
    let (status, _) = server.run("board-1", "", "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, headers, _) = server
        .call("GET", "/targets/board-1/run", Some(TOKEN), "")
        .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers["allow"], "POST");
    let (status, _, _) = server.call("GET", "/other", Some(TOKEN), "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// An image sent in chunks, without its length, is refused once it passes the maximum.
#[tokio::test]
async fn image_limit_while_it_streams() {
    let server = Server::start(&[]);
    let mut stream = TcpStream::connect(&server.address).await.unwrap();
    let header = format!(
        "POST /targets/board-1/run HTTP/1.1\r\nhost: {}\r\nauthorization: Bearer {TOKEN}\r\ntransfer-encoding: chunked\r\n\r\n",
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
    let (response, _) = server
        .send(
            "POST",
            "/targets/board-2/run?until=READY&fail-on=PANIC&fail-on=ERROR%20X&timeout=1h",
            Some(TOKEN),
            script,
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
    let state = server.path("state");
    assert_eq!(arguments[0], "run");
    assert!(arguments[1].starts_with(&format!("{}/job-", state.display())));
    assert!(arguments[1].ends_with("/image.bin"));
    // The timeout of 1 h is clamped to the maximum of 10 s.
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
            "--fail-on=ERROR X",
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
        &serde_json::json!({"record": "server-result", "exit-code": 3, "timed-out-by-server": false})
    );
    assert_eq!(output.len(), 4);

    // The image is deleted after the run.
    let leftovers: Vec<_> = std::fs::read_dir(&state).unwrap().collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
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
    assert_eq!(first.0, StatusCode::OK);
    assert_eq!(second.0, StatusCode::OK);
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
    assert_eq!(first.0, StatusCode::OK);
    assert_eq!(second.0, StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "start\nstart\nend\nend\n"
    );
}

/// A script that runs until the file `release` exists, for at most 10 s.
fn held(server: &Server) -> String {
    format!(
        "i=0\nwhile [ ! -e {} ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i + 1)); done\n",
        server.path("release").display()
    )
}

#[tokio::test]
async fn full_queue() {
    let server = Server::start(&[("queue-length", "1")]);
    let script = held(&server);
    let running = server.run("board-1", "", &script);
    let others = async {
        server.wait_busy("board-1").await;
        // The queue holds one request: of the two next requests, one waits and the other is
        // refused at once.
        let request = || {
            let address = server.address.clone();
            tokio::spawn(async move {
                call(
                    &address,
                    "POST",
                    "/targets/board-1/run",
                    Some(TOKEN),
                    "exit 0",
                )
                .await
            })
        };
        let second = request();
        let third = request();
        let start = Instant::now();
        while !second.is_finished() && !third.is_finished() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "no request was refused"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (refused, waiting) = if second.is_finished() {
            (second, third)
        } else {
            (third, second)
        };
        let (status, headers, body) = refused.await.unwrap();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(headers["retry-after"], "5");
        assert!(body.contains("full"), "{body}");
        std::fs::write(server.path("release"), "").unwrap();
        assert_eq!(waiting.await.unwrap().0, StatusCode::OK);
    };
    let (running, ()) = tokio::join!(running, others);
    assert_eq!(running.0, StatusCode::OK);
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
    assert_eq!(running.0, StatusCode::OK);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(headers.contains_key("retry-after"));
    assert!(body.contains("busy"), "{body}");
}

#[tokio::test]
async fn deadline_stops_the_command_and_recovers() {
    let server = Server::start(&[("default-timeout", "\"1s\""), ("flash-allowance", "\"0s\"")]);
    let start = Instant::now();
    let (status, records) = server
        .run("board-1", "", "echo '{\"started\":true}'\nsleep 10\n")
        .await;
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(status, StatusCode::OK);
    let output = output(&records);
    assert_eq!(output[0], serde_json::json!({"started": true}));
    assert_eq!(output[1]["record"], "server-log");
    assert_eq!(
        result(&output),
        &serde_json::json!({"record": "server-result", "exit-code": 137, "timed-out-by-server": true})
    );
    assert!(wait_file(&server.path("recovered")).await);
}

#[tokio::test]
async fn device_error_recovers() {
    let server = Server::start(&[]);
    let (status, records) = server.run("board-1", "", "exit 2\n").await;
    assert_eq!(status, StatusCode::OK);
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

    let pid = std::fs::read_to_string(&pid_file).unwrap();
    let process = PathBuf::from(format!("/proc/{}/stat", pid.trim()));
    let start = Instant::now();
    let mut stopped = false;
    while start.elapsed() < Duration::from_secs(5) {
        // A process that has ended and is not yet collected is a zombie ("Z").
        match std::fs::read_to_string(&process) {
            Err(_) => stopped = true,
            Ok(stat) => {
                stopped = stat
                    .split(") ")
                    .nth(1)
                    .is_some_and(|rest| rest.starts_with('Z'))
            }
        }
        if stopped {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(stopped, "the command still runs");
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
    assert_eq!(running.0, StatusCode::OK);
    // A job that started after the release would run before this one ends.
    let (status, _) = server.run("board-1", "", "exit 0\n").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!marker.exists(), "the job of the disconnected client ran");
}
