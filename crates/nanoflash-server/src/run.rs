//! A run: one image that the server runs once on one target.
//!
//! A run goes from `queued` to `running` to `finished`, and never back. The command of a run
//! writes its output to a file ([`crate::output`]) and never waits for a reader. A run has no
//! connection: it lives until its own time limit.
//!
//! At most one stop is accepted for a run: the first one wins. A stop that comes after the
//! command ended on its own, or after the run is finished, changes nothing.

use crate::output::{Appended, OutputFile, OutputWriter};
use crate::state::lock;
use jiff::Timestamp;
use serde::Serialize;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::ChildStdin;
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, timeout_at};
use utoipa::ToSchema;
use uuid::Uuid;

/// The exit code of `nanoflash` for a device error.
const DEVICE_ERROR: i32 = 2;

/// The parameters of a run that the client chooses.
#[derive(Debug, PartialEq, Eq)]
pub struct Parameters {
    pub until: Option<String>,
    pub fail_on: Vec<String>,
    pub timeout: Duration,
    /// The command gets `--raw`: it sends the input of the client to the board unchanged.
    pub raw: bool,
}

/// Where a run is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RunState {
    /// The image is complete and the run waits for the board.
    Queued,
    /// The command runs, or the server reads the last output of the command.
    Running,
    /// The run ended. Its output is complete.
    Finished,
}

/// Why the server stopped a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Stop {
    /// The deadline of the run passed.
    Deadline,
    /// The client cancelled the run.
    Cancel,
    /// The run waited for the board for the queue wait of the server.
    QueueWait,
    /// The output of the run reached the maximum.
    OutputLimit,
    /// The server could not write the output of the run.
    StorageFailure,
    /// The server stops.
    Shutdown,
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The exit code of the command; `128 + signal` when a signal stopped it, 255 when the
    /// server could not start the command or could not get its exit code, `None` when the run
    /// never left the queue.
    pub exit_code: Option<i32>,
    /// Why the server stopped the run, when it did.
    pub stop: Option<Stop>,
}

impl Outcome {
    /// Whether the server stopped the command at its deadline.
    pub fn timed_out_by_server(&self) -> bool {
        self.stop == Some(Stop::Deadline)
    }

    /// Whether the board may need its recovery command: the server stopped the command during
    /// the run, or the command reported a device error. A stop of the server does not recover:
    /// the server ends. A run that never started does not recover either.
    pub fn needs_recovery(&self) -> bool {
        match self.stop {
            Some(Stop::Deadline | Stop::Cancel | Stop::OutputLimit | Stop::StorageFailure) => true,
            Some(Stop::QueueWait | Stop::Shutdown) => false,
            None => self.exit_code == Some(DEVICE_ERROR),
        }
    }
}

/// What a reader of the output of a run can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    /// The number of records in the output.
    pub records: u64,
    /// The number of bytes of the output. It always ends on the end of a line.
    pub length: u64,
    /// The run is finished: the output grows no more.
    pub finished: bool,
}

/// The answer to [`Run::request_stop`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopRequest {
    /// The server stops the run for this request.
    Accepted,
    /// The server stops the run for another request.
    AlreadyStopping,
    /// The command ended on its own already: nothing changes.
    Ended,
    /// The run is finished: nothing changes.
    Finished,
}

/// The answer to [`Run::append`].
#[derive(Debug)]
pub enum Append {
    /// The line is in the output, and readers can read it.
    Written,
    /// The line would make the output longer than the maximum, so the output does not have it.
    OverLimit,
    /// The line is not in the output.
    Failed(io::Error),
}

/// Why [`Run::write_input`] did not write all the bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFailure {
    /// The command closed its standard input, or it ended.
    Closed,
    /// The standard input stayed full until the deadline. `written` bytes are in the pipe.
    Full { written: u64 },
}

/// Where the standard input of the command of a run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputPipe {
    /// The command did not start yet.
    Pending,
    /// The command runs and the pipe is open.
    Open,
    /// The pipe is closed for good.
    Closed,
}

/// What changes during the life of a run, as [`Run::snapshot`] reads it.
#[derive(Debug, Clone, Copy)]
pub struct Snapshot {
    pub state: RunState,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    /// How the run ended: `Some` once the run is finished.
    pub outcome: Option<Outcome>,
}

/// A run as the interface shows it. The members are in kebab case.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub struct RunView {
    /// A UUID version 7, given when the upload of the image starts.
    pub identifier: Uuid,
    /// The name of the target.
    pub target: String,
    /// The name of the client that created the run.
    pub client: String,
    pub state: RunState,
    /// 1 for the run that starts next on the target, `null` when the run is not queued. For a very
    /// short time after the worker takes a run, a queued run can have `null`.
    #[schema(minimum = 1, required = true)]
    pub queue_position: Option<usize>,
    /// RFC 3339, UTC, with milliseconds.
    #[schema(format = DateTime)]
    pub created_at: String,
    /// RFC 3339, UTC, with milliseconds. `null` while the run did not start.
    #[schema(format = DateTime, required = true)]
    pub started_at: Option<String>,
    /// RFC 3339, UTC, with milliseconds. `null` while the run is not finished.
    #[schema(format = DateTime, required = true)]
    pub finished_at: Option<String>,
    /// The number of records in the output so far.
    #[schema(minimum = 0)]
    pub records: u64,
    /// The exit code of the command: `null` while the run did not end, and for a run that never
    /// left the queue. 255 when the server could not start the command or could not get its exit
    /// code.
    #[schema(required = true)]
    pub exit_code: Option<i32>,
    /// Why the server ended the run. `null` when the command ended by itself and nothing cut it.
    /// `output-limit` and `storage-failure` can come with an `exit-code` that is not `null`: the
    /// command ended by itself, and the server then stopped reading its output. The `exit-code`
    /// is then the exit code of the command, and the output is not complete.
    #[schema(required = true)]
    pub stopped_by: Option<Stop>,
    /// The text that ends the run when a line contains it.
    #[schema(required = true)]
    pub until: Option<String>,
    /// The texts that fail the run when a line contains one of them.
    pub fail_on: Vec<String>,
    /// The time limit of the command, in whole seconds, as the server uses it.
    pub timeout: String,
    /// `true`: the command sends the input of the run to the board unchanged (raw input mode).
    pub raw: bool,
}

/// The changes of a run: they happen under one lock, so that the stop that wins is clear.
#[derive(Debug)]
struct Life {
    state: RunState,
    started_at: Option<Timestamp>,
    finished_at: Option<Timestamp>,
    /// The moment the run finished, on the monotonic clock: retention counts from it.
    finished_instant: Option<Instant>,
    outcome: Option<Outcome>,
    /// The stop that was accepted, if any.
    stop: Option<Stop>,
    /// The command ended (or never started): no stop is accepted any more.
    ended: bool,
}

/// One run.
pub struct Run {
    pub identifier: Uuid,
    /// The index of the target in the configuration.
    pub target: usize,
    /// The name of the client that created the run.
    pub client: String,
    pub parameters: Parameters,
    pub created_at: Timestamp,
    /// The directory of the run: the image while the command runs, and the output.
    pub directory: PathBuf,
    /// The image file.
    pub image: PathBuf,
    output_path: PathBuf,
    /// The output file. The lock is held for the time of one write.
    output: Mutex<OutputWriter>,
    progress: watch::Sender<Progress>,
    stops: watch::Sender<Option<Stop>>,
    states: watch::Sender<RunState>,
    /// Wakes the task that deletes old runs when this run finishes.
    finish_notice: OnceLock<Arc<Notify>>,
    life: Mutex<Life>,
    /// The standard input of the command. A write holds the lock for its whole time, so that the
    /// bytes of two requests never mix. The state of the pipe is in `pipe`, which a write can
    /// watch while it waits for the pipe, without the lock.
    input: tokio::sync::Mutex<Option<ChildStdin>>,
    pipe: watch::Sender<InputPipe>,
}

impl Run {
    /// A queued run. Create its output file `output`.
    pub fn create(
        identifier: Uuid,
        target: usize,
        client: String,
        parameters: Parameters,
        directory: PathBuf,
        image: PathBuf,
        output: OutputFile,
    ) -> io::Result<Arc<Run>> {
        let writer = OutputWriter::create(&output.path, output.maximum)?;
        Ok(Arc::new(Run {
            identifier,
            target,
            client,
            parameters,
            created_at: Timestamp::now(),
            directory,
            image,
            output_path: output.path,
            output: Mutex::new(writer),
            progress: watch::channel(Progress::default()).0,
            stops: watch::channel(None).0,
            states: watch::channel(RunState::Queued).0,
            finish_notice: OnceLock::new(),
            life: Mutex::new(Life {
                state: RunState::Queued,
                started_at: None,
                finished_at: None,
                finished_instant: None,
                outcome: None,
                stop: None,
                ended: false,
            }),
            input: tokio::sync::Mutex::new(None),
            pipe: watch::channel(InputPipe::Pending).0,
        }))
    }

    /// What changes during the life of the run, read at one moment: a reader never sees a state
    /// and an outcome that belong to two moments.
    pub fn snapshot(&self) -> Snapshot {
        let life = lock(&self.life);
        Snapshot {
            state: life.state,
            started_at: life.started_at,
            finished_at: life.finished_at,
            outcome: life.outcome,
        }
    }

    /// The moment the run finished, on the monotonic clock. `None` until the run is finished.
    pub fn finished_instant(&self) -> Option<Instant> {
        lock(&self.life).finished_instant
    }

    /// The number of bytes of the output so far.
    pub fn output_length(&self) -> u64 {
        self.progress.borrow().length
    }

    /// Wake `notice` when the run finishes, or at once when it is finished already. Only the
    /// first call has an effect.
    pub fn notify_on_finish(&self, notice: Arc<Notify>) {
        if self.finish_notice.set(notice).is_ok() && self.finished_instant().is_some() {
            self.notify_finished();
        }
    }

    fn notify_finished(&self) {
        if let Some(notice) = self.finish_notice.get() {
            notice.notify_one();
        }
    }

    /// The changes of the state of the run.
    pub fn state_changes(&self) -> watch::Receiver<RunState> {
        self.states.subscribe()
    }

    /// What a reader of the output can read now, and its changes.
    pub fn progress(&self) -> watch::Receiver<Progress> {
        self.progress.subscribe()
    }

    /// The path of the output file.
    pub fn output_path(&self) -> &Path {
        &self.output_path
    }

    /// The offset of the record `k * CHECKPOINT_INTERVAL` of the output, for each `k` up to the
    /// last record.
    pub fn checkpoints(&self) -> Vec<u64> {
        lock(&self.output).checkpoints().to_vec()
    }

    /// Move the run from `queued` to `running`. Only the worker of the target calls it, once.
    /// When a stop was accepted while the run was queued, the run stays queued and the stop is
    /// the error: the worker finishes the run without a start.
    pub fn start(&self) -> Result<(), Stop> {
        let mut life = lock(&self.life);
        if life.state != RunState::Queued {
            return Err(life.stop.unwrap_or(Stop::Cancel));
        }
        if let Some(stop) = life.stop {
            return Err(stop);
        }
        life.state = RunState::Running;
        life.started_at = Some(Timestamp::now());
        self.states.send_replace(RunState::Running);
        Ok(())
    }

    /// Ask the server to stop the run. The first request wins.
    pub fn request_stop(&self, stop: Stop) -> StopRequest {
        let mut life = lock(&self.life);
        if life.state == RunState::Finished {
            return StopRequest::Finished;
        }
        if life.ended {
            return StopRequest::Ended;
        }
        if life.stop.is_some() {
            return StopRequest::AlreadyStopping;
        }
        life.stop = Some(stop);
        self.stops.send_replace(Some(stop));
        StopRequest::Accepted
    }

    /// The stop that was accepted, as it happens.
    pub fn stop_requested(&self) -> watch::Receiver<Option<Stop>> {
        self.stops.subscribe()
    }

    /// The command ended, or never started: from now on, a stop changes nothing. Return the stop
    /// that won, or `None` when the command ended on its own.
    pub fn command_ended(&self) -> Option<Stop> {
        let mut life = lock(&self.life);
        life.ended = true;
        life.stop
    }

    /// Give the run the standard input of its command. A run takes one pipe, once: the pipe of a
    /// run that is closed already is dropped.
    pub fn set_input(&self, input: ChildStdin) {
        // Nobody holds the lock while the pipe is pending: a write waits for the pipe first.
        let Ok(mut slot) = self.input.try_lock() else {
            return;
        };
        if *self.pipe.borrow() != InputPipe::Pending {
            return;
        }
        *slot = Some(input);
        self.pipe.send_replace(InputPipe::Open);
    }

    /// Close the standard input of the command, for good: the command ended, or never started.
    /// It does not wait for a write: a write that is under way sees the change and stops.
    pub fn close_input(&self) {
        self.pipe.send_replace(InputPipe::Closed);
        if let Ok(mut slot) = self.input.try_lock() {
            *slot = None;
        }
    }

    /// Write `bytes` to the standard input of the command, in order after the bytes of the
    /// requests that came before. The wait for the lock and the writes end at `deadline`. An empty
    /// `bytes` writes nothing.
    ///
    /// `Ok` means that the bytes are in the pipe, not that the command read them.
    pub async fn write_input(&self, bytes: &[u8], deadline: Instant) -> Result<(), InputFailure> {
        let mut pipe = self.pipe.subscribe();
        // The command starts a moment after the run is `running`: wait for its pipe.
        let state =
            match timeout_at(deadline, pipe.wait_for(|pipe| *pipe != InputPipe::Pending)).await {
                Err(_) => return Err(InputFailure::Full { written: 0 }),
                Ok(Err(_)) => return Err(InputFailure::Closed),
                Ok(Ok(state)) => *state,
            };
        if state == InputPipe::Closed {
            return Err(InputFailure::Closed);
        }
        let mut slot = match timeout_at(deadline, self.input.lock()).await {
            Ok(slot) => slot,
            Err(_) => return Err(InputFailure::Full { written: 0 }),
        };
        let result = Self::write_to_pipe(&mut slot, bytes, deadline, &mut pipe).await;
        // `close_input` found the lock taken and left the pipe to this writer. A write that
        // ended in the same moment must not keep the pipe open.
        if *self.pipe.borrow() == InputPipe::Closed {
            *slot = None;
        }
        drop(slot);
        // `close_input` can also run between the check above and the release of the lock. It
        // marks the pipe closed before it tries the lock, so either it takes the free lock, or
        // this check sees the mark.
        if *self.pipe.borrow() == InputPipe::Closed
            && let Ok(mut slot) = self.input.try_lock()
        {
            *slot = None;
        }
        result
    }

    /// Write all of `bytes` to the pipe in `slot`, until `deadline`, or until the pipe is closed.
    async fn write_to_pipe(
        slot: &mut Option<ChildStdin>,
        bytes: &[u8],
        deadline: Instant,
        pipe: &mut watch::Receiver<InputPipe>,
    ) -> Result<(), InputFailure> {
        let mut written: usize = 0;
        while written < bytes.len() {
            let Some(input) = slot.as_mut() else {
                return Err(InputFailure::Closed);
            };
            let rest = bytes.get(written..).unwrap_or_default();
            // `None`: the pipe was closed while the write waited.
            let result = tokio::select! {
                biased;
                _ = pipe.wait_for(|pipe| *pipe == InputPipe::Closed) => None,
                result = timeout_at(deadline, input.write(rest)) => Some(result),
            };
            let Some(result) = result else {
                *slot = None;
                return Err(InputFailure::Closed);
            };
            match result {
                Err(_) => {
                    return Err(InputFailure::Full {
                        written: u64::try_from(written).unwrap_or(u64::MAX),
                    });
                }
                // A pipe that takes no byte and gives no error is closed.
                Ok(Ok(0)) => {
                    *slot = None;
                    return Err(InputFailure::Closed);
                }
                Ok(Ok(count)) => written = written.saturating_add(count),
                // The command closed its standard input, or it ended.
                Ok(Err(_)) => {
                    *slot = None;
                    return Err(InputFailure::Closed);
                }
            }
        }
        Ok(())
    }

    /// Add a line to the output, and publish it to the readers. The line is one record and ends
    /// with a line end. The output stays at the maximum length at most.
    pub fn append(&self, line: &[u8]) -> Append {
        let mut output = lock(&self.output);
        match output.append(line, &self.progress) {
            Ok(Appended::Written) => Append::Written,
            Ok(Appended::OverLimit) => Append::OverLimit,
            Err(error) => Append::Failed(error),
        }
    }

    /// Add one of the last records of the server. The maximum does not limit it: the output can
    /// pass the maximum by these records.
    pub fn append_last(&self, line: &[u8]) -> Append {
        let mut output = lock(&self.output);
        match output.append_last(line, &self.progress) {
            Ok(()) => Append::Written,
            Err(error) => Append::Failed(error),
        }
    }

    /// The largest length of the output that [`Run::append`] writes.
    pub fn maximum_output_size(&self) -> u64 {
        lock(&self.output).maximum()
    }

    /// End the run. The first call wins: a second call changes nothing. The output is complete:
    /// the run closes its file, so that a finished run holds no descriptor.
    pub fn finish(&self, outcome: Outcome) {
        {
            let mut life = lock(&self.life);
            if life.state == RunState::Finished {
                return;
            }
            life.state = RunState::Finished;
            life.finished_at = Some(Timestamp::now());
            life.finished_instant = Some(Instant::now());
            life.outcome = Some(outcome);
            self.states.send_replace(RunState::Finished);
        }
        lock(&self.output).close();
        // After the state: a reader that sees the end of the output finds the run finished.
        self.progress
            .send_modify(|progress| progress.finished = true);
        self.notify_finished();
    }
}

/// The directory of a run that is not complete yet. Dropping it deletes the directory, unless
/// [`RunDirectory::keep`] was called: a request that fails leaves nothing behind.
pub struct RunDirectory {
    path: PathBuf,
    keep: bool,
}

impl RunDirectory {
    /// Create the directory of the run `identifier` in `runs`. Only the user of the server can
    /// read it.
    pub fn create(runs: &Path, identifier: Uuid) -> io::Result<RunDirectory> {
        let path = runs.join(identifier.to_string());
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&path)?;
        Ok(RunDirectory { path, keep: false })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The run owns the directory from now on.
    pub fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for RunDirectory {
    fn drop(&mut self) {
        if !self.keep
            && let Err(error) = std::fs::remove_dir_all(&self.path)
        {
            eprintln!("cannot delete {}: {error}", self.path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn run() -> (Arc<Run>, tempfile::TempDir) {
        let directory = testing::directory();
        let run = testing::run(directory.path(), "run", "exit 0\n");
        (run, directory)
    }

    #[test]
    fn the_first_stop_wins() {
        let (run, _directory) = run();
        run.start().unwrap();
        assert_eq!(run.request_stop(Stop::Cancel), StopRequest::Accepted);
        assert_eq!(
            run.request_stop(Stop::Deadline),
            StopRequest::AlreadyStopping
        );
        assert_eq!(run.command_ended(), Some(Stop::Cancel));
        assert_eq!(*run.stop_requested().borrow(), Some(Stop::Cancel));
    }

    #[test]
    fn a_stop_after_the_end_of_the_command_changes_nothing() {
        let (run, _directory) = run();
        run.start().unwrap();
        assert_eq!(run.command_ended(), None);
        assert_eq!(run.request_stop(Stop::Cancel), StopRequest::Ended);
        assert_eq!(*run.stop_requested().borrow(), None);
        run.finish(Outcome {
            exit_code: Some(0),
            stop: None,
        });
        assert_eq!(run.request_stop(Stop::Cancel), StopRequest::Finished);
        assert_eq!(run.snapshot().state, RunState::Finished);
    }

    #[test]
    fn a_stop_while_queued_prevents_the_start() {
        let (run, _directory) = run();
        assert_eq!(run.request_stop(Stop::Cancel), StopRequest::Accepted);
        assert_eq!(run.start(), Err(Stop::Cancel));
        assert_eq!(run.snapshot().state, RunState::Queued);
        assert!(run.snapshot().started_at.is_none());
    }

    #[test]
    fn a_run_finishes_once() {
        let (run, _directory) = run();
        run.start().unwrap();
        assert!(run.snapshot().started_at.is_some());
        let first = Outcome {
            exit_code: Some(3),
            stop: None,
        };
        run.finish(first);
        run.finish(Outcome {
            exit_code: Some(4),
            stop: Some(Stop::Cancel),
        });
        assert_eq!(run.snapshot().outcome, Some(first));
        assert!(run.snapshot().finished_at.is_some());
        assert!(run.progress().borrow().finished);
        assert_eq!(*run.state_changes().borrow(), RunState::Finished);
        // The output is closed: a finished run holds no file, and takes no more lines.
        assert!(matches!(run.append(b"{}\n"), Append::Failed(_)));
    }

    #[test]
    fn recovery() {
        let outcome = |exit_code, stop| Outcome {
            exit_code: Some(exit_code),
            stop,
        };
        assert!(outcome(2, None).needs_recovery());
        assert!(!outcome(0, None).needs_recovery());
        assert!(!outcome(4, None).needs_recovery());
        for stop in [
            Stop::Deadline,
            Stop::Cancel,
            Stop::OutputLimit,
            Stop::StorageFailure,
        ] {
            assert!(outcome(137, Some(stop)).needs_recovery(), "{stop:?}");
        }
        for stop in [Stop::Shutdown, Stop::QueueWait] {
            assert!(!outcome(137, Some(stop)).needs_recovery(), "{stop:?}");
        }
        // A run that never started has nothing to recover.
        assert!(
            !Outcome {
                exit_code: None,
                stop: None
            }
            .needs_recovery()
        );
        assert!(outcome(137, Some(Stop::Deadline)).timed_out_by_server());
        for stop in [None, Some(Stop::Cancel), Some(Stop::Shutdown)] {
            assert!(!outcome(137, stop).timed_out_by_server());
        }
    }

    #[test]
    fn the_directory_of_an_unfinished_run_is_deleted() {
        let directory = testing::directory();
        let kept = RunDirectory::create(directory.path(), Uuid::now_v7());
        let mut kept = kept.unwrap();
        let kept_path = kept.path().to_path_buf();
        kept.keep();
        drop(kept);
        assert!(kept_path.exists());
        let dropped = RunDirectory::create(directory.path(), Uuid::now_v7()).unwrap();
        let dropped_path = dropped.path().to_path_buf();
        assert!(dropped_path.exists());
        drop(dropped);
        assert!(!dropped_path.exists());
    }
}
