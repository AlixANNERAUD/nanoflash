//! One job: run `nanoflash run` on a board and send its output to the client, line by line.
//!
//! The command runs in its own process group, without a shell, with standard input closed. The
//! server stops the whole group when the deadline passes or when the client disconnects. Each
//! line of standard output goes to the client as it is; each line of standard error goes as a
//! `server-log` record. The last line is always the `server-result` record.

use crate::configuration;
use bytes::Bytes;
use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// The longest line of output the server passes on. A longer line is dropped, and a
/// `server-log` record tells the client.
const MAXIMUM_LINE: usize = 1 << 20;

/// How long the server waits for the rest of the output once the command has ended.
const DRAIN_TIME: Duration = Duration::from_secs(2);

/// The exit code of `nanoflash` for a device error.
const DEVICE_ERROR: i32 = 2;

/// What the server passes to `nanoflash run`.
#[derive(Debug)]
pub struct Invocation {
    /// The `nanoflash` command.
    pub command: PathBuf,
    /// The image file.
    pub image: PathBuf,
    /// The board manifest.
    pub manifest: PathBuf,
    /// The board of the manifest.
    pub board: Option<String>,
    /// The serial port.
    pub port: String,
    /// `--until`.
    pub until: Option<String>,
    /// `--fail-on`, in request order.
    pub fail_on: Vec<String>,
    /// `--timeout`.
    pub timeout: Duration,
}

impl Invocation {
    /// The arguments of the command, after the program.
    pub fn arguments(&self) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = vec![
            "run".into(),
            self.image.clone().into(),
            "--board".into(),
            self.manifest.clone().into(),
        ];
        if let Some(board) = &self.board {
            arguments.push("--board-identifier".into());
            arguments.push(board.into());
        }
        arguments.push("--port".into());
        arguments.push((&self.port).into());
        arguments.push("--json".into());
        // The texts of the client are given with '=', so that a text that starts with '-' is
        // never read as an option.
        if let Some(until) = &self.until {
            arguments.push(format!("--until={until}").into());
        }
        for text in &self.fail_on {
            arguments.push(format!("--fail-on={text}").into());
        }
        arguments.push("--timeout".into());
        arguments.push(format_timeout(self.timeout).into());
        arguments
    }

    /// Start the command, in `directory`.
    pub fn spawn(&self, directory: &Path) -> std::io::Result<Child> {
        let mut command = Command::new(&self.command);
        command
            .args(self.arguments())
            .current_dir(directory)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        command.spawn()
    }
}

/// A timeout in whole seconds, rounded up.
pub fn whole_seconds(timeout: Duration) -> u64 {
    let seconds = timeout.as_secs();
    if timeout.subsec_nanos() == 0 {
        seconds
    } else {
        seconds.saturating_add(1)
    }
}

/// A timeout as whole seconds, rounded up: `30s`.
pub fn format_timeout(timeout: Duration) -> String {
    format!("{}s", whole_seconds(timeout))
}

/// How a job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The exit code of the command; `128 + signal` when a signal stopped it.
    pub exit_code: i32,
    /// The server stopped the command at its deadline.
    pub timed_out_by_server: bool,
    /// The server stopped the command because the client disconnected.
    pub client_disconnected: bool,
}

impl Outcome {
    /// Whether the board may need its recovery command: the server stopped the command, or the
    /// command reported a device error.
    pub fn needs_recovery(&self) -> bool {
        self.timed_out_by_server || self.client_disconnected || self.exit_code == DEVICE_ERROR
    }
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct ResultRecord {
    record: &'static str,
    exit_code: i32,
    timed_out_by_server: bool,
}

#[derive(Serialize)]
struct LogRecord<'a> {
    record: &'static str,
    text: &'a str,
}

/// A `server-log` record, with its line end.
pub fn log_record(text: &str) -> Bytes {
    json_line(&LogRecord {
        record: "server-log",
        text,
    })
}

/// The `server-result` record of `outcome`, with its line end.
pub fn result_record(outcome: &Outcome) -> Bytes {
    json_line(&ResultRecord {
        record: "server-result",
        exit_code: outcome.exit_code,
        timed_out_by_server: outcome.timed_out_by_server,
    })
}

fn json_line(record: &impl Serialize) -> Bytes {
    // Serializing these records cannot fail: they hold strings and integers only.
    let mut line = serde_json::to_vec(record).unwrap_or_default();
    line.push(b'\n');
    Bytes::from(line)
}

/// Watch `child` until it ends, the deadline passes or the client disconnects. Send its output
/// to `sender` as it comes, then the `server-result` record.
pub async fn supervise(
    mut child: Child,
    sender: &mpsc::Sender<Bytes>,
    deadline: Instant,
    description: &str,
) -> Outcome {
    // The identifier is gone once the command has ended: keep it for its process group.
    let group = child.id();
    let stdout = child
        .stdout
        .take()
        .map(|stdout| tokio::spawn(forward(stdout, sender.clone(), Stream::Output)));
    let stderr = child
        .stderr
        .take()
        .map(|stderr| tokio::spawn(forward(stderr, sender.clone(), Stream::Error)));

    let mut timed_out_by_server = false;
    let mut client_disconnected = false;
    let status = tokio::select! {
        status = child.wait() => status,
        () = tokio::time::sleep_until(deadline) => {
            timed_out_by_server = true;
            stop(&mut child, group).await
        }
        () = sender.closed() => {
            client_disconnected = true;
            stop(&mut child, group).await
        }
    };
    // Processes that the command started may still hold the output open.
    stop_group(group);
    for reader in [stdout, stderr].into_iter().flatten() {
        finish(reader).await;
    }

    let exit_code = match status {
        Ok(status) => exit_code(status),
        Err(error) => {
            eprintln!("{description}: cannot wait for the command: {error}");
            255
        }
    };
    let outcome = Outcome {
        exit_code,
        timed_out_by_server,
        client_disconnected,
    };
    if timed_out_by_server {
        let _ = sender
            .send(log_record(
                "nanoflash-server: the deadline of the run passed, the server stopped the command",
            ))
            .await;
    }
    let _ = sender.send(result_record(&outcome)).await;
    outcome
}

/// Wait for a reader for at most [`DRAIN_TIME`], then stop it.
async fn finish(mut reader: JoinHandle<()>) {
    if tokio::time::timeout(DRAIN_TIME, &mut reader).await.is_err() {
        reader.abort();
    }
}

/// Stop `child` and its process group `group`, and wait for `child`.
async fn stop(child: &mut Child, group: Option<u32>) -> std::io::Result<ExitStatus> {
    stop_group(group);
    let _ = child.start_kill();
    child.wait().await
}

/// Send `SIGKILL` to the process group `group`, which the server created for a command. Its
/// identifier is the one of the command.
#[cfg(unix)]
fn stop_group(group: Option<u32>) {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    if let Some(group) = group.and_then(|id| i32::try_from(id).ok()) {
        // The group can be gone already: the error is not useful.
        let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
    }
}

/// Other systems have no process groups: only the command itself is stopped.
#[cfg(not(unix))]
fn stop_group(_group: Option<u32>) {}

#[cfg(unix)]
fn exit_code(status: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(255)
}

#[cfg(not(unix))]
fn exit_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or(255)
}

#[derive(Clone, Copy)]
enum Stream {
    Output,
    Error,
}

/// Send each line of `stream` to `sender`, until the end of the stream or until the client
/// disconnects.
async fn forward(stream: impl AsyncRead + Unpin, sender: mpsc::Sender<Bytes>, kind: Stream) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        let message = match read_line(&mut reader, &mut line).await {
            Ok(Line::End) | Err(_) => return,
            Ok(Line::TooLong) => log_record(&format!(
                "nanoflash-server: a line of the command was longer than {MAXIMUM_LINE} bytes and was dropped"
            )),
            Ok(Line::Complete) => match kind {
                Stream::Output => {
                    if line.last() != Some(&b'\n') {
                        line.push(b'\n');
                    }
                    Bytes::copy_from_slice(&line)
                }
                Stream::Error => {
                    let text = String::from_utf8_lossy(&line);
                    log_record(text.trim_end_matches(['\n', '\r']))
                }
            },
        };
        if sender.send(message).await.is_err() {
            return;
        }
    }
}

enum Line {
    /// `line` holds a line, with its line end unless the stream ended without one.
    Complete,
    /// The line was longer than [`MAXIMUM_LINE`] and was skipped.
    TooLong,
    /// The stream ended.
    End,
}

/// Read one line into `line`, at most [`MAXIMUM_LINE`] bytes.
async fn read_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    line: &mut Vec<u8>,
) -> std::io::Result<Line> {
    let mut too_long = false;
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            return Ok(if too_long {
                Line::TooLong
            } else if line.is_empty() {
                Line::End
            } else {
                Line::Complete
            });
        }
        let (part, complete) = match buffer.iter().position(|&byte| byte == b'\n') {
            Some(end) => (buffer.get(..=end).unwrap_or(buffer), true),
            None => (buffer, false),
        };
        let used = part.len();
        if !too_long {
            if line.len().saturating_add(used) > MAXIMUM_LINE {
                too_long = true;
                line.clear();
            } else {
                line.extend_from_slice(part);
            }
        }
        reader.consume(used);
        if complete {
            return Ok(if too_long {
                Line::TooLong
            } else {
                Line::Complete
            });
        }
    }
}

/// Run the recovery command `recover` of a target, for at most `limit`, and log the result.
pub async fn recover(recover: &[String], limit: Duration, description: &str) {
    let Some((program, arguments)) = recover.split_first() else {
        return;
    };
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("{description}: cannot start the recovery command {program}: {error}");
            return;
        }
    };
    let group = child.id();
    let mut output = Vec::new();
    let collect = collect_output(&mut child);
    let status = tokio::select! {
        status = child.wait() => status.map(Some),
        () = tokio::time::sleep(limit) => stop(&mut child, group).await.map(|_| None),
    };
    stop_group(group);
    if let Ok(Ok(text)) = tokio::time::timeout(DRAIN_TIME, collect).await {
        output = text;
    }
    let output = String::from_utf8_lossy(&output);
    let output = output.trim();
    let suffix = if output.is_empty() {
        String::new()
    } else {
        format!(": {output}")
    };
    match status {
        Ok(Some(status)) if status.success() => {
            eprintln!("{description}: the recovery command succeeded{suffix}");
        }
        Ok(Some(status)) => eprintln!(
            "{description}: the recovery command failed with exit code {}{suffix}",
            exit_code(status)
        ),
        Ok(None) => eprintln!(
            "{description}: the recovery command did not end within {}, the server stopped it{suffix}",
            configuration::format_duration(limit)
        ),
        Err(error) => eprintln!("{description}: cannot wait for the recovery command: {error}"),
    }
}

/// Read the standard output and error of `child`, at most [`MAXIMUM_LINE`] bytes in total.
fn collect_output(child: &mut Child) -> JoinHandle<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    tokio::spawn(async move {
        let mut output = Vec::new();
        let limit = u64::try_from(MAXIMUM_LINE).unwrap_or(u64::MAX);
        if let Some(stdout) = stdout {
            let _ = stdout.take(limit).read_to_end(&mut output).await;
        }
        if let Some(stderr) = stderr {
            let _ = stderr.take(limit).read_to_end(&mut output).await;
        }
        output
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeouts_round_up_to_seconds() {
        assert_eq!(format_timeout(Duration::from_secs(30)), "30s");
        assert_eq!(format_timeout(Duration::from_millis(1500)), "2s");
        assert_eq!(format_timeout(Duration::from_millis(1)), "1s");
    }

    #[test]
    fn records() {
        let outcome = Outcome {
            exit_code: 3,
            timed_out_by_server: false,
            client_disconnected: false,
        };
        assert_eq!(
            result_record(&outcome),
            "{\"record\":\"server-result\",\"exit-code\":3,\"timed-out-by-server\":false}\n"
        );
        assert_eq!(
            log_record("a \"quoted\" text"),
            "{\"record\":\"server-log\",\"text\":\"a \\\"quoted\\\" text\"}\n"
        );
    }

    #[test]
    fn arguments() {
        let invocation = Invocation {
            command: "nanoflash".into(),
            image: "/state/job/image.elf".into(),
            manifest: "/boards/board.toml".into(),
            board: Some("nano33ble".into()),
            port: "/dev/ttyACM0".into(),
            until: Some("-READY".into()),
            fail_on: vec!["PANIC".into(), "ERROR".into()],
            timeout: Duration::from_secs(30),
        };
        let arguments: Vec<String> = invocation
            .arguments()
            .into_iter()
            .map(|argument| argument.into_string().unwrap())
            .collect();
        assert_eq!(
            arguments,
            [
                "run",
                "/state/job/image.elf",
                "--board",
                "/boards/board.toml",
                "--board-identifier",
                "nano33ble",
                "--port",
                "/dev/ttyACM0",
                "--json",
                "--until=-READY",
                "--fail-on=PANIC",
                "--fail-on=ERROR",
                "--timeout",
                "30s",
            ]
        );
    }

    #[tokio::test]
    async fn long_lines_are_dropped() {
        let mut text = vec![b'a'; MAXIMUM_LINE + 10];
        text.extend_from_slice(b"\nshort\nend");
        let mut reader = BufReader::new(&text[..]);
        let mut line = Vec::new();
        assert!(matches!(
            read_line(&mut reader, &mut line).await.unwrap(),
            Line::TooLong
        ));
        line.clear();
        assert!(matches!(
            read_line(&mut reader, &mut line).await.unwrap(),
            Line::Complete
        ));
        assert_eq!(line, b"short\n");
        line.clear();
        assert!(matches!(
            read_line(&mut reader, &mut line).await.unwrap(),
            Line::Complete
        ));
        assert_eq!(line, b"end");
        line.clear();
        assert!(matches!(
            read_line(&mut reader, &mut line).await.unwrap(),
            Line::End
        ));
    }
}
