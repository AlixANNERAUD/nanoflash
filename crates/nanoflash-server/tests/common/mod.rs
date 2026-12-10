//! The helpers of the tests of the server: a server process, an HTTP client and the
//! configuration of the tests.

#![allow(dead_code)]

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{HeaderMap, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub mod schema;

/// The start of the `type` member of every problem detail.
pub const PROBLEM_BASE: &str =
    "https://alixanneraud.github.io/nanoflash/reference/test-server-api.html";

pub const TOKEN: &str = "token-of-the-continuous-integration";
pub const OTHER_TOKEN: &str = "token-of-another-client";

pub const MANIFEST: &str = "\
[[board]]
identifier = \"one\"
protocol = \"samba\"
chip = \"nrf52840\"

[[board]]
identifier = \"two\"
protocol = \"samba\"
chip = \"nrf52840\"
";

pub fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_nanoflash-server")
}

/// The digest of `token`, from `nanoflash-server hash-token`.
pub fn hash(token: &str) -> String {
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
pub struct Server {
    pub child: Child,
    pub address: String,
    pub directory: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// Start a server. `settings` replace the default values of the top-level fields.
    pub fn start(settings: &[(&str, &str)]) -> Server {
        let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let (path, _) = write_configuration(directory.path(), settings);
        Server::launch(directory, server_command(&path))
    }

    /// Start the server `command` in `directory`. The log of the server is `server.log` in
    /// `directory`.
    pub fn launch(directory: tempfile::TempDir, mut command: Command) -> Server {
        let log = std::fs::File::create(directory.path().join("server.log")).unwrap();
        let mut child = command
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

    pub fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    /// Send a request and return the response with its body, and the task of the connection.
    pub async fn send(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: impl Into<Bytes>,
    ) -> (Response<Incoming>, tokio::task::JoinHandle<()>) {
        send(&self.address, method, path, token, body).await
    }

    /// Send a request and read the whole response.
    pub async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: impl Into<Bytes>,
    ) -> (StatusCode, HeaderMap, String) {
        call(&self.address, method, path, token, body).await
    }

    /// Create a run of `image` on `target`. `query` is empty, or starts with `?`. Return the
    /// status, the headers and the body: the run, or the problem.
    pub async fn create(
        &self,
        target: &str,
        query: &str,
        image: impl Into<Bytes>,
    ) -> (StatusCode, HeaderMap, Value) {
        let path = format!("/targets/{target}/runs{query}");
        let (status, headers, body) = self.call("POST", &path, Some(TOKEN), image).await;
        let value = serde_json::from_str(&body)
            .unwrap_or_else(|failure| panic!("{status}: {failure}: {body:?}"));
        (status, headers, value)
    }

    /// The records of the output of the run `identifier`. `query` is empty, or starts with `?`.
    /// Empty lines are not records. For a status other than `200`, the only value is the body.
    pub async fn output(&self, identifier: &str, query: &str) -> (StatusCode, Vec<Value>) {
        let path = format!("/runs/{identifier}/output{query}");
        let (status, _, body) = self.call("GET", &path, Some(TOKEN), "").await;
        (status, records(status, &body))
    }

    /// Create a run of the script `script` on `target`, and follow its output to the end. Return
    /// the status of the creation, and the records. When the creation fails, the only value is the
    /// problem.
    pub async fn run(&self, target: &str, query: &str, script: &str) -> (StatusCode, Vec<Value>) {
        let (status, _, run) = self.create(target, query, script.to_string()).await;
        if status != StatusCode::CREATED {
            return (status, vec![run]);
        }
        let identifier = run["identifier"].as_str().unwrap();
        let (followed, records) = self.output(identifier, "?follow=true").await;
        assert_eq!(followed, StatusCode::OK, "{records:?}");
        (status, records)
    }

    /// `GET /runs/{identifier}`: the status and the body.
    pub async fn get_run(&self, identifier: &str) -> (StatusCode, Value) {
        let path = format!("/runs/{identifier}");
        let (status, _, body) = self.call("GET", &path, Some(TOKEN), "").await;
        let value = serde_json::from_str(&body)
            .unwrap_or_else(|failure| panic!("{status}: {failure}: {body:?}"));
        (status, value)
    }

    /// Wait at most 15 s until the run `identifier` is finished, and return it.
    pub async fn wait_finished(&self, identifier: &str) -> Value {
        let start = Instant::now();
        loop {
            let (status, run) = self.get_run(identifier).await;
            assert_eq!(status, StatusCode::OK, "{run}");
            if run["state"] == "finished" {
                return run;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "the run {identifier} did not finish: {run}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait until `target` is busy.
    pub async fn wait_busy(&self, target: &str) {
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

/// The records in the body of a response. An empty line is the keep-alive of the server, not a
/// record. The records of the server are checked against the schema. A response with a status
/// other than `200` has one value: its body.
pub fn records(status: StatusCode, body: &str) -> Vec<Value> {
    if status != StatusCode::OK {
        return vec![
            serde_json::from_str(body)
                .unwrap_or_else(|failure| panic!("{status}: {failure}: {body:?}")),
        ];
    }
    let records: Vec<Value> = body
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|failure| panic!("{failure}: {line:?}"))
        })
        .collect();
    schema::check_server_records(&records);
    records
}

/// The address that the reference `reference` names, when it is in a response to the request
/// for the path `base` (RFC 3986, section 5.2: the reference replaces the last segment of the
/// path, and the segments `.` and `..` are removed).
pub fn resolve(base: &str, reference: &str) -> String {
    let mut segments: Vec<&str> = base.split('/').collect();
    segments.pop();
    segments.extend(reference.split('/'));
    let mut resolved: Vec<&str> = Vec::new();
    for segment in segments {
        match segment {
            "." => {}
            ".." => {
                // The first segment is the empty one before the first '/'.
                if resolved.len() > 1 {
                    resolved.pop();
                }
            }
            other => resolved.push(other),
        }
    }
    resolved.join("/")
}

/// Send a request to the server at `address` and return the response with its body, and the
/// task of the connection.
pub async fn send(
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
pub async fn call(
    address: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: impl Into<Bytes>,
) -> (StatusCode, HeaderMap, String) {
    let (response, _) = send(address, method, path, token, body).await;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8(body.to_vec()).unwrap())
}

/// Send `head` and `body` on a new connection, and read the answer until the server closes the
/// connection. Return the status, the headers and the body of the answer.
pub async fn raw_exchange(
    server: &Server,
    head: &str,
    body: &[u8],
) -> (StatusCode, hyper::HeaderMap, String) {
    let mut stream = TcpStream::connect(&server.address).await.unwrap();
    let mut request = head.as_bytes().to_vec();
    request.extend_from_slice(body);
    // The server can answer, and close the connection, before it reads the whole request.
    let _ = stream.write_all(&request).await;
    let mut received = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut received))
        .await
        .expect("the server did not close the connection")
        .ok();
    let text = String::from_utf8_lossy(&received).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect(&text);
    let mut lines = head.lines();
    let status = lines.next().unwrap();
    let code = status.split(' ').nth(1).unwrap().parse::<u16>().unwrap();
    let mut headers = hyper::HeaderMap::new();
    for line in lines {
        let (name, value) = line.split_once(':').unwrap();
        headers.append(
            hyper::header::HeaderName::from_bytes(name.trim().to_ascii_lowercase().as_bytes())
                .unwrap(),
            hyper::header::HeaderValue::from_str(value.trim()).unwrap(),
        );
    }
    (
        StatusCode::from_u16(code).unwrap(),
        headers,
        body.to_string(),
    )
}

/// Check that `body` is the problem detail with the type `slug` and the status `status`, and return
/// it. The member `error` repeats `detail`: the released client reads it.
pub fn problem(status: StatusCode, headers: &HeaderMap, body: &str, slug: &str) -> Value {
    assert_eq!(
        headers["content-type"], "application/problem+json",
        "{status}: {body}"
    );
    let value: Value =
        serde_json::from_str(body).unwrap_or_else(|failure| panic!("{failure}: {body}"));
    assert_eq!(value["type"], format!("{PROBLEM_BASE}#{slug}"), "{body}");
    assert_eq!(value["status"], status.as_u16(), "{body}");
    assert!(
        value["title"]
            .as_str()
            .is_some_and(|title| !title.is_empty()),
        "{body}"
    );
    assert!(value["detail"].is_string(), "{body}");
    assert_eq!(value["error"], value["detail"], "{body}");
    value
}

/// Write the configuration, the manifest and return the path of the configuration and its text.
pub fn write_configuration(directory: &Path, settings: &[(&str, &str)]) -> (PathBuf, String) {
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
pub fn output(records: &[Value]) -> Vec<Value> {
    schema::check_server_records(records);
    let output: Vec<Value> = records
        .iter()
        .filter(|record| record.get("arguments").is_none())
        .cloned()
        .collect();
    assert_eq!(output.len() + 1, records.len(), "{records:?}");
    output
}

/// The arguments the fake command got.
pub fn arguments(records: &[Value]) -> Vec<String> {
    schema::check_server_records(records);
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

pub fn result(records: &[Value]) -> &Value {
    schema::check_server_records(records);
    let last = records.last().unwrap();
    assert_eq!(last["record"], "server-result", "{records:?}");
    last
}

/// Wait at most 5 s until `path` exists.
pub async fn wait_file(path: &Path) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if path.exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// A script that runs until the file `release` exists, for at most 10 s.
pub fn held(server: &Server) -> String {
    format!(
        "i=0\nwhile [ ! -e {} ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i + 1)); done\n",
        server.path("release").display()
    )
}

/// The command that starts the server with the configuration at `path`.
pub fn server_command(path: &Path) -> Command {
    let mut command = Command::new(binary());
    command.arg("--configuration").arg(path);
    command
}

/// The log of the server.
pub fn log(server: &Server) -> String {
    std::fs::read_to_string(server.path("server.log")).unwrap_or_default()
}

/// Whether the process `pid` runs. A process that ended and that its parent has not collected
/// yet (a zombie) does not run.
pub fn running(pid: i32) -> bool {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    if kill(Pid::from_raw(pid), None).is_err() {
        return false;
    }
    // On Linux, the state of the process is after the name, which ends with ") ".
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat
            .rsplit_once(") ")
            .is_some_and(|(_, state)| state.starts_with('Z')),
        Err(_) => true,
    }
}

/// Wait at most 5 s until the process whose identifier is in the file `path` does not run.
pub async fn wait_stopped(path: &Path) -> bool {
    assert!(wait_file(path).await, "no file {}", path.display());
    let pid: i32 = std::fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if !running(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// Wait at most 10 s until the run `identifier` is running.
pub async fn wait_running(server: &Server, identifier: &str) {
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
pub async fn input(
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
pub async fn fill_pipe(server: &Server, identifier: &str) -> (hyper::HeaderMap, String, Duration) {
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
