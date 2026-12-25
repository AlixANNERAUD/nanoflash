//! `nanoflash read`: reading the flash of a device into a file.

use crate::ProgressFormat;
use crate::arguments::ReadArguments;
use crate::board::BoardChoice;
use crate::device::{Connection, Operation, Reporter, board_filters, connect, progress_format};
use crate::output::{self, Failure};
use crate::source::{self, FileSource};
use nanoflash::Error;
use nanoflash::backend::{BackendOptions, Region};
use nanoflash::flash::{ReadHooks, ReadOptions, ReadRange, ReadReport, read, read_usb};
use nanoflash::quantity;
use nanoflash::transport::{PortProvider, UsbProvider};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use tempfile::NamedTempFile;

/// What the sink says when a signal asked to stop, so that the command can tell it from a
/// failure of the disk.
const INTERRUPTED: &str = "interrupted by a signal";

/// The flag that the handler of Ctrl-C (and of the termination signals) sets. One handler for the
/// process: `ctrlc` refuses a second one.
fn signal_flag() -> Result<Arc<AtomicBool>, Failure> {
    static FLAG: OnceLock<Result<Arc<AtomicBool>, String>> = OnceLock::new();
    FLAG.get_or_init(|| {
        let flag = Arc::new(AtomicBool::new(false));
        let handler = Arc::clone(&flag);
        ctrlc::set_handler(move || handler.store(true, Ordering::SeqCst))
            .map(|()| flag)
            .map_err(|error| error.to_string())
    })
    .clone()
    .map_err(|error| Failure::Input(format!("cannot handle Ctrl-C: {error}")))
}

/// The temporary file next to the output that holds the bytes until the read is complete.
struct TemporaryOutput {
    file: NamedTempFile,
    /// Set by a signal. Checked at every chunk, which is at most one page or block of the
    /// device, so the read stops soon and the error path removes the file.
    interrupted: Arc<AtomicBool>,
}

impl nanoflash::backend::ReadSink for TemporaryOutput {
    fn write(&mut self, _offset: u64, chunk: &[u8]) -> Result<(), String> {
        if self.interrupted.load(Ordering::SeqCst) {
            return Err(INTERRUPTED.to_string());
        }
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

impl crate::usb::UsbOperation for ReadOperation {
    type Output = (ReadReport, TemporaryOutput);

    async fn run<U: UsbProvider>(
        mut self,
        device: U::Device,
        provider: &mut U,
    ) -> Result<(ReadReport, TemporaryOutput), Error> {
        let mut reporter = Reporter::new(self.progress);
        let report = read_usb(
            &self.manifest,
            device,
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
fn range(arguments: &ReadArguments) -> Result<ReadRange, Failure> {
    let quantity = |name: &str, text: &str| {
        quantity::parse(text).map_err(|error| Failure::Input(format!("bad --{name}: {error}")))
    };
    Ok(
        match (
            arguments.partition.as_deref(),
            arguments.address.as_deref(),
            arguments.size.as_deref(),
        ) {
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
/// mode 0o666 less the umask), not the 0o600 that `tempfile` gives by default. Its name starts
/// with `.nanoflash-read-`, so that a file left by a killed process is easy to recognise.
fn temporary_file(directory: &Path) -> std::io::Result<NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".nanoflash-read-");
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

/// Checks the output before the device is touched, so that a refusal does not come after the whole
/// read. `symlink_metadata` does not follow a symbolic link: a link that points nowhere exists
/// for it. A directory is refused whatever `--force` says, and so is a link to one. An existing
/// file or link is refused without `--force`.
fn check_output(output: &Path, force: bool) -> Result<(), Failure> {
    let metadata = match fs::symlink_metadata(output) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(Failure::Input(format!(
                "cannot look at {}: {error}",
                output.display()
            )));
        }
    };
    let is_directory = if metadata.file_type().is_symlink() {
        fs::metadata(output).is_ok_and(|target| target.is_dir())
    } else {
        metadata.is_dir()
    };
    if is_directory {
        return Err(Failure::Input(format!(
            "{} is a directory: choose a file for --output",
            output.display()
        )));
    }
    if force {
        Ok(())
    } else {
        Err(exists_failure(output))
    }
}

pub fn read_command(arguments: &ReadArguments, choice: &BoardChoice) -> Result<String, Failure> {
    let flag = signal_flag()?;
    read_with_flag(arguments, choice, &flag)
}

/// [`read_command`] with the flag that a signal sets, which the tests set themselves.
fn read_with_flag(
    arguments: &ReadArguments,
    choice: &BoardChoice,
    interrupted: &Arc<AtomicBool>,
) -> Result<String, Failure> {
    let board_identifier = choice.board_identifier.as_deref();
    let (port, usb_device) = (arguments.port.as_deref(), arguments.usb_device.as_deref());
    let replay = arguments.replay.as_deref();
    let (record, json) = (
        arguments.reporting.record.as_deref(),
        arguments.reporting.json,
    );
    let range = range(arguments)?;
    // A file that exists is not replaced, and nothing is sent to the device first.
    check_output(&arguments.output, arguments.force)?;
    let (manifest, source) = source::load_manifest(&choice.manifest)?;
    crate::volume::refuse_for_uf2(&manifest, board_identifier, "read")?;
    let file = temporary_file(&directory_of(&arguments.output)).map_err(|error| {
        Failure::Input(format!(
            "cannot write next to {}: {error}",
            arguments.output.display()
        ))
    })?;
    crate::usb::refuse_mixed_unless_serial(&manifest, board_identifier, port, usb_device, replay)?;
    let usb = crate::usb::is_usb_flash(&manifest, board_identifier);
    if usb && port.is_some() {
        return Err(Failure::Input(
            "a board with the protocol dfu, picoboot or flip has no serial port: use --usb-device"
                .to_string(),
        ));
    }
    if usb && (arguments.baud_rate.is_some() || arguments.no_stub) {
        return Err(Failure::Input(
            "--baud-rate and --no-stub do not apply to a board with the protocol dfu, picoboot or flip: its device is a USB device"
                .to_string(),
        ));
    }
    if !usb && usb_device.is_some() {
        return Err(Failure::Input(
            "--usb-device is for a board with the protocol dfu, picoboot or flip".to_string(),
        ));
    }
    crate::usb::check_replay(replay, usb)?;
    let operation = ReadOperation {
        options: ReadOptions {
            board_identifier: board_identifier.map(String::from),
            range,
            backend: BackendOptions {
                baud_rate: arguments.baud_rate,
                no_stub: arguments.no_stub,
                ..BackendOptions::default()
            },
        },
        progress: progress_format(arguments.reporting.progress, json),
        output: TemporaryOutput {
            file,
            interrupted: Arc::clone(interrupted),
        },
        source,
        manifest,
    };
    let result = if usb {
        crate::usb::connect(
            &crate::usb::UsbConnection {
                device: usb_device,
                replay,
                record,
                filters: board_filters(&operation.manifest, board_identifier),
            },
            operation,
        )
    } else {
        connect(
            &Connection {
                port,
                replay,
                record,
                filters: board_filters(&operation.manifest, board_identifier),
            },
            operation,
        )
    };
    let (report, output) = result.map_err(|failure| match failure {
        // The file is dropped with the operation: no part of the flash stays on the disk.
        Failure::Error(Error::ReadOutput { message, .. }) if message == INTERRUPTED => {
            interruption()
        }
        other => other,
    })?;
    finish(report, output, arguments)
}

fn interruption() -> Failure {
    Failure::Interrupted("the read was interrupted by a signal: no file was written".to_string())
}

/// Checks that the temporary file holds the whole range, then moves it to its place.
fn finish(
    report: ReadReport,
    output: TemporaryOutput,
    arguments: &ReadArguments,
) -> Result<String, Failure> {
    let TemporaryOutput {
        mut file,
        interrupted,
    } = output;
    if interrupted.load(Ordering::SeqCst) {
        return Err(interruption());
    }
    let destination = arguments.output.as_path();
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
    if arguments.reporting.json {
        return Ok(output::read_json(&report, &file));
    }
    output::print_warnings(&report.warnings, Some(report.chip.protocol));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arguments::Reporting;

    fn fixture(relative: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../nanoflash/tests")
            .join(relative)
    }

    /// A scratch directory under `target`, removed when dropped.
    fn scratch() -> tempfile::TempDir {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch");
        fs::create_dir_all(&parent).expect("the scratch directory can be created");
        tempfile::tempdir_in(parent).expect("a scratch directory can be created")
    }

    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The arguments to read a range of the emulated SAMD21 over its recorded transcript, and
    /// the board they choose.
    fn arguments(
        board: &Path,
        transcript: &Path,
        output: &Path,
        force: bool,
    ) -> (ReadArguments, BoardChoice) {
        let arguments = ReadArguments {
            board: Some(board.to_path_buf()),
            port: None,
            usb_device: None,
            board_identifier: None,
            partition: None,
            address: Some("0x1fc0".to_string()),
            size: Some("0x100".to_string()),
            output: output.to_path_buf(),
            force,
            baud_rate: None,
            no_stub: false,
            reporting: Reporting {
                progress: Some(ProgressFormat::Quiet),
                json: false,
                record: None,
            },
            replay: Some(transcript.to_path_buf()),
        };
        let choice = BoardChoice {
            manifest: board.to_path_buf(),
            board_identifier: None,
        };
        (arguments, choice)
    }

    #[test]
    fn a_signal_stops_the_read_and_removes_the_file() {
        let directory = scratch();
        let output = directory.path().join("flash.bin");
        let board = fixture("boards/samd21-emulated.toml");
        let transcript = fixture("transcripts/samba/recorded/emulator-samd21-read.transcript");
        let interrupted = Arc::new(AtomicBool::new(true));
        let (arguments, choice) = arguments(&board, &transcript, &output, false);
        let failure = read_with_flag(&arguments, &choice, &interrupted).unwrap_err();
        assert!(matches!(failure, Failure::Interrupted(_)), "{failure:?}");
        assert_eq!(failure.code(), 6);
        assert!(failure.human().contains("no file was written"));
        // The temporary file is gone and the output was never made.
        assert!(names(directory.path()).is_empty());
        // The same read goes through when no signal came.
        let interrupted = Arc::new(AtomicBool::new(false));
        read_with_flag(&arguments, &choice, &interrupted).unwrap();
        assert_eq!(names(directory.path()), ["flash.bin"]);
    }

    #[test]
    fn the_sink_checks_the_flag_at_every_chunk() {
        use nanoflash::backend::ReadSink as _;
        let directory = scratch();
        let interrupted = Arc::new(AtomicBool::new(false));
        let mut output = TemporaryOutput {
            file: temporary_file(directory.path()).unwrap(),
            interrupted: Arc::clone(&interrupted),
        };
        output.write(0, &[1, 2, 3]).unwrap();
        interrupted.store(true, Ordering::SeqCst);
        assert_eq!(output.write(3, &[4]), Err(INTERRUPTED.to_string()));
    }

    #[test]
    fn the_output_is_checked_before_the_device_is_touched() {
        let directory = scratch();
        let file = directory.path().join("file.bin");
        let folder = directory.path().join("folder");
        fs::create_dir(&folder).unwrap();
        // A new name passes with and without --force.
        assert!(check_output(&file, false).is_ok());
        assert!(check_output(&file, true).is_ok());
        fs::write(&file, b"old").unwrap();
        assert!(check_output(&file, false).is_err());
        assert!(check_output(&file, true).is_ok());
        // A directory is refused whatever --force says.
        for force in [false, true] {
            let failure = check_output(&folder, force).unwrap_err();
            assert!(
                failure.human().contains("is a directory"),
                "{}",
                failure.human()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_checked_where_they_stand() {
        use std::os::unix::fs::symlink;
        let directory = scratch();
        let dangling = directory.path().join("dangling.bin");
        symlink(directory.path().join("nowhere"), &dangling).unwrap();
        // The link exists, though its target does not: refused without --force.
        let failure = check_output(&dangling, false).unwrap_err();
        assert!(failure.human().contains("--force"), "{}", failure.human());
        assert!(check_output(&dangling, true).is_ok());
        // A link to a directory is a directory.
        let folder = directory.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let to_folder = directory.path().join("to-folder");
        symlink(&folder, &to_folder).unwrap();
        for force in [false, true] {
            assert!(check_output(&to_folder, force).is_err());
        }
    }
}
