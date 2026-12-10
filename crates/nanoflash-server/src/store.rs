//! The runs that the server knows, in memory, and the deletion of the old ones.
//!
//! A finished run stays for `run-retention` after its end. When the finished runs are more than
//! `MAXIMUM_FINISHED_RUNS`, or when their output plus `FINISHED_RUN_COST` bytes for each run
//! passes `run-storage-size`, the oldest finished runs go first. A queued or running run is
//! never deleted. A run that left the store answers `404`, and the task that deletes it also
//! deletes its directory.

use crate::run::Run;
use crate::state::{State, lock};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

/// The most finished runs that the store keeps. A finished run with no output is a directory and
/// a file on the disk and a `Run` in memory, so the bytes of output alone do not bound them.
pub const MAXIMUM_FINISHED_RUNS: usize = 1024;

/// The bytes that each finished run adds to the size that `run-storage-size` limits, on top of
/// its output. It stands for the directory, the file and the block that the disk gives to a run
/// with a short output.
pub const FINISHED_RUN_COST: u64 = 4096;

/// The runs, by identifier. The identifiers are UUID version 7: they sort by creation time.
#[derive(Default)]
pub struct Store {
    runs: Mutex<BTreeMap<Uuid, Arc<Run>>>,
    /// Wakes the task that deletes old runs when a run of the store finishes.
    finished: Arc<Notify>,
}

impl Store {
    /// Add `run`. The store wakes the task that deletes old runs when the run finishes.
    pub fn insert(&self, run: Arc<Run>) {
        run.notify_on_finish(Arc::clone(&self.finished));
        lock(&self.runs).insert(run.identifier, run);
    }

    pub fn get(&self, identifier: Uuid) -> Option<Arc<Run>> {
        lock(&self.runs).get(&identifier).cloned()
    }

    /// Every run, the newest first.
    pub fn list(&self) -> Vec<Arc<Run>> {
        lock(&self.runs).values().rev().cloned().collect()
    }

    /// Wait until a run finishes. A run that finished since the last call ends the wait at once.
    pub async fn finished(&self) {
        self.finished.notified().await;
    }

    /// Take out of the store the finished runs that ended `retention` ago or earlier, as seen at
    /// `now`, then the oldest finished runs while the finished runs that stay are more than
    /// `MAXIMUM_FINISHED_RUNS`, or while their output plus `FINISHED_RUN_COST` bytes for each run
    /// is longer than `storage_size` bytes. Return the runs that left, and the moment the next
    /// finished run expires. The caller deletes the directories of the runs that left.
    pub fn sweep(
        &self,
        now: Instant,
        retention: Duration,
        storage_size: u64,
    ) -> (Vec<Arc<Run>>, Option<Instant>) {
        let mut runs = lock(&self.runs);
        // The finished runs, with the end of each: the oldest end first.
        let mut finished: Vec<(Instant, Uuid, u64)> = runs
            .values()
            .filter_map(|run| {
                // The cost of a run is its output and the fixed cost of its files.
                let cost = run.output_length().saturating_add(FINISHED_RUN_COST);
                Some((run.finished_instant()?, run.identifier, cost))
            })
            .collect();
        finished.sort();
        // A run expires at its end plus the retention. A time too far for the clock never
        // expires.
        let expiry = |end: Instant| end.checked_add(retention);
        let mut total: u64 = finished
            .iter()
            .fold(0, |total, &(_, _, cost)| total.saturating_add(cost));
        let mut count = finished.len();
        let mut doomed = Vec::new();
        let mut next = None;
        for &(end, identifier, cost) in &finished {
            let expired = expiry(end).is_some_and(|expiry| expiry <= now);
            if expired || total > storage_size || count > MAXIMUM_FINISHED_RUNS {
                total = total.saturating_sub(cost);
                count = count.saturating_sub(1);
                doomed.push(identifier);
            } else if next.is_none() {
                // The runs are in the order of their end, so the first one that stays expires
                // first.
                next = expiry(end);
            }
        }
        let removed = doomed
            .iter()
            .filter_map(|identifier| runs.remove(identifier))
            .collect();
        (removed, next)
    }
}

/// Start the task that deletes old runs: it takes out of the store the runs that
/// `run-retention` and `run-storage-size` give up, deletes their directories one at a time, then
/// waits for the next expiry, for a run that finishes, or for the stop of the server.
pub fn spawn_sweeper(state: Arc<State>) -> JoinHandle<()> {
    tokio::spawn(sweep(state))
}

async fn sweep(state: Arc<State>) {
    let retention = state.configuration.run_retention;
    let storage_size = state.configuration.run_storage_size;
    let mut shutdown = state.shutdown.clone();
    loop {
        let (removed, next) = state.store.sweep(Instant::now(), retention, storage_size);
        for run in removed {
            // Not `remove_dir_all` of the standard library: it blocks the thread of the runtime.
            if let Err(error) = tokio::fs::remove_dir_all(&run.directory).await
                && error.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!(
                    "run {}: cannot delete {}: {error}",
                    run.identifier,
                    run.directory.display()
                );
            }
        }
        // A run that finishes before the wait leaves a permit: the wait ends at once.
        let expiry = async {
            match next {
                Some(next) => tokio::time::sleep_until(next).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = crate::job::stopping(&mut shutdown) => return,
            () = state.store.finished() => {}
            () = expiry => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::Outcome;
    use crate::testing;

    const OUTCOME: Outcome = Outcome {
        exit_code: Some(0),
        stop: None,
    };

    /// A run with `length` bytes of output. It is finished when `finished` is true.
    fn run_of(directory: &std::path::Path, name: &str, length: usize, finished: bool) -> Arc<Run> {
        let run = testing::run(directory, name, "exit 0\n");
        // Lines of 100 bytes, and one shorter line for the rest.
        let mut left = length;
        while left > 0 {
            let size = left.min(100);
            let mut line = vec![b'x'; size - 1];
            line.push(b'\n');
            run.append(&line);
            left -= size;
        }
        if finished {
            run.finish(OUTCOME);
        }
        run
    }

    fn identifiers(runs: &[Arc<Run>]) -> Vec<Uuid> {
        runs.iter().map(|run| run.identifier).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn expired_runs_are_removed() {
        let directory = testing::directory();
        let store = Store::default();
        let run = run_of(directory.path(), "run", 100, true);
        let end = run.finished_instant().unwrap();
        store.insert(Arc::clone(&run));
        let retention = Duration::from_secs(1);
        let (removed, next) = store.sweep(end + Duration::from_millis(999), retention, u64::MAX);
        assert!(removed.is_empty());
        assert_eq!(next, Some(end + retention));
        assert!(store.get(run.identifier).is_some());
        let (removed, next) = store.sweep(end + retention, retention, u64::MAX);
        assert_eq!(identifiers(&removed), [run.identifier]);
        assert_eq!(next, None);
        assert!(store.get(run.identifier).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn the_oldest_finished_runs_go_first_past_the_storage_size() {
        let directory = testing::directory();
        let store = Store::default();
        let mut runs = Vec::new();
        for index in 0..3 {
            let run = run_of(directory.path(), &format!("run-{index}"), 600, true);
            store.insert(Arc::clone(&run));
            runs.push(run);
            tokio::time::advance(Duration::from_millis(10)).await;
        }
        // Each finished run counts 600 bytes of output and `FINISHED_RUN_COST` bytes: two runs are
        // over the size, one run is under it.
        let size = FINISHED_RUN_COST + 1024;
        let (removed, next) = store.sweep(Instant::now(), Duration::from_secs(3600), size);
        assert_eq!(identifiers(&removed), identifiers(&runs[..2]));
        assert_eq!(
            next,
            Some(runs[2].finished_instant().unwrap() + Duration::from_secs(3600))
        );
        assert!(store.get(runs[2].identifier).is_some());
        // One run is under the size: nothing more goes.
        let (removed, _) = store.sweep(Instant::now(), Duration::from_secs(3600), size);
        assert!(removed.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn the_oldest_finished_runs_go_first_past_the_count() {
        let directory = testing::directory();
        let store = Store::default();
        let extra = 5;
        let mut runs = Vec::new();
        for index in 0..MAXIMUM_FINISHED_RUNS + extra {
            let run = run_of(directory.path(), &format!("run-{index}"), 0, true);
            store.insert(Arc::clone(&run));
            runs.push(run);
            tokio::time::advance(Duration::from_millis(1)).await;
        }
        // The retention and the size do not remove any run: only the count does.
        let (removed, next) = store.sweep(Instant::now(), Duration::from_secs(3600), u64::MAX);
        assert_eq!(identifiers(&removed), identifiers(&runs[..extra]));
        assert!(next.is_some());
        assert_eq!(store.list().len(), MAXIMUM_FINISHED_RUNS);
        let (removed, _) = store.sweep(Instant::now(), Duration::from_secs(3600), u64::MAX);
        assert!(removed.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn the_active_runs_do_not_count_toward_the_finished_count() {
        let directory = testing::directory();
        let store = Store::default();
        let queued = run_of(directory.path(), "queued", 0, false);
        store.insert(Arc::clone(&queued));
        for index in 0..MAXIMUM_FINISHED_RUNS {
            let run = run_of(directory.path(), &format!("run-{index}"), 0, true);
            store.insert(run);
            tokio::time::advance(Duration::from_millis(1)).await;
        }
        let (removed, _) = store.sweep(Instant::now(), Duration::from_secs(3600), u64::MAX);
        assert!(removed.is_empty());
        assert!(store.get(queued.identifier).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn each_finished_run_costs_a_fixed_size_without_output() {
        let directory = testing::directory();
        let store = Store::default();
        let mut runs = Vec::new();
        for index in 0..3 {
            // No output: only the fixed cost counts.
            let run = run_of(directory.path(), &format!("run-{index}"), 0, true);
            store.insert(Arc::clone(&run));
            runs.push(run);
            tokio::time::advance(Duration::from_millis(10)).await;
        }
        // Room for two runs and a part of the third.
        let size = 2 * FINISHED_RUN_COST + FINISHED_RUN_COST / 2;
        let (removed, _) = store.sweep(Instant::now(), Duration::from_secs(3600), size);
        assert_eq!(identifiers(&removed), identifiers(&runs[..1]));
        assert_eq!(store.list().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn active_runs_are_never_removed() {
        let directory = testing::directory();
        let store = Store::default();
        let queued = run_of(directory.path(), "queued", 10 * 1024, false);
        let running = run_of(directory.path(), "running", 10 * 1024, false);
        running.start().unwrap();
        store.insert(Arc::clone(&queued));
        store.insert(Arc::clone(&running));
        tokio::time::advance(Duration::from_secs(10_000)).await;
        let (removed, next) = store.sweep(Instant::now(), Duration::from_secs(1), 1024);
        assert!(removed.is_empty());
        assert_eq!(next, None);
        assert_eq!(store.list().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_finish_wakes_the_wait() {
        let directory = testing::directory();
        let store = Store::default();
        let run = run_of(directory.path(), "run", 100, false);
        store.insert(Arc::clone(&run));
        assert!(
            tokio::time::timeout(Duration::from_secs(1), store.finished())
                .await
                .is_err()
        );
        run.finish(OUTCOME);
        tokio::time::timeout(Duration::from_secs(1), store.finished())
            .await
            .expect("the finish did not wake the wait");
        // A run that is finished when it joins wakes the wait too.
        let done = run_of(directory.path(), "done", 100, true);
        store.insert(done);
        tokio::time::timeout(Duration::from_secs(1), store.finished())
            .await
            .expect("a finished run did not wake the wait");
    }

    #[test]
    fn the_newest_run_is_first() {
        let directory = testing::directory();
        let store = Store::default();
        let runs: Vec<_> = (0..5)
            .map(|index| testing::run(directory.path(), &format!("run-{index}"), "exit 0\n"))
            .collect();
        for run in &runs {
            store.insert(Arc::clone(run));
        }
        let listed: Vec<Uuid> = store.list().iter().map(|run| run.identifier).collect();
        let expected: Vec<Uuid> = runs.iter().rev().map(|run| run.identifier).collect();
        assert_eq!(listed, expected);
        assert!(store.get(runs[2].identifier).is_some());
        assert!(store.get(Uuid::now_v7()).is_none());
    }
}
