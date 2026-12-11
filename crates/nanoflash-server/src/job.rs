//! One job: run `nanoflash run` on a board and write its output to the run.
//!
//! The command runs in its own process group, without a shell, with a pipe as standard input
//! (the input of the run, [`Run::write_input`]). The server stops the whole group when the
//! deadline passes, when the run is stopped, and when the server stops. Each line of standard
//! output goes to the output of the run as it is, except the empty ones; each line of standard
//! error goes as a `server-log` record. The last line is always the `server-result` record,
//! which tells the exit code and the stop of the run.
//!
//! The job writes to a file and never waits for a reader. Every wait of a job is bounded, so
//! that a job always ends and gives the board back.

use crate::configuration;
use crate::run::{Append, Outcome, Run, Stop};
use crate::server;
use bytes::Bytes;
use serde::Serialize;
use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, watch};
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

/// The longest time a job takes after the server starts to stop: the wait for the command after
/// `SIGKILL`, and the rest of its output.
pub const SHUTDOWN_JOB_TIME: Duration = KILL_TIME.saturating_add(DRAIN_TIME);

/// The directory for the temporary files of the command, in the directory of the run. The server
/// deletes it when the command ends.
const SCRATCH: &str = "tmp";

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
    /// `--raw`.
    pub raw: bool,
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
        if self.raw {
            arguments.push("--raw".into());
        }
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

    /// Start the command, in `directory`. Its temporary files go to `scratch`.
    pub fn spawn(&self, directory: &Path, scratch: &Path) -> std::io::Result<Child> {
        let mut command = Command::new(&self.command);
        command
            .args(self.arguments())
            .current_dir(directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // The temporary files of nanoflash stay in a directory that the server deletes after
            // the run.
            .env("TMPDIR", scratch)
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

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct ResultRecord {
    record: &'static str,
    exit_code: Option<i32>,
    timed_out_by_server: bool,
    stopped_by: Option<Stop>,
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
        stopped_by: outcome.stop,
    })
}

fn json_line(record: &impl Serialize) -> Bytes {
    // Serializing these records cannot fail: they hold strings and integers only.
    let mut line = serde_json::to_vec(record).unwrap_or_default();
    line.push(b'\n');
    Bytes::from(line)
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

/// Wait until a stop is requested for the run, and return it. Wait forever when the run is
/// gone.
async fn requested(stops: &mut watch::Receiver<Option<Stop>>) -> Stop {
    if let Ok(stop) = stops.wait_for(|stop| stop.is_some()).await
        && let Some(stop) = *stop
    {
        return stop;
    }
    std::future::pending::<Stop>().await
}

/// What the job learns while it writes the output of the run.
#[derive(Default)]
struct Sink {
    /// The first failure to write the output went to the log. A later one adds nothing.
    reported: AtomicBool,
    /// A line was dropped, because the output reached its maximum.
    over_limit: AtomicBool,
    /// A line was lost, because the server could not write it.
    storage_failed: AtomicBool,
    /// Wakes the wait for the end of the output when the output reaches its maximum or cannot be
    /// written: the output grows no more.
    reached: Notify,
}

impl Sink {
    /// The output reached its maximum: stop the command. The first call acts; a later one finds
    /// the work done.
    fn limit_reached(&self, run: &Run) {
        if !self.over_limit.swap(true, Ordering::Relaxed) {
            let _ = run.request_stop(Stop::OutputLimit);
            self.reached.notify_one();
        }
    }

    /// A write to the output failed: stop the command. The first failure goes to the log.
    fn write_failed(&self, run: &Run, error: &std::io::Error, description: &str) {
        self.report(error, description);
        if !self.storage_failed.swap(true, Ordering::Relaxed) {
            let _ = run.request_stop(Stop::StorageFailure);
            self.reached.notify_one();
        }
    }

    /// Tell the log that the output cannot be written, once.
    fn report(&self, error: &std::io::Error, description: &str) {
        if !self.reported.swap(true, Ordering::Relaxed) {
            eprintln!("{description}: cannot write the output: {error}");
        }
    }

    /// The stop that the writes to the output caused, when they did.
    fn stop(&self) -> Option<Stop> {
        if self.over_limit.load(Ordering::Relaxed) {
            Some(Stop::OutputLimit)
        } else if self.storage_failed.load(Ordering::Relaxed) {
            Some(Stop::StorageFailure)
        } else {
            None
        }
    }
}

/// Run `invocation` for `run`, until its command ends, the deadline passes, a stop is requested
/// for the run, or the server stops. Write the output of the command to the run as it comes,
/// then the `server-result` record. Delete the image, and finish the run.
pub async fn execute(
    run: &Run,
    invocation: Invocation,
    deadline: Instant,
    client_timeout: Duration,
    mut shutdown: watch::Receiver<bool>,
    description: &str,
) -> Outcome {
    let sink = Sink::default();
    let scratch = run.directory.join(SCRATCH);
    let spawned = match tokio::fs::create_dir(&scratch).await {
        Ok(()) => invocation.spawn(&run.directory, &scratch),
        Err(error) => Err(error),
    };
    let (outcome, dropped) = match spawned {
        Ok(child) => {
            watch_command(
                run,
                child,
                deadline,
                client_timeout,
                &mut shutdown,
                description,
                &sink,
            )
            .await
        }
        Err(error) => {
            eprintln!(
                "{description}: cannot start {}: {error}",
                invocation.command.display()
            );
            store_last(
                run,
                &log_record(&format!(
                    "nanoflash-server: cannot start nanoflash: {error}"
                )),
                description,
                &sink,
            );
            // The command never ran: no stop applies to it, and the board was not touched, so
            // the outcome asks for no recovery. A stop that the run accepted before is dropped.
            let _ = run.command_ended();
            let outcome = Outcome {
                exit_code: Some(255),
                stop: None,
            };
            (outcome, false)
        }
    };

    // A command that never started has no pipe: the run must not wait for one.
    run.close_input();
    let note = match outcome.stop {
        Some(Stop::Deadline) => Some(
            "nanoflash-server: the deadline of the run passed, the server stopped the command"
                .to_string(),
        ),
        Some(Stop::Shutdown) => {
            Some("nanoflash-server: the server stops, it stopped the command".to_string())
        }
        Some(Stop::StorageFailure) => Some(
            "nanoflash-server: the server could not write the output of the run, it stopped the command"
                .to_string(),
        ),
        Some(Stop::OutputLimit) => Some(format!(
            "nanoflash-server: the output of the run reached maximum-output-size ({}), the server stopped the command",
            nanoflash::quantity::format(run.maximum_output_size())
        )),
        Some(Stop::Cancel) => Some(
            "nanoflash-server: the run was cancelled, the server stopped the command".to_string(),
        ),
        // A run that waited for the board too long never started its command.
        Some(Stop::QueueWait) | None => None,
    };
    // The last records are not limited: the output of the run always ends with its result.
    if dropped {
        store_last(
            run,
            &log_record(
                "nanoflash-server: the output stayed open after the command ended, the server stopped reading it",
            ),
            description,
            &sink,
        );
    }
    if let Some(note) = note {
        store_last(run, &log_record(&note), description, &sink);
    }
    store_last(run, &result_record(&outcome), description, &sink);

    let stop = match outcome.stop {
        None => "",
        Some(Stop::Deadline) => ", stopped at the deadline",
        Some(Stop::Cancel) => ", stopped by a cancel",
        Some(Stop::QueueWait) => ", stopped because the run waited for the board too long",
        Some(Stop::OutputLimit) => ", stopped at the output limit",
        Some(Stop::StorageFailure) => ", stopped because the output cannot be written",
        Some(Stop::Shutdown) => ", stopped because the server stops",
    };
    match outcome.exit_code {
        Some(code) => eprintln!("{description}: run ended with exit code {code}{stop}"),
        None => eprintln!("{description}: run ended without an exit code{stop}"),
    }
    // The run is finished only after this: a reader that sees the end of the output finds the
    // directory of the run clean.
    if let Err(error) = tokio::fs::remove_dir_all(&scratch).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!(
            "{description}: cannot delete {}: {error}",
            scratch.display()
        );
    }
    if let Err(error) = tokio::fs::remove_file(&run.image).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("{description}: cannot delete the image: {error}");
    }
    run.finish(outcome);
    outcome
}

/// Add `record` to the output of the run. A record that cannot be written is dropped, and the
/// first one goes to the log, and the command is stopped. A record that the maximum of the output
/// refuses is dropped, and the command is stopped.
fn store(run: &Run, record: &[u8], description: &str, sink: &Sink) {
    match run.append(record) {
        Append::Written => {}
        Append::OverLimit => sink.limit_reached(run),
        Append::Failed(error) => sink.write_failed(run, &error, description),
    }
}

/// Add one of the last records of the server to the output of the run. The maximum of the output
/// does not limit it.
fn store_last(run: &Run, record: &[u8], description: &str, sink: &Sink) {
    if let Append::Failed(error) = run.append_last(record) {
        sink.report(&error, description);
    }
}

/// What ended the wait for the command.
enum Ended {
    /// The command ended on its own.
    Exited(std::io::Result<ExitStatus>),
    /// The server must stop the command.
    Stop(Stop),
}

/// Watch `child` until it ends, the deadline passes, a stop is requested for the run, or the
/// server stops, and write its output to the run. Return how it ended, and whether the output
/// stayed open after the command ended, so that the server stopped reading it.
async fn watch_command(
    run: &Run,
    mut child: Child,
    deadline: Instant,
    client_timeout: Duration,
    shutdown: &mut watch::Receiver<bool>,
    description: &str,
    sink: &Sink,
) -> (Outcome, bool) {
    // The identifier is gone once the command has ended: keep it for its process group.
    let group = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    if let Some(stdin) = child.stdin.take() {
        run.set_input(stdin);
    }
    // The lines of both streams, in this task: dropping the future closes both streams.
    let pipes = async {
        tokio::join!(
            forward(run, stdout, Stream::Output, description, sink),
            forward(run, stderr, Stream::Error, description, sink),
        );
    };
    let mut pipes = std::pin::pin!(pipes);
    // The future ends once both streams are closed, which can happen before the command ends.
    let mut pipes_open = true;
    let mut stops = run.stop_requested();
    let ended = loop {
        tokio::select! {
            status = child.wait() => break Ended::Exited(status),
            () = tokio::time::sleep_until(deadline) => break Ended::Stop(Stop::Deadline),
            stop = requested(&mut stops) => break Ended::Stop(stop),
            () = stopping(shutdown) => break Ended::Stop(Stop::Shutdown),
            () = &mut pipes, if pipes_open => pipes_open = false,
        }
    };
    // No byte reaches a command that ended.
    run.close_input();
    // The stop that wins is the first one that the run accepted: a stop that comes later
    // changes nothing. A command that ended by itself is not stopped, whatever the run accepted
    // in the same moment: its exit code and the stop in the outcome must tell the same.
    let (status, stop) = match ended {
        Ended::Exited(status) => {
            let status = status.map_err(|error| {
                eprintln!("{description}: cannot wait for the command: {error}");
            });
            let _ = run.command_ended();
            (status, None)
        }
        Ended::Stop(requested) => {
            let _ = run.request_stop(requested);
            let stop = run.command_ended();
            let status = kill(&mut child, group, description).await;
            let stop = if exited_by_itself(&status) {
                None
            } else {
                stop
            };
            (status, stop)
        }
    };
    // Processes that the command started may still hold the output open. The group identifier
    // is the one of the command, which is collected now: if no process of the group is left,
    // the system can give the identifier to a new group, which then gets the signal. The server
    // accepts this risk: the window is short, and only a process that starts a new group with
    // this exact identifier at this moment is hit.
    stop_group(group);

    let dropped = pipes_open && !drain(run, pipes, client_timeout, shutdown, sink).await;
    // A command that ended by itself can leave a process that floods the output. The output
    // limit stops the reading, and the outcome tells it, unless another stop came first. A
    // failed write tells it the same way.
    let stop = stop.or_else(|| sink.stop());
    let outcome = Outcome {
        exit_code: Some(status.map_or(255, exit_code)),
        stop,
    };
    (outcome, dropped)
}

/// Wait until `pipes` has passed on the rest of the output. Stop it [`DRAIN_TIME`] after the end
/// of the command or after its last line, whichever is later, and at the latest at the end of
/// the longer of the client timeout and [`DRAIN_LIMIT`]. When the server stops, move this end
/// to at most [`DRAIN_TIME`] after the stop. When the output reaches its maximum or cannot be
/// written, stop at once. Return `false` when it stopped the output because it stayed open: the
/// output limit and the failed write have their own notes.
async fn drain(
    run: &Run,
    mut pipes: Pin<&mut impl Future<Output = ()>>,
    client_timeout: Duration,
    shutdown: &mut watch::Receiver<bool>,
    sink: &Sink,
) -> bool {
    // The silence is the time without a change of the progress of the output.
    let mut progress = run.progress();
    progress.borrow_and_update();
    let start = Instant::now();
    let after = |instant: Instant, duration: Duration| {
        instant
            .checked_add(duration)
            .unwrap_or_else(server::far_future)
    };
    let mut end = after(start, client_timeout.max(DRAIN_LIMIT));
    let mut quiet_end = after(start, DRAIN_TIME);
    let mut shortened = false;
    loop {
        tokio::select! {
            biased;
            () = &mut pipes => return true,
            () = sink.reached.notified() => return true,
            () = raised(shutdown), if !shortened => {
                shortened = true;
                end = end.min(after(Instant::now(), DRAIN_TIME));
            }
            changed = progress.changed() => {
                if changed.is_err() {
                    return false;
                }
                quiet_end = after(Instant::now(), DRAIN_TIME);
            }
            () = tokio::time::sleep_until(end.min(quiet_end)) => return false,
        }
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

/// Whether the command ended with an exit code of its own, and no signal stopped it: the stop
/// came after its end, and `SIGKILL` found nothing to kill. Other systems have no signals, so
/// there the answer is always `false`.
#[cfg(unix)]
fn exited_by_itself(status: &Result<ExitStatus, ()>) -> bool {
    matches!(status, Ok(status) if status.code().is_some())
}

#[cfg(not(unix))]
fn exited_by_itself(_status: &Result<ExitStatus, ()>) -> bool {
    false
}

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

/// Add each line of `stream` to the output of the run, until the end of the stream. A line of
/// standard error becomes a `server-log` record. An empty line of standard output is not a
/// record: an empty line of the response means that the server is alive.
async fn forward<R: AsyncRead + Unpin>(
    run: &Run,
    stream: Option<R>,
    kind: Stream,
    description: &str,
    sink: &Sink,
) {
    let Some(stream) = stream else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        match read_line(&mut reader, &mut line).await {
            Ok(Line::End) | Err(_) => return,
            Ok(Line::TooLong) => store(
                run,
                &log_record(&format!(
                    "nanoflash-server: a line of the command was longer than {MAXIMUM_LINE} bytes and was dropped"
                )),
                description,
                sink,
            ),
            Ok(Line::Complete) => match kind {
                Stream::Output => {
                    if line.last() != Some(&b'\n') {
                        line.push(b'\n');
                    }
                    if line.len() > 1 {
                        store(run, &line, description, sink);
                    }
                }
                Stream::Error => {
                    let text = String::from_utf8_lossy(&line);
                    store(
                        run,
                        &log_record(text.trim_end_matches(['\n', '\r'])),
                        description,
                        sink,
                    );
                }
            },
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

/// How the recovery command ended, when the server did not fail to wait for it.
enum Recovery {
    Ended(ExitStatus),
    /// The command passed its time limit, and the server stopped it.
    TimedOut,
    /// The server stops: it stopped the command, and does not wait for the board.
    ServerStopped,
}

/// Run the recovery command `recover` of a target, for at most `limit`, and log the result. The
/// stop of the server (`shutdown`) stops the command at once, with its process group.
pub async fn recover(
    recover: &[String],
    limit: Duration,
    description: &str,
    shutdown: &mut watch::Receiver<bool>,
) {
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
        }).map(Recovery::Ended),
        () = tokio::time::sleep(limit) => {
            kill(&mut child, group, description).await.map(|_| Recovery::TimedOut)
        }
        () = stopping(shutdown) => {
            kill(&mut child, group, description).await.map(|_| Recovery::ServerStopped)
        }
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
        Ok(Recovery::Ended(status)) if status.success() => {
            eprintln!("{description}: the recovery command succeeded{suffix}");
        }
        Ok(Recovery::Ended(status)) => eprintln!(
            "{description}: the recovery command failed with exit code {}{suffix}",
            exit_code(status)
        ),
        Ok(Recovery::TimedOut) => eprintln!(
            "{description}: the recovery command did not end within {}, the server stopped it{suffix}",
            configuration::format_duration(limit)
        ),
        Ok(Recovery::ServerStopped) => {
            eprintln!("{description}: the server stops, it stopped the recovery command{suffix}")
        }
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
    use crate::run::StopRequest;
    use crate::testing;

    #[test]
    fn timeouts_round_up_to_seconds() {
        assert_eq!(format_timeout(Duration::from_secs(30)), "30s");
        assert_eq!(format_timeout(Duration::from_millis(1500)), "2s");
        assert_eq!(format_timeout(Duration::from_millis(1)), "1s");
    }

    #[test]
    fn records() {
        let outcome = Outcome {
            exit_code: Some(3),
            stop: None,
        };
        assert_eq!(
            result_record(&outcome),
            "{\"record\":\"server-result\",\"exit-code\":3,\"timed-out-by-server\":false,\"stopped-by\":null}\n"
        );
        let stopped = |exit_code, stop| Outcome {
            exit_code,
            stop: Some(stop),
        };
        assert_eq!(
            result_record(&stopped(Some(137), Stop::Deadline)),
            "{\"record\":\"server-result\",\"exit-code\":137,\"timed-out-by-server\":true,\"stopped-by\":\"deadline\"}\n"
        );
        // A run that never started has no exit code.
        for (stop, name) in [
            (Stop::Cancel, "cancel"),
            (Stop::QueueWait, "queue-wait"),
            (Stop::OutputLimit, "output-limit"),
            (Stop::StorageFailure, "storage-failure"),
            (Stop::Shutdown, "shutdown"),
        ] {
            assert_eq!(
                result_record(&stopped(None, stop)),
                format!(
                    "{{\"record\":\"server-result\",\"exit-code\":null,\"timed-out-by-server\":false,\"stopped-by\":\"{name}\"}}\n"
                )
            );
        }
        assert_eq!(
            log_record("a \"quoted\" text"),
            "{\"record\":\"server-log\",\"text\":\"a \\\"quoted\\\" text\"}\n"
        );
    }

    fn invocation(raw: bool) -> Invocation {
        Invocation {
            command: "nanoflash".into(),
            image: "/state/run/image.elf".into(),
            manifest: "/boards/board.toml".into(),
            board: Some("nano33ble".into()),
            port: "/dev/ttyACM0".into(),
            until: Some("-READY".into()),
            fail_on: vec!["PANIC".into(), "ERROR".into()],
            timeout: Duration::from_secs(30),
            raw,
        }
    }

    fn texts(invocation: &Invocation) -> Vec<String> {
        invocation
            .arguments()
            .into_iter()
            .map(|argument| argument.into_string().unwrap())
            .collect()
    }

    #[test]
    fn arguments() {
        assert_eq!(
            texts(&invocation(false)),
            [
                "run",
                "/state/run/image.elf",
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

    /// `--raw` comes right after `--json`, and nothing else changes.
    #[test]
    fn arguments_with_raw_mode() {
        let mut expected = texts(&invocation(false));
        let position = expected.iter().position(|text| text == "--json").unwrap();
        expected.insert(position + 1, "--raw".to_string());
        assert_eq!(texts(&invocation(true)), expected);
        assert_eq!(expected[position + 1], "--raw");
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

    /// Run `script` as the image of a run, with the fake command of the integration tests, and
    /// return the output file of the run.
    async fn output_of(script: &str) -> (Vec<String>, Outcome, tempfile::TempDir) {
        let directory = testing::directory();
        let run = testing::run(directory.path(), "run", script);
        let invocation = Invocation {
            command: testing::fake_command(),
            image: run.image.clone(),
            manifest: "board.toml".into(),
            board: None,
            port: "/dev/null".into(),
            until: None,
            fail_on: Vec::new(),
            timeout: Duration::from_secs(5),
            raw: false,
        };
        run.start().unwrap();
        let (_stop, shutdown) = watch::channel(false);
        let deadline = Instant::now() + Duration::from_secs(20);
        let outcome = execute(
            &run,
            invocation,
            deadline,
            Duration::from_secs(5),
            shutdown,
            "test",
        )
        .await;
        let lines = std::fs::read_to_string(run.output_path())
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        (lines, outcome, directory)
    }

    /// A command that prints without end stops at the maximum of the output. The output holds
    /// the lines that fit, then the note and the result, which the maximum does not limit.
    #[tokio::test]
    async fn the_output_limit_stops_the_command() {
        let directory = testing::directory();
        let run =
            testing::run_with_maximum(directory.path(), "run", "yes '{\"line\":\"x\"}'\n", 4096);
        let invocation = Invocation {
            command: testing::fake_command(),
            image: run.image.clone(),
            manifest: "board.toml".into(),
            board: None,
            port: "/dev/null".into(),
            until: None,
            fail_on: Vec::new(),
            timeout: Duration::from_secs(5),
            raw: false,
        };
        run.start().unwrap();
        let (_stop, shutdown) = watch::channel(false);
        let outcome = execute(
            &run,
            invocation,
            Instant::now() + Duration::from_secs(20),
            Duration::from_secs(5),
            shutdown,
            "test",
        )
        .await;
        assert_eq!(
            outcome,
            Outcome {
                exit_code: Some(137),
                stop: Some(Stop::OutputLimit)
            }
        );
        assert!(outcome.needs_recovery());
        let output = std::fs::read_to_string(run.output_path()).unwrap();
        let lines: Vec<&str> = output.lines().collect();
        let note = lines[lines.len() - 2];
        assert_eq!(
            note,
            "{\"record\":\"server-log\",\"text\":\"nanoflash-server: the output of the run reached maximum-output-size (4 KiB), the server stopped the command\"}"
        );
        assert!(lines[lines.len() - 1].contains("\"stopped-by\":\"output-limit\""));
        let last = note.len() + 1 + lines[lines.len() - 1].len() + 1;
        assert!(
            output.len() <= 4096 + last,
            "the output has {} bytes",
            output.len()
        );
        // The lines before the note fit in the maximum.
        assert!(output.len() - last <= 4096);
        assert!(lines.len() > 100, "{} lines", lines.len());
        assert_eq!(run.snapshot().state, crate::run::RunState::Finished);
    }

    /// A command that runs on after the server lost its first line is stopped at once, and the
    /// board is recovered. `/dev/full` fails every write.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_failed_write_stops_the_command_with_storage_failure() {
        let directory = testing::directory();
        let run = testing::run_in(
            directory.path(),
            "run",
            "echo x\nsleep 10\n",
            crate::output::OutputFile {
                path: "/dev/full".into(),
                maximum: testing::MAXIMUM_OUTPUT_SIZE,
            },
        );
        let invocation = Invocation {
            command: testing::fake_command(),
            image: run.image.clone(),
            manifest: "board.toml".into(),
            board: None,
            port: "/dev/null".into(),
            until: None,
            fail_on: Vec::new(),
            timeout: Duration::from_secs(20),
            raw: false,
        };
        run.start().unwrap();
        let (_stop, shutdown) = watch::channel(false);
        let outcome = tokio::time::timeout(
            Duration::from_secs(2),
            execute(
                &run,
                invocation,
                Instant::now() + Duration::from_secs(20),
                Duration::from_secs(5),
                shutdown,
                "test",
            ),
        )
        .await
        .expect("the command was not stopped");
        assert_eq!(
            outcome,
            Outcome {
                exit_code: Some(137),
                stop: Some(Stop::StorageFailure)
            }
        );
        assert!(outcome.needs_recovery());
        // The records are not in the output: the output is complete up to its last whole record.
        assert_eq!(
            *run.progress().borrow(),
            crate::run::Progress {
                records: 0,
                length: 0,
                finished: true
            }
        );
        assert_eq!(run.snapshot().state, crate::run::RunState::Finished);
    }

    #[tokio::test]
    async fn empty_lines_of_the_command_are_not_stored() {
        let (lines, outcome, directory) =
            output_of("echo\necho '{\"a\":1}'\necho 'a warning' >&2\n").await;
        assert_eq!(
            outcome,
            Outcome {
                exit_code: Some(0),
                stop: None
            }
        );
        // The fake command prints its arguments on standard output. Standard output and standard
        // error have no order between them, so the line has no fixed index.
        let arguments = lines
            .iter()
            .filter(|line| line.starts_with("{\"arguments\":"))
            .count();
        assert_eq!(arguments, 1, "{lines:?}");
        assert!(lines.iter().all(|line| !line.is_empty()), "{lines:?}");
        // The arguments, the line of the command, the warning, and the result.
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines.contains(&"{\"a\":1}".to_string()), "{lines:?}");
        assert!(
            lines.contains(&"{\"record\":\"server-log\",\"text\":\"a warning\"}".to_string()),
            "{lines:?}"
        );
        assert_eq!(
            lines.last().unwrap(),
            "{\"record\":\"server-result\",\"exit-code\":0,\"timed-out-by-server\":false,\"stopped-by\":null}"
        );
        // The image and the temporary files are gone, the output stays.
        let mut names: Vec<_> = std::fs::read_dir(directory.path().join("run"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["output.ndjson"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_a_signal_stopped_did_not_end_by_itself() {
        use std::os::unix::process::ExitStatusExt;
        // The status of `exit 0`, of `exit 137`, and of a process that `SIGKILL` stopped.
        assert!(exited_by_itself(&Ok(ExitStatus::from_raw(0))));
        assert!(exited_by_itself(&Ok(ExitStatus::from_raw(137 << 8))));
        assert!(!exited_by_itself(&Ok(ExitStatus::from_raw(9))));
        assert!(!exited_by_itself(&Err(())));
    }

    #[tokio::test]
    async fn a_command_that_cannot_start_gives_exit_code_255() {
        let directory = testing::directory();
        let run = testing::run(directory.path(), "run", "exit 0\n");
        let invocation = Invocation {
            command: directory.path().join("missing-command"),
            image: run.image.clone(),
            manifest: "board.toml".into(),
            board: None,
            port: "/dev/null".into(),
            until: None,
            fail_on: Vec::new(),
            timeout: Duration::from_secs(5),
            raw: false,
        };
        run.start().unwrap();
        // A cancel that the run accepted before the start failed changes nothing: the board was
        // not touched, so no recovery follows.
        assert_eq!(run.request_stop(Stop::Cancel), StopRequest::Accepted);
        let (_stop, shutdown) = watch::channel(false);
        let outcome = execute(
            &run,
            invocation,
            Instant::now() + Duration::from_secs(20),
            Duration::from_secs(5),
            shutdown,
            "test",
        )
        .await;
        assert_eq!(
            outcome,
            Outcome {
                exit_code: Some(255),
                stop: None
            }
        );
        assert!(!outcome.needs_recovery());
        let output = std::fs::read_to_string(run.output_path()).unwrap();
        let lines: Vec<&str> = output.lines().collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].contains("nanoflash-server: cannot start nanoflash:"),
            "{lines:?}"
        );
        assert!(lines[1].contains("\"exit-code\":255"), "{lines:?}");
        assert_eq!(run.snapshot().state, crate::run::RunState::Finished);
    }
}
