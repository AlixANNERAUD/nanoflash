//! The queue and the worker of each target.
//!
//! One task for each target owns the board. It takes the oldest queued run, runs it, recovers
//! the board when it must, and takes the next. The runs start in the order in which their images
//! became complete.
//!
//! The queue of a target is bounded by `queue-length`. A request reserves a place before it
//! uploads its image: a reservation that is dropped frees its place, and a reservation that is
//! pushed with its run becomes the place of that run. A run holds its place while it is queued.
//! The place is free when the worker takes the run, or when the run leaves the queue for another
//! reason.
//!
//! A run that stays queued for the queue wait of the server (counted from its complete image)
//! leaves the queue and finishes without a start. A run that finishes without a start writes a
//! `server-log` record that tells why, then its `server-result` record.

use crate::configuration;
use crate::job::{self, Invocation};
use crate::run::{Append, Outcome, Run, Stop};
use crate::server;
use crate::state::{State, lock};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

/// The queue of one target.
#[derive(Clone)]
pub struct TargetQueue {
    shared: Arc<Shared>,
}

struct Shared {
    /// The name of the target, for the messages of its runs.
    name: String,
    /// The most places: reservations and queued runs together.
    length: usize,
    /// How long a run can stay queued.
    queue_wait: Duration,
    inner: Mutex<Inner>,
    /// Told when a run joins the queue.
    wake: Notify,
    /// A run is taken by the worker, or the board is in its recovery.
    busy: AtomicBool,
}

struct Inner {
    runs: VecDeque<Arc<Run>>,
    reserved: usize,
    /// The server stops: no run joins the queue.
    closed: bool,
}

/// A place in the queue, for a request that uploads its image. Dropping it frees the place.
pub struct Reservation {
    shared: Arc<Shared>,
    /// The place belongs to a run: dropping the reservation frees nothing.
    pushed: bool,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.pushed {
            let mut inner = lock(&self.shared.inner);
            inner.reserved = inner.reserved.saturating_sub(1);
        }
    }
}

impl TargetQueue {
    /// The queue of the target `name`. It holds at most `length` runs before they start. A run
    /// can stay in it for `queue_wait`.
    pub fn new(name: &str, length: usize, queue_wait: Duration) -> TargetQueue {
        TargetQueue {
            shared: Arc::new(Shared {
                name: name.to_string(),
                length,
                queue_wait,
                inner: Mutex::new(Inner {
                    runs: VecDeque::new(),
                    reserved: 0,
                    closed: false,
                }),
                wake: Notify::new(),
                busy: AtomicBool::new(false),
            }),
        }
    }

    /// A place in the queue, or `None` when the queue is full.
    pub fn reserve(&self) -> Option<Reservation> {
        let mut inner = lock(&self.shared.inner);
        if inner.reserved.saturating_add(inner.runs.len()) >= self.shared.length {
            return None;
        }
        inner.reserved = inner.reserved.saturating_add(1);
        Some(Reservation {
            shared: Arc::clone(&self.shared),
            pushed: false,
        })
    }

    /// Queue `run` at the place of `reservation`, behind the runs that are queued. The run
    /// leaves the queue when the worker takes it, or after the queue wait of the server.
    ///
    /// When the server stops, the run finishes at once without a start.
    pub fn push(&self, mut reservation: Reservation, run: Arc<Run>) {
        reservation.pushed = true;
        let closed = {
            let mut inner = lock(&self.shared.inner);
            inner.reserved = inner.reserved.saturating_sub(1);
            if !inner.closed {
                inner.runs.push_back(Arc::clone(&run));
            }
            inner.closed
        };
        if closed {
            // The caller is a handler. The run finishes before any await, so that a dropped
            // handler cannot leave it queued. The deletion of the image waits in its own task.
            end_unstarted(&run, Stop::Shutdown, self);
            tokio::spawn(async move { delete_image(&run).await });
            return;
        }
        self.shared.wake.notify_one();
        let queue = self.clone();
        tokio::spawn(async move {
            let mut states = run.state_changes();
            let waited = tokio::select! {
                () = tokio::time::sleep(queue.shared.queue_wait) => true,
                // The run started, or finished: nothing to wait for.
                _ = states.wait_for(|state| *state != crate::run::RunState::Queued) => false,
            };
            if waited && queue.remove(run.identifier).is_some() {
                finish_unstarted(&run, Stop::QueueWait, &queue).await;
            }
        });
    }

    /// Take the run `identifier` out of the queue, and free its place.
    pub fn remove(&self, identifier: Uuid) -> Option<Arc<Run>> {
        let mut inner = lock(&self.shared.inner);
        let index = inner
            .runs
            .iter()
            .position(|run| run.identifier == identifier)?;
        inner.runs.remove(index)
    }

    /// The place of the run in the queue: 1 for the run that starts next.
    pub fn position(&self, identifier: Uuid) -> Option<usize> {
        let inner = lock(&self.shared.inner);
        inner
            .runs
            .iter()
            .position(|run| run.identifier == identifier)
            .map(|index| index.saturating_add(1))
    }

    /// The number of queued runs.
    pub fn queued(&self) -> usize {
        lock(&self.shared.inner).runs.len()
    }

    /// Whether the worker has taken a run and has not ended with its board: the command runs, or
    /// the board is in its recovery.
    pub fn busy(&self) -> bool {
        self.shared.busy.load(Ordering::Acquire)
    }

    /// Wait for the oldest run, take it out of the queue and mark the board busy. Only the worker
    /// of the target calls it.
    async fn next(&self) -> Arc<Run> {
        loop {
            {
                let mut inner = lock(&self.shared.inner);
                if let Some(run) = inner.runs.pop_front() {
                    // Under the lock: a reader never sees a run that left the queue and a free
                    // board.
                    self.shared.busy.store(true, Ordering::Release);
                    return run;
                }
            }
            // A run that joined after the check left a permit.
            self.shared.wake.notified().await;
        }
    }

    fn idle(&self) {
        self.shared.busy.store(false, Ordering::Release);
    }

    /// The server stops: no run joins the queue any more. Return the runs that were queued.
    fn close(&self) -> Vec<Arc<Run>> {
        let mut inner = lock(&self.shared.inner);
        inner.closed = true;
        inner.runs.drain(..).collect()
    }
}

/// End a run that never started: `stop` is the reason, unless another stop came first. The output
/// of the run tells the reason in a `server-log` record, then ends with the `server-result`
/// record, which has no exit code. Delete the image, which nothing runs.
///
/// The run is finished before the first await: a caller that is dropped while it deletes the
/// image (a client that closes its connection) leaves a finished run, not a queued run in no
/// queue.
pub async fn finish_unstarted(run: &Run, stop: Stop, queue: &TargetQueue) {
    end_unstarted(run, stop, queue);
    delete_image(run).await;
}

/// The part of [`finish_unstarted`] that does not wait: write the records and finish the run.
fn end_unstarted(run: &Run, stop: Stop, queue: &TargetQueue) {
    let _ = run.request_stop(stop);
    let stop = run.command_ended().unwrap_or(stop);
    let note = match stop {
        Stop::Cancel => "nanoflash-server: the run was cancelled before it started".to_string(),
        Stop::QueueWait => format!(
            "nanoflash-server: the target \"{}\" stayed busy for {}, the run did not start",
            queue.shared.name,
            configuration::format_duration(queue.shared.queue_wait)
        ),
        Stop::Shutdown => "nanoflash-server: the server stops, the run did not start".to_string(),
        Stop::Deadline | Stop::OutputLimit | Stop::StorageFailure => {
            "nanoflash-server: the run did not start".to_string()
        }
    };
    let outcome = Outcome {
        exit_code: None,
        stop: Some(stop),
    };
    // The last records of the server: a failed write of the note does not refuse the result.
    for record in [job::log_record(&note), job::result_record(&outcome)] {
        if let Append::Failed(error) = run.append_last(&record) {
            eprintln!(
                "run {}: cannot write the output of the run: {error}",
                run.identifier
            );
        }
    }
    run.finish(outcome);
}

/// Delete the image of a run that never started. A deletion that fails goes with the directory
/// of the run, when the sweeper deletes it.
async fn delete_image(run: &Run) {
    if let Err(error) = tokio::fs::remove_file(&run.image).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("run {}: cannot delete the image: {error}", run.identifier);
    }
}

/// Start the worker of the target at `target`. It ends when the server stops, after the run that
/// it runs, and finishes the runs that are still queued.
pub fn spawn(state: Arc<State>, target: usize) -> JoinHandle<()> {
    tokio::spawn(work(state, target))
}

async fn work(state: Arc<State>, target: usize) {
    let Some(queue) = state.targets.get(target) else {
        return;
    };
    let mut shutdown = state.shutdown.clone();
    loop {
        let run = tokio::select! {
            // Once the server stops, no run starts, even when one is queued.
            biased;
            () = job::stopping(&mut shutdown) => break,
            run = queue.next() => run,
        };
        run_one(&state, queue, &run, &mut shutdown).await;
        queue.idle();
    }
    // Finish every queued run before the first deletion waits, so that no run stays out of the
    // queue and not finished.
    let runs = queue.close();
    for run in &runs {
        end_unstarted(run, Stop::Shutdown, queue);
    }
    for run in &runs {
        delete_image(run).await;
    }
}

/// Run one run on its board, then recover the board when it needs it.
async fn run_one(
    state: &State,
    queue: &TargetQueue,
    run: &Arc<Run>,
    shutdown: &mut watch::Receiver<bool>,
) {
    let configuration = &state.configuration;
    let Some(target) = configuration.targets.get(run.target) else {
        eprintln!("run {}: the target has no configuration", run.identifier);
        finish_unstarted(run, Stop::Cancel, queue).await;
        return;
    };
    let description = format!(
        "target {}, client {}, run {}",
        target.name, run.client, run.identifier
    );
    if *shutdown.borrow() {
        finish_unstarted(run, Stop::Shutdown, queue).await;
        return;
    }
    if let Err(stop) = run.start() {
        finish_unstarted(run, stop, queue).await;
        return;
    }
    let running = state.running.enter();
    eprintln!("{description}: run started");
    let invocation = Invocation {
        command: configuration.command.clone(),
        image: run.image.clone(),
        manifest: target.manifest.clone(),
        board: target.board.clone(),
        port: target.port.clone(),
        until: run.parameters.until.clone(),
        fail_on: run.parameters.fail_on.clone(),
        timeout: run.parameters.timeout,
        raw: run.parameters.raw,
    };
    // The time limit of the command, rounded up to whole seconds as the command gets it, and the
    // time of the flash.
    let limit = Duration::from_secs(job::whole_seconds(run.parameters.timeout))
        .saturating_add(configuration.flash_allowance);
    let deadline = Instant::now()
        .checked_add(limit)
        .unwrap_or_else(server::far_future);
    let outcome = job::execute(
        run,
        invocation,
        deadline,
        configuration.client_timeout,
        shutdown.clone(),
        &description,
    )
    .await;
    // The next run of the target starts only after the recovery. When the server stops, the
    // board stays as it is, and a recovery that runs stops with the server.
    if outcome.needs_recovery() && !target.recover.is_empty() && !*shutdown.borrow() {
        job::recover(
            &target.recover,
            configuration.recover_timeout,
            &description,
            shutdown,
        )
        .await;
    }
    drop(running);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::RunState;
    use crate::testing;
    use std::path::Path;

    const WAIT: Duration = Duration::from_secs(10);

    /// Queue `run` on the first target of `state`.
    fn enqueue(state: &State, run: &Arc<Run>) {
        let queue = &state.targets[0];
        queue.push(queue.reserve().unwrap(), Arc::clone(run));
    }

    async fn finished(run: &Run) {
        let mut states = run.state_changes();
        tokio::time::timeout(WAIT, states.wait_for(|state| *state == RunState::Finished))
            .await
            .expect("the run did not finish")
            .unwrap();
    }

    async fn busy(queue: &TargetQueue) {
        let start = Instant::now();
        while !queue.busy() {
            assert!(start.elapsed() < WAIT, "the target did not become busy");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The lines of the output file of `run`.
    fn output_lines(run: &Run) -> Vec<String> {
        std::fs::read_to_string(run.output_path())
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn script_holding_until(release: &Path) -> String {
        format!(
            "while [ ! -e {} ]; do sleep 0.05; done\n",
            release.display()
        )
    }

    #[tokio::test]
    async fn reservations_are_bounded() {
        let directory = testing::directory();
        let queue = TargetQueue::new("board-1", 2, Duration::from_secs(60));
        let first = queue.reserve().unwrap();
        let _second = queue.reserve().unwrap();
        assert!(queue.reserve().is_none());
        drop(first);
        let third = queue.reserve().unwrap();
        assert!(queue.reserve().is_none());
        // A pushed run holds its place until it leaves the queue.
        let run = testing::run(directory.path(), "run", "exit 0\n");
        queue.push(third, Arc::clone(&run));
        assert!(queue.reserve().is_none());
        assert!(queue.remove(run.identifier).is_some());
        assert!(queue.reserve().is_some());
        assert!(queue.remove(run.identifier).is_none());
    }

    #[tokio::test]
    async fn runs_start_in_the_order_of_their_complete_images() {
        let directory = testing::directory();
        let (state, _stop) = testing::state(directory.path(), "queue-length = 4\n");
        let worker = spawn(Arc::clone(&state), 0);
        let release = directory.path().join("release");
        let order = directory.path().join("order");

        // A run that holds the board while the others join the queue.
        let blocker = testing::run(directory.path(), "blocker", &script_holding_until(&release));
        enqueue(&state, &blocker);
        busy(&state.targets[0]).await;
        let runs: Vec<_> = (0..3)
            .map(|index| {
                let script = format!("echo {index} >> {}\n", order.display());
                let run = testing::run(directory.path(), &format!("run-{index}"), &script);
                enqueue(&state, &run);
                run
            })
            .collect();
        assert_eq!(state.targets[0].queued(), 3);

        std::fs::write(&release, "").unwrap();
        finished(&blocker).await;
        for run in &runs {
            finished(run).await;
        }
        assert_eq!(std::fs::read_to_string(&order).unwrap(), "0\n1\n2\n");
        assert!(runs.iter().all(|run| run.snapshot().outcome
            == Some(Outcome {
                exit_code: Some(0),
                stop: None
            })));
        worker.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn queue_wait_finishes_a_queued_run() {
        let directory = testing::directory();
        // No worker takes the run: the board is busy.
        let queue = TargetQueue::new("board-1", 2, Duration::from_secs(1));
        let run = testing::run(directory.path(), "run", "exit 0\n");
        queue.push(queue.reserve().unwrap(), Arc::clone(&run));
        assert_eq!(run.snapshot().state, RunState::Queued);
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert_eq!(run.snapshot().state, RunState::Queued);
        assert_eq!(queue.queued(), 1);

        tokio::time::sleep(Duration::from_millis(200)).await;
        tokio::task::yield_now().await;
        assert_eq!(run.snapshot().state, RunState::Finished);
        assert_eq!(
            run.snapshot().outcome,
            Some(Outcome {
                exit_code: None,
                stop: Some(Stop::QueueWait)
            })
        );
        assert!(run.snapshot().started_at.is_none());
        // The output tells why, and ends with the result.
        assert_eq!(
            output_lines(&run),
            [
                "{\"record\":\"server-log\",\"text\":\"nanoflash-server: the target \\\"board-1\\\" stayed busy for 1s, the run did not start\"}",
                "{\"record\":\"server-result\",\"exit-code\":null,\"timed-out-by-server\":false,\"stopped-by\":\"queue-wait\"}",
            ]
        );
        assert_eq!(run.progress().borrow().records, 2);
        // Nothing runs the image: the server deletes it.
        assert!(!run.image.exists());
        assert_eq!(queue.queued(), 0);
        assert_eq!(queue.position(run.identifier), None);
        // The place is free again.
        assert!(queue.reserve().is_some());
    }

    #[tokio::test]
    async fn queue_positions_count_from_one() {
        let directory = testing::directory();
        let queue = TargetQueue::new("board-1", 4, Duration::from_secs(60));
        let runs: Vec<_> = (0..3)
            .map(|index| testing::run(directory.path(), &format!("run-{index}"), "exit 0\n"))
            .collect();
        for run in &runs {
            queue.push(queue.reserve().unwrap(), Arc::clone(run));
        }
        assert_eq!(queue.position(runs[0].identifier), Some(1));
        assert_eq!(queue.position(runs[2].identifier), Some(3));
        assert_eq!(queue.position(Uuid::now_v7()), None);
        queue.remove(runs[0].identifier);
        assert_eq!(queue.position(runs[1].identifier), Some(1));
    }

    /// A stop that is accepted while the run is queued finishes it without a start, in its turn.
    #[tokio::test]
    async fn a_cancelled_run_does_not_start() {
        let directory = testing::directory();
        let (state, _stop) = testing::state(directory.path(), "queue-length = 4\n");
        let release = directory.path().join("release");
        let marker = directory.path().join("ran");
        let blocker = testing::run(directory.path(), "blocker", &script_holding_until(&release));
        let cancelled = testing::run(
            directory.path(),
            "cancelled",
            &format!("touch {}\n", marker.display()),
        );
        let worker = spawn(Arc::clone(&state), 0);
        enqueue(&state, &blocker);
        busy(&state.targets[0]).await;
        enqueue(&state, &cancelled);
        cancelled.request_stop(Stop::Cancel);
        std::fs::write(&release, "").unwrap();
        finished(&cancelled).await;
        assert_eq!(
            cancelled.snapshot().outcome,
            Some(Outcome {
                exit_code: None,
                stop: Some(Stop::Cancel)
            })
        );
        assert!(!marker.exists());
        assert_eq!(
            output_lines(&cancelled),
            [
                "{\"record\":\"server-log\",\"text\":\"nanoflash-server: the run was cancelled before it started\"}",
                "{\"record\":\"server-result\",\"exit-code\":null,\"timed-out-by-server\":false,\"stopped-by\":\"cancel\"}",
            ]
        );
        worker.abort();
    }

    /// The recovery of a board does not hold the stop of the server back: the server stops the
    /// recovery command, and the worker finishes the queued runs.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_stop_of_the_server_ends_a_recovery() {
        let directory = testing::directory();
        let mut configuration =
            testing::configuration("queue-length = 4\nrecover-timeout = \"60s\"\n");
        let identifier_file = directory.path().join("recovery-process");
        // The shell becomes `sleep`: the process of the file is the command that must end.
        configuration.targets[0].recover = vec![
            "sh".to_string(),
            "-c".to_string(),
            format!("echo $$ > {}; exec sleep 60", identifier_file.display()),
        ];
        let (state, stop) = testing::state_of(directory.path(), configuration);
        // The exit code 2 of the command is a device error: the board is recovered.
        let first = testing::run(directory.path(), "first", "exit 2\n");
        let queued = testing::run(directory.path(), "queued", "exit 0\n");
        let worker = spawn(Arc::clone(&state), 0);
        enqueue(&state, &first);
        enqueue(&state, &queued);
        let start = Instant::now();
        while !identifier_file.exists() {
            assert!(start.elapsed() < WAIT, "the recovery did not start");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        stop.send(true).unwrap();
        finished(&queued).await;
        assert_eq!(
            queued.snapshot().outcome.unwrap().stop,
            Some(Stop::Shutdown)
        );
        tokio::time::timeout(WAIT, worker)
            .await
            .expect("the worker did not end")
            .unwrap();
        // The recovery command is gone, not left to its time limit.
        let identifier: i32 = std::fs::read_to_string(&identifier_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let gone = nix::sys::signal::kill(nix::unistd::Pid::from_raw(identifier), None);
        assert_eq!(gone, Err(nix::errno::Errno::ESRCH));
    }

    /// When the server stops, the queued runs finish without a start and the worker ends.
    #[tokio::test]
    async fn the_stop_of_the_server_finishes_the_queued_runs() {
        let directory = testing::directory();
        let (state, stop) = testing::state(directory.path(), "queue-length = 4\n");
        let release = directory.path().join("release");
        let blocker = testing::run(directory.path(), "blocker", &script_holding_until(&release));
        let queued = testing::run(directory.path(), "queued", "exit 0\n");
        let worker = spawn(Arc::clone(&state), 0);
        enqueue(&state, &blocker);
        busy(&state.targets[0]).await;
        enqueue(&state, &queued);
        stop.send(true).unwrap();
        finished(&queued).await;
        assert_eq!(
            queued.snapshot().outcome,
            Some(Outcome {
                exit_code: None,
                stop: Some(Stop::Shutdown)
            })
        );
        // The blocker is stopped by the server too.
        finished(&blocker).await;
        assert_eq!(
            blocker.snapshot().outcome.unwrap().stop,
            Some(Stop::Shutdown)
        );
        tokio::time::timeout(WAIT, worker)
            .await
            .expect("the worker did not end")
            .unwrap();
        assert_eq!(
            output_lines(&queued),
            [
                "{\"record\":\"server-log\",\"text\":\"nanoflash-server: the server stops, the run did not start\"}",
                "{\"record\":\"server-result\",\"exit-code\":null,\"timed-out-by-server\":false,\"stopped-by\":\"shutdown\"}",
            ]
        );
        // A run that joins after the stop finishes at once.
        let late = testing::run(directory.path(), "late", "exit 0\n");
        enqueue(&state, &late);
        finished(&late).await;
        assert_eq!(late.snapshot().outcome.unwrap().stop, Some(Stop::Shutdown));
        assert_eq!(output_lines(&late).len(), 2);
    }
}
