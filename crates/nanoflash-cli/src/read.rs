//! `nanoflash read`: reading the flash of a device into a file.

use crate::ProgressFormat;
use crate::device::{Connection, Operation, Reporter, board_filters, connect, progress_format};
use crate::output::{self, Failure};
use crate::source::{self, FileSource};
use nanoflash::Error;
use nanoflash::backend::{BackendOptions, Region};
use nanoflash::flash::{ReadHooks, ReadOptions, ReadRange, ReadReport, read};
use nanoflash::quantity;
use nanoflash::transport::PortProvider;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

pub struct ReadArguments<'a> {
    pub board: &'a Path,
    pub port: Option<&'a str>,
    pub board_identifier: Option<&'a str>,
    pub partition: Option<&'a str>,
    pub address: Option<&'a str>,
    pub size: Option<&'a str>,
    pub output: &'a Path,
    pub force: bool,
    pub baud_rate: Option<u32>,
    pub progress: Option<ProgressFormat>,
    pub json: bool,
    pub record: Option<&'a Path>,
    pub replay: Option<&'a Path>,
}

/// The temporary file next to the output that holds the bytes until the read is complete.
struct TemporaryOutput {
    file: NamedTempFile,
}

impl nanoflash::backend::ReadSink for TemporaryOutput {
    fn write(&mut self, _offset: u64, chunk: &[u8]) -> Result<(), String> {
        self.file
            .write_all(chunk)
            .map_err(|error| error.to_string())
    }
}

struct ReadOperation {
    manifest: nanoflash::manifest::Manifest,
    source: FileSource,
    options: ReadOptions,
    progress: ProgressFormat,
    output: TemporaryOutput,
}

impl Operation for ReadOperation {
    type Output = (ReadReport, TemporaryOutput);

    async fn run<P: PortProvider>(
        mut self,
        port: P::Port,
        provider: &mut P,
    ) -> Result<(ReadReport, TemporaryOutput), Error> {
        let mut reporter = Reporter::new(self.progress);
        let report = read(
            &self.manifest,
            port,
            provider,
            ReadHooks {
                source: &mut self.source,
                progress: &mut reporter,
                sink: &mut self.output,
            },
            &self.options,
        )
        .await?;
        Ok((report, self.output))
    }
}

/// The range of the arguments: a partition, an address and a size, or the whole flash.
fn range(arguments: &ReadArguments<'_>) -> Result<ReadRange, Failure> {
    let quantity = |name: &str, text: &str| {
        quantity::parse(text).map_err(|error| Failure::Input(format!("bad --{name}: {error}")))
    };
    Ok(
        match (arguments.partition, arguments.address, arguments.size) {
            (Some(name), _, _) => ReadRange::Partition(name.to_string()),
            (None, Some(address), Some(size)) => ReadRange::Region(Region {
                offset: quantity("address", address)?,
                size: quantity("size", size)?,
            }),
            (None, _, _) => ReadRange::Flash,
        },
    )
}

/// The directory that holds `output`: the temporary file goes there, so that renaming it stays on
/// one file system.
fn directory_of(output: &Path) -> PathBuf {
    match output.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// A new temporary file in `directory`. It gets the permissions a new file gets (the creation
/// mode 0o666 less the umask), not the 0o600 that `tempfile` gives by default.
fn temporary_file(directory: &Path) -> std::io::Result<NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(directory)
}

fn exists_failure(output: &Path) -> Failure {
    Failure::Input(format!(
        "{} exists: choose another --output, or pass --force to replace it",
        output.display()
    ))
}

pub fn read_command(arguments: &ReadArguments<'_>) -> Result<String, Failure> {
    let range = range(arguments)?;
    // A file that exists is not replaced, and nothing is sent to the device first.
    if !arguments.force && arguments.output.exists() {
        return Err(exists_failure(arguments.output));
    }
    let (manifest, source) = source::load_manifest(arguments.board)?;
    let file = temporary_file(&directory_of(arguments.output)).map_err(|error| {
        Failure::Input(format!(
            "cannot write next to {}: {error}",
            arguments.output.display()
        ))
    })?;
    let connection = Connection {
        port: arguments.port,
        replay: arguments.replay,
        record: arguments.record,
        filters: board_filters(&manifest, arguments.board_identifier),
    };
    let (report, output) = connect(
        &connection,
        ReadOperation {
            manifest,
            source,
            options: ReadOptions {
                board_identifier: arguments.board_identifier.map(String::from),
                range,
                backend: BackendOptions {
                    baud_rate: arguments.baud_rate,
                    ..BackendOptions::default()
                },
            },
            progress: progress_format(arguments.progress, arguments.json),
            output: TemporaryOutput { file },
        },
    )?;
    finish(report, output, arguments)
}

/// Checks that the temporary file holds the whole range, then moves it to its place.
fn finish(
    report: ReadReport,
    output: TemporaryOutput,
    arguments: &ReadArguments<'_>,
) -> Result<String, Failure> {
    let TemporaryOutput { mut file } = output;
    let destination = arguments.output;
    let cannot = |error: &dyn std::fmt::Display| {
        Failure::Input(format!("cannot write {}: {error}", destination.display()))
    };
    file.flush().map_err(|error| cannot(&error))?;
    let written = file
        .as_file()
        .metadata()
        .map_err(|error| cannot(&error))?
        .len();
    if written != report.size {
        return Err(cannot(&format!(
            "the file has {written} bytes instead of {}",
            report.size
        )));
    }
    file.as_file().sync_all().map_err(|error| cannot(&error))?;
    let persisted: Result<File, _> = if arguments.force {
        file.persist(destination).map_err(|error| error.error)
    } else {
        file.persist_noclobber(destination)
            .map_err(|error| error.error)
    };
    match persisted {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(exists_failure(destination));
        }
        Err(error) => return Err(cannot(&error)),
    }
    let file = destination.display().to_string();
    if arguments.json {
        return Ok(output::read_json(&report, &file));
    }
    output::print_warnings(&report.warnings);
    let what = match &report.partition {
        Some(name) => format!("partition \"{name}\""),
        None => "flash".to_string(),
    };
    Ok(format!(
        "read {what} {:#x}..{:#x} ({}) of {} ({}) to {file}\n",
        report.offset,
        report.offset.saturating_add(report.size),
        quantity::format(report.size),
        report.board,
        report.chip.chip,
    ))
}
