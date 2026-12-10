//! The runs that the server knows, in memory.

use crate::run::Run;
use crate::state::lock;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// The runs, by identifier. The identifiers are UUID version 7: they sort by creation time.
#[derive(Default)]
pub struct Store {
    runs: Mutex<BTreeMap<Uuid, Arc<Run>>>,
}

// The handlers of the runs, in a later change, use `get` and `list`.
#[allow(dead_code)]
impl Store {
    pub fn insert(&self, run: Arc<Run>) {
        lock(&self.runs).insert(run.identifier, run);
    }

    pub fn get(&self, identifier: Uuid) -> Option<Arc<Run>> {
        lock(&self.runs).get(&identifier).cloned()
    }

    /// Every run, the newest first.
    pub fn list(&self) -> Vec<Arc<Run>> {
        lock(&self.runs).values().rev().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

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
