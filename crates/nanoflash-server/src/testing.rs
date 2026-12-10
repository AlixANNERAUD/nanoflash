//! Helpers of the unit tests.

use crate::run::{Parameters, Run};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// A new empty directory in the target directory of Cargo, not in the temporary directory of the
/// system (which can be in memory).
pub fn directory() -> tempfile::TempDir {
    // The test program is at `<target>/<profile>/deps/<name>`.
    let base = std::env::current_exe()
        .ok()
        .and_then(|program| Some(program.parent()?.parent()?.join("unit-tests")))
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("unit-tests"));
    std::fs::create_dir_all(&base).unwrap();
    tempfile::tempdir_in(base).unwrap()
}

pub fn parameters() -> Parameters {
    Parameters {
        until: None,
        fail_on: Vec::new(),
        timeout: Duration::from_secs(5),
    }
}

/// A queued run for the first target, in the directory `name` of `directory`, with the shell
/// script `script` as its image.
pub fn run(directory: &Path, name: &str, script: &str) -> Arc<Run> {
    let directory = directory.join(name);
    std::fs::create_dir_all(&directory).unwrap();
    let image = directory.join("image.bin");
    std::fs::write(&image, script).unwrap();
    Run::create(
        Uuid::now_v7(),
        0,
        "client".to_string(),
        parameters(),
        directory.clone(),
        image,
        directory.join("output.ndjson"),
    )
    .unwrap()
}
