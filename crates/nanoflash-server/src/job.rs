//! One job: run `nanoflash run` on a board and send its output to the client, line by line.
//!
//! The command runs in its own process group, without a shell, with standard input closed. The
//! server stops the whole group when the deadline passes, when the client disconnects or stops
//! reading, and when the server stops. Each line of standard output goes to the client as it is;
//! each line of standard error goes as a `server-log` record. The last line is always the
//! `server-result` record, when the client still reads.
//!
//! Every wait of a job is bounded, so that a job always ends and gives the board back, whatever
//! the client does.

use crate::configuration;
use bytes::Bytes;
use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// The longest line of output the server passes on, as the monitor of `nanoflash` reads it. A
/// longer line is dropped, and a `server-log` record tells the client.
const MAXIMUM_LINE: usize = 64 * 1024;

/// The most output of the recovery command that the log shows, for each stream.
const MAXIMUM_RECOVERY_OUTPUT: u64 = 64 * 1024;

/// How long the server waits for a new line once the command has ended, when the output stays
/// open.
const DRAIN_TIME: Duration = Duration::from_secs(2);

/// The longest time the server reads the output once the command has ended, when the client
/// timeout is shorter.
const DRAIN_LIMIT: Duration = Duration::from_secs(10);

/// How long the server waits for a command after `SIGKILL`.
const KILL_TIME: Duration = Duration::from_secs(5);

/// The longest time the server waits to send the last records of a run.
const LAST_RECORDS_TIME: Duration = Duration::from_secs(10);

/// The longest time the server waits to send the last records of a run when the server stops.
const SHUTDOWN_RECORDS_TIME: Duration = Duration::from_secs(5);

/// The longest time a job takes after the server starts to stop: the wait for the command after
/// `SIGKILL`, the rest of its output, and the last records.
pub const SHUTDOWN_JOB_TIME: Duration = KILL_TIME
    .saturating_add(DRAIN_TIME)
    .saturating_add(SHUTDOWN_RECORDS_TIME);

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
            // The temporary files of nanoflash stay in the job directory, which the server
            // deletes after the run.
            .env("TMPDIR", directory)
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

/// Why the server stopped a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The deadline of the run passed.
    Deadline,
    /// The client disconnected.
    Disconnected,
    /// The client did not read the output for the client timeout.
    Stalled,
    /// The server stops.
    Shutdown,
}

/// How a job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The exit code of the command; `128 + signal` when a signal stopped it, 255 when the
    /// server could not get it.
    pub exit_code: i32,
    /// Why the server stopped the command, when it did.
    pub stop: Option<Stop>,
    /// The client did not read the output for the client timeout after the command ended. This
    /// alone does not recover the board, but it does not prevent a recovery either: see
    /// [`Outcome::needs_recovery`].
    pub stalled_after_end: bool,
}

impl Outcome {
    /// Whether the client did not read the output for the client timeout, during the run or
    /// after it. The response cannot end then: the server closes the connection.
    pub fn client_stalled(&self) -> bool {
        self.stop == Some(Stop::Stalled) || self.stalled_after_end
    }

    /// Whether the server stopped the command at its deadline.
    pub fn timed_out_by_server(&self) -> bool {
        self.stop == Some(Stop::Deadline)
    }

    /// Whether the board may need its recovery command: the server stopped the command during
    /// the run, or the command reported a device error. A stop of the server does not recover:
    /// the server ends. A client that stops reading after the command ended does not change
    /// the result: the board is recovered after a device error (exit code 2) or the deadline,
    /// and not after a command that ended without a device error.
    pub fn needs_recovery(&self) -> bool {
        match self.stop {
            Some(Stop::Deadline | Stop::Disconnected | Stop::Stalled) => true,
            Some(Stop::Shutdown) => false,
            None => self.exit_code == DEVICE_ERROR,
        }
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
        timed_out_by_server: outcome.timed_out_by_server(),
    })
}

fn json_line(record: &impl Serialize) -> Bytes {
    // Serializing these records cannot fail: they hold strings and integers only.
    let mut line = serde_json::to_vec(record).unwrap_or_default();
    line.push(b'\n');
    Bytes::from(line)
}

/// What a job watches besides its command.
pub struct Watch {
    /// The lines for the response.
    pub sender: mpsc::Sender<Bytes>,
    /// The deadline of the run.
    pub deadline: Instant,
    /// How long the client can stay without reading the output.
    pub client_timeout: Duration,
    /// Becomes `true` when the server stops.
    pub shutdown: watch::Receiver<bool>,
}

/// Wait until `shutdown` becomes `true`. Wait forever when its sender is gone.
pub async fn stopping(shutdown: &mut watch::Receiver<bool>) {
    raised(shutdown).await;
}

/// Wait until `flag` becomes `true`. Wait forever when its sender is gone.
async fn raised(flag: &mut watch::Receiver<bool>) {
    if flag.wait_for(|raised| *raised).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Watch `child` until it ends, the deadline passes, the client disconnects or stops reading,
/// or the server stops. Send its output to the client as it comes, then the `server-result`
/// record.
pub async fn supervise(mut child: Child, mut watch: Watch, description: &str) -> Outcome {
    // The identifier is gone once the command has ended: keep it for its process group.
    let group = child.id();
    // Becomes `true` when the client does not take a line within the client timeout.
    let (stalled_sender, mut stalled) = watch::channel(false);
    let stalled_sender = Arc::new(stalled_sender);
    let mut readers = Vec::with_capacity(2);
    if let Some(stdout) = child.stdout.take() {
        readers.push(Reader::start(
            stdout,
            Stream::Output,
            &watch,
            &stalled_sender,
        ));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(Reader::start(
            stderr,
            Stream::Error,
            &watch,
            &stalled_sender,
        ));
    }

    let stop = tokio::select! {
        status = child.wait() => {
            let status = status.map_err(|error| {
                eprintln!("{description}: cannot wait for the command: {error}");
            });
            Ok(status)
        }
        () = tokio::time::sleep_until(watch.deadline) => Err(Stop::Deadline),
        () = watch.sender.closed() => Err(Stop::Disconnected),
        () = raised(&mut stalled) => Err(Stop::Stalled),
        () = stopping(&mut watch.shutdown) => Err(Stop::Shutdown),
    };
    let (status, stop) = match stop {
        Ok(status) => (status, None),
        Err(stop) => (kill(&mut child, group, description).await, Some(stop)),
    };
    // Processes that the command started may still hold the output open. The group identifier
    // is the one of the command, which is collected now: if no process of the group is left,
    // the system can give the identifier to a new group, which then gets the signal. The server
    // accepts this risk: the window is short, and only a process that starts a new group with
    // this exact identifier at this moment is hit.
    stop_group(group);

    let client_gone = matches!(stop, Some(Stop::Disconnected | Stop::Stalled));
    let mut dropped = false;
    let mut stalled_after_end = false;
    if client_gone {
        // Nobody reads the rest of the output.
        for reader in readers {
            reader.stop().await;
        }
    } else {
        // When the server stops, the drain lasts at most DRAIN_TIME.
        let start = Instant::now();
        let mut end = start + watch.client_timeout.max(DRAIN_LIMIT);
        let mut shutdown = watch.shutdown.clone();
        for reader in readers {
            if stalled_after_end {
                reader.stop().await;
                continue;
            }
            match reader
                .drain(start, &mut end, &mut stalled, &mut shutdown)
                .await
            {
                Drained::Ended => {}
                Drained::Dropped => dropped = true,
                Drained::Stalled => stalled_after_end = true,
            }
        }
    }

    let outcome = Outcome {
        exit_code: status.map_or(255, exit_code),
        stop,
        stalled_after_end,
    };
    let note = match stop {
        Some(Stop::Deadline) => {
            Some("nanoflash-server: the deadline of the run passed, the server stopped the command")
        }
        Some(Stop::Shutdown) => Some("nanoflash-server: the server stops, it stopped the command"),
        _ => None,
    };
    if !client_gone && !stalled_after_end {
        let mut records = Vec::with_capacity(3);
        if dropped {
            records.push(log_record(
                "nanoflash-server: the output stayed open after the command ended, the server stopped reading it",
            ));
        }
        if let Some(note) = note {
            records.push(log_record(note));
        }
        records.push(result_record(&outcome));
        // The last records together cost at most one wait.
        let limit = if *watch.shutdown.borrow() {
            SHUTDOWN_RECORDS_TIME
        } else {
            watch.client_timeout.min(LAST_RECORDS_TIME)
        };
        let records_end = Instant::now() + limit;
        for record in records {
            let sent = tokio::time::timeout_at(records_end, watch.sender.send(record)).await;
            if !matches!(sent, Ok(Ok(()))) {
                break;
            }
        }
    }
    outcome
}

/// The task that passes the lines of one output stream of the command to the client.
struct Reader {
    task: JoinHandle<()>,
    activity: Arc<Activity>,
}

/// How [`Reader::drain`] ended.
enum Drained {
    /// The output ended, or the client disconnected.
    Ended,
    /// The output stayed open, and the server stopped reading it.
    Dropped,
    /// The client did not take a line within the client timeout.
    Stalled,
}

/// The value of [`Activity::idle_since`] while the task sends a line to the client.
const SENDING: u64 = u64::MAX;

/// What the task of a [`Reader`] tells about its work.
struct Activity {
    /// The start of the task.
    start: Instant,
    /// When the task last started to wait for the command, in milliseconds after `start`:
    /// when the last line arrived, or when its send to the client ended, if this was later.
    /// [`SENDING`] while the task waits for the client.
    idle_since: AtomicU64,
    /// Told when a send to the client ends.
    sent: Notify,
}

impl Activity {
    fn new() -> Activity {
        Activity {
            start: Instant::now(),
            idle_since: AtomicU64::new(0),
            sent: Notify::new(),
        }
    }

    /// The task waits for the client.
    fn sending(&self) {
        self.idle_since.store(SENDING, Ordering::Release);
    }

    /// The task waits for the command again.
    fn idle(&self) {
        let elapsed = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(SENDING - 1);
        self.idle_since
            .store(elapsed.min(SENDING - 1), Ordering::Release);
        self.sent.notify_one();
    }

    /// When the task started to wait for the command, or `None` while it waits for the client.
    fn idle_since(&self) -> Option<Instant> {
        match self.idle_since.load(Ordering::Acquire) {
            SENDING => None,
            milliseconds => Some(
                self.start
                    .checked_add(Duration::from_millis(milliseconds))
                    .unwrap_or(self.start),
            ),
        }
    }
}

impl Reader {
    fn start(
        stream: impl AsyncRead + Unpin + Send + 'static,
        kind: Stream,
        watch: &Watch,
        stalled: &Arc<watch::Sender<bool>>,
    ) -> Reader {
        let activity = Arc::new(Activity::new());
        let task = tokio::spawn(forward(
            stream,
            kind,
            Forward {
                sender: watch.sender.clone(),
                client_timeout: watch.client_timeout,
                stalled: Arc::clone(stalled),
                activity: Arc::clone(&activity),
            },
        ));
        Reader { task, activity }
    }

    /// Wait until the task has passed on the rest of the output, at most until `end`. Stop it
    /// [`DRAIN_TIME`] after its last line, or after `start` (the end of the command) if this is
    /// later, while the task does not wait for the client: a send to the client ends within the
    /// client timeout. Stop it at once when the client stops reading (`stalled`). When the
    /// server stops (`shutdown`), move `end` to at most [`DRAIN_TIME`] after the stop.
    async fn drain(
        mut self,
        start: Instant,
        end: &mut Instant,
        stalled: &mut watch::Receiver<bool>,
        shutdown: &mut watch::Receiver<bool>,
    ) -> Drained {
        enum Event {
            Stalled,
            Ended,
            Shutdown,
            Progress,
        }
        let quiet_end = |since: Instant| since.max(start) + DRAIN_TIME;
        let mut shortened = false;
        loop {
            let until = match self.activity.idle_since() {
                Some(since) => (*end).min(quiet_end(since)),
                None => *end,
            };
            let event = tokio::select! {
                biased;
                () = raised(stalled) => Event::Stalled,
                _ = &mut self.task => Event::Ended,
                () = raised(shutdown), if !shortened => Event::Shutdown,
                () = self.activity.sent.notified() => Event::Progress,
                () = tokio::time::sleep_until(until) => Event::Progress,
            };
            match event {
                Event::Stalled => {
                    self.stop().await;
                    return Drained::Stalled;
                }
                Event::Ended => return Drained::Ended,
                Event::Shutdown => {
                    shortened = true;
                    *end = (*end).min(Instant::now() + DRAIN_TIME);
                }
                Event::Progress => {}
            }
            let now = Instant::now();
            let quiet = self
                .activity
                .idle_since()
                .is_some_and(|since| now >= quiet_end(since));
            if now >= *end || quiet {
                self.stop().await;
                return Drained::Dropped;
            }
        }
    }

    /// Stop the task, and wait until it has ended: no line of it follows.
    async fn stop(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

/// Wait for `child` after `SIGKILL` to it and to its process group `group`, for at most
/// [`KILL_TIME`].
async fn kill(child: &mut Child, group: Option<u32>, description: &str) -> Result<ExitStatus, ()> {
    stop_group(group);
    let _ = child.start_kill();
    match tokio::time::timeout(KILL_TIME, child.wait()).await {
        Ok(Ok(status)) => Ok(status),
        Ok(Err(error)) => {
            eprintln!("{description}: cannot wait for the stopped command: {error}");
            Err(())
        }
        Err(_) => {
            eprintln!(
                "{description}: the command did not end within {} after SIGKILL",
                configuration::format_duration(KILL_TIME)
            );
            Err(())
        }
    }
}

/// Send `SIGKILL` to the process group `group`, which the server created for a command. Its
/// identifier is the one of the command. A process that leaves the group (`setsid`) does not
/// get it: the service manager stops it with the server.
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

/// What [`forward`] needs.
struct Forward {
    sender: mpsc::Sender<Bytes>,
    client_timeout: Duration,
    /// Set when the client does not take a line within the client timeout.
    stalled: Arc<watch::Sender<bool>>,
    activity: Arc<Activity>,
}

/// Send each line of `stream` to the client, until the end of the stream, until the client
/// disconnects, or until the client does not take a line within the client timeout.
async fn forward(stream: impl AsyncRead + Unpin, kind: Stream, forward: Forward) {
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
        forward.activity.sending();
        match tokio::time::timeout(forward.client_timeout, forward.sender.send(message)).await {
            Ok(Ok(())) => forward.activity.idle(),
            // The client disconnected.
            Ok(Err(_)) => return,
            Err(_) => {
                forward.stalled.send_replace(true);
                return;
            }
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
    let mut collect = collect_output(&mut child);
    let status = tokio::select! {
        status = child.wait() => status.map_err(|error| {
            eprintln!("{description}: cannot wait for the recovery command: {error}");
        }).map(Some),
        () = tokio::time::sleep(limit) => kill(&mut child, group, description).await.map(|_| None),
    };
    stop_group(group);
    let output = match tokio::time::timeout(DRAIN_TIME, &mut collect).await {
        Ok(Ok(output)) => output,
        Ok(Err(_)) => Vec::new(),
        Err(_) => {
            collect.abort();
            Vec::new()
        }
    };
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
        Err(()) => {}
    }
}

/// Read the standard output and the standard error of `child` at the same time, at most
/// [`MAXIMUM_RECOVERY_OUTPUT`] bytes of each.
fn collect_output(child: &mut Child) -> JoinHandle<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    async fn read(stream: Option<impl AsyncRead + Unpin>) -> Vec<u8> {
        let mut output = Vec::new();
        if let Some(stream) = stream {
            let _ = stream
                .take(MAXIMUM_RECOVERY_OUTPUT)
                .read_to_end(&mut output)
                .await;
        }
        output
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    tokio::spawn(async move {
        let (mut stdout, stderr) = tokio::join!(read(stdout), read(stderr));
        if !stdout.is_empty() && !stderr.is_empty() {
            stdout.push(b'\n');
        }
        stdout.extend_from_slice(&stderr);
        stdout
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
            stop: None,
            stalled_after_end: false,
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
    fn recovery() {
        let outcome = |exit_code, stop| Outcome {
            exit_code,
            stop,
            stalled_after_end: false,
        };
        assert!(outcome(2, None).needs_recovery());
        assert!(!outcome(0, None).needs_recovery());
        assert!(!outcome(4, None).needs_recovery());
        for stop in [Stop::Deadline, Stop::Disconnected, Stop::Stalled] {
            assert!(outcome(137, Some(stop)).needs_recovery());
        }
        assert!(!outcome(137, Some(Stop::Shutdown)).needs_recovery());
        assert!(outcome(137, Some(Stop::Deadline)).timed_out_by_server());
        assert!(!outcome(137, Some(Stop::Stalled)).timed_out_by_server());
        // The command ended on its own: the board needs no recovery, the connection closes.
        let after_end = Outcome {
            exit_code: 0,
            stop: None,
            stalled_after_end: true,
        };
        assert!(!after_end.needs_recovery());
        assert!(after_end.client_stalled());
        assert!(outcome(137, Some(Stop::Stalled)).client_stalled());
        assert!(!outcome(0, None).client_stalled());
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
