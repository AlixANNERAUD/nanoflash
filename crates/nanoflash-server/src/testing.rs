//! Helpers of the unit tests.

use crate::configuration::{self, Configuration};
use crate::output::OutputFile;
use crate::run::{Parameters, Run};
use crate::state::{Counter, State};
use crate::store::Store;
use crate::worker::TargetQueue;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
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
        raw: false,
    }
}

/// The `nanoflash` command of the integration tests: it runs its image as a shell script.
pub fn fake_command() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-nanoflash")
}

/// The maximum output of the runs of [`run`].
pub const MAXIMUM_OUTPUT_SIZE: u64 = 1 << 20;

/// A queued run for the first target, in the directory `name` of `directory`, with the shell
/// script `script` as its image.
pub fn run(directory: &Path, name: &str, script: &str) -> Arc<Run> {
    run_with_maximum(directory, name, script, MAXIMUM_OUTPUT_SIZE)
}

/// [`run`] with the maximum output `maximum`.
pub fn run_with_maximum(directory: &Path, name: &str, script: &str, maximum: u64) -> Arc<Run> {
    let output = OutputFile {
        path: directory.join(name).join("output.ndjson"),
        maximum,
    };
    run_in(directory, name, script, output)
}

/// [`run`] with the output file `output`.
pub fn run_in(directory: &Path, name: &str, script: &str, output: OutputFile) -> Arc<Run> {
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
        output,
    )
    .unwrap()
}

/// A configuration with one target, `board-1`, and the fake command. `settings` are more
/// top-level fields.
pub fn configuration(settings: &str) -> Configuration {
    let boards = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nanoflash/tests/boards");
    let text = format!(
        "listen = \"127.0.0.1:0\"\nstate-directory = \"state\"\ncommand = {:?}\n{settings}\n[[target]]\nname = \"board-1\"\nmanifest = \"nano33ble.toml\"\nport = \"/dev/null\"\n",
        fake_command().display().to_string()
    );
    configuration::parse(&text, &boards).unwrap()
}

/// The state of a server with the configuration of [`configuration`], and the sender that stops
/// it.
pub fn state(directory: &Path, settings: &str) -> (Arc<State>, watch::Sender<bool>) {
    state_of(directory, configuration(settings))
}

/// [`state`] for the configuration `configuration`.
pub fn state_of(
    directory: &Path,
    configuration: Configuration,
) -> (Arc<State>, watch::Sender<bool>) {
    let targets = configuration
        .targets
        .iter()
        .map(|target| {
            TargetQueue::new(
                &target.name,
                configuration.queue_length,
                configuration.queue_wait,
            )
        })
        .collect();
    let runs_directory = directory.join("runs");
    std::fs::create_dir_all(&runs_directory).unwrap();
    let (stop, shutdown) = watch::channel(false);
    let state = State {
        configuration,
        targets,
        store: Store::default(),
        runs_directory,
        shutdown,
        running: Arc::new(Counter::default()),
        document: bytes::Bytes::new(),
    };
    (Arc::new(state), stop)
}
