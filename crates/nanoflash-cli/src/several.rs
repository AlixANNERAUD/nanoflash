//! `nanoflash flash` for several boards: each serial port has its own thread, its own checks and
//! its own result, so that the failure of one board does not stop the others.
//!
//! A reset makes some boards leave the bus and come back. Nothing proves which port is then theirs,
//! so a board that leaves the bus fails and no session opens a port again. A board whose reset
//! changes the USB identity always leaves the bus, so the command refuses it.

use crate::ProgressFormat;
use crate::arguments::FlashArguments;
use crate::device::{Connection, Operation, Reporter, connect, drive, flash_text, stderr_line};
use crate::output::{self, Failure};
use crate::source::FileSource;
use nanoflash::Error;
use nanoflash::flash::{FlashOptions, FlashReport, Hooks, flash};
use nanoflash::manifest::{Board, Manifest, Protocol, ResetSequence};
use nanoflash::native::NativeSerialPort;
use nanoflash::transport::{DeviceFilter, Duration, PortProvider, TransportError};
use serde_json::{Value, json};
use std::io::Write as _;
use std::path::PathBuf;

/// The baud rate a port is opened at, as for one board.
const OPEN_BAUD_RATE: u32 = 115_200;

/// Whether `flash` is asked to flash several boards.
pub(crate) fn is_several(arguments: &FlashArguments) -> bool {
    arguments.port.len() > 1 || arguments.replay.len() > 1
}

/// Where one board is.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    /// A serial port.
    Port(String),
    /// A recorded session in place of a port.
    Replay(PathBuf),
}

impl Target {
    fn label(&self) -> String {
        match self {
            Target::Port(path) => path.clone(),
            Target::Replay(file) => file.display().to_string(),
        }
    }
}

fn input(message: String) -> Failure {
    Failure::Input(message)
}

/// Refuses a manifest with a board that cannot be flashed next to others.
fn refuse_unsuited(manifest: &Manifest, board_identifier: Option<&str>) -> Result<(), Failure> {
    let boards = manifest
        .boards
        .iter()
        .filter(|board| board_identifier.is_none_or(|identifier| board.identifier == identifier));
    for board in boards {
        if let Some(reason) = unsuited(board) {
            return Err(input(format!(
                "the board \"{}\" cannot be flashed together with others: {reason}; flash one board at a time",
                board.identifier
            )));
        }
    }
    Ok(())
}

/// Why `board` cannot be flashed next to other boards, or `None` when it can.
fn unsuited(board: &Board) -> Option<&'static str> {
    let touches = matches!(
        board.reset,
        Some(ResetSequence::Touch1200 | ResetSequence::Uf2Touch1200)
    );
    match board.protocol {
        Protocol::Espressif | Protocol::Stk500v1 | Protocol::Stk500v2 if !touches => None,
        Protocol::Samba | Protocol::Avr109 if board.reset == Some(ResetSequence::None) => None,
        Protocol::Espressif
        | Protocol::Stk500v1
        | Protocol::Stk500v2
        | Protocol::Samba
        | Protocol::Avr109 => Some(
            "its reset at 1200 baud starts a bootloader with another USB identity, which nanoflash cannot tell from the one of another board",
        ),
        _ => Some("it has no serial port"),
    }
}

/// The path that two names of the same port share. macOS gives each serial device two names,
/// `/dev/cu.X` and `/dev/tty.X`: both become `/dev/cu.X`.
fn canonical(path: &str) -> PathBuf {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    match path
        .to_str()
        .and_then(|path| path.strip_prefix("/dev/tty."))
    {
        Some(name) => PathBuf::from(format!("/dev/cu.{name}")),
        None => path,
    }
}

/// The ports to flash: the ones asked for, each once.
fn serial_targets(asked: &[String]) -> Result<Vec<Target>, Failure> {
    let mut seen: Vec<PathBuf> = Vec::new();
    for path in asked {
        let port = canonical(path);
        if seen.contains(&port) {
            return Err(input(format!("the port {path} is given twice")));
        }
        seen.push(port);
    }
    Ok(asked.iter().cloned().map(Target::Port).collect())
}

/// Opens no port again: among several boards, nothing proves which port belongs to the board that
/// left the bus.
struct NoReopen;

impl PortProvider for NoReopen {
    type Port = NativeSerialPort;

    async fn open(
        &mut self,
        _filter: &DeviceFilter,
        _baud_rate: u32,
        _timeout: Duration,
    ) -> Result<NativeSerialPort, TransportError> {
        Err(TransportError::Io {
            message: "the board left the bus, and nanoflash cannot tell it from the other boards: flash it alone".to_string(),
        })
    }
}

/// The flash of one board, over an open port.
struct BoardOperation<'a> {
    manifest: &'a Manifest,
    source: FileSource,
    options: &'a FlashOptions,
    reporter: Reporter,
}

impl Operation for BoardOperation<'_> {
    type Output = FlashReport;

    async fn run<P: PortProvider>(
        mut self,
        port: P::Port,
        provider: &mut P,
    ) -> Result<FlashReport, Error> {
        flash(
            self.manifest,
            port,
            provider,
            Hooks {
                source: &mut self.source,
                verifier: &mut (),
                progress: &mut self.reporter,
            },
            self.options,
        )
        .await
    }
}

fn flash_target(target: &Target, operation: BoardOperation<'_>) -> Result<FlashReport, Failure> {
    match target {
        Target::Replay(file) => connect(
            &Connection {
                port: None,
                replay: Some(file),
                record: None,
                filters: Vec::new(),
            },
            operation,
        ),
        Target::Port(path) => {
            let port = NativeSerialPort::open(path, OPEN_BAUD_RATE)
                .map_err(|error| Failure::Error(error.into()))?;
            drive(operation, port, NoReopen, None, |_| Ok(()))
        }
    }
}

pub(crate) fn flash_command(
    arguments: &FlashArguments,
    manifest: &Manifest,
    source: &FileSource,
    board_identifier: Option<&str>,
    progress: ProgressFormat,
) -> Result<String, Failure> {
    if arguments.usb_device.is_some()
        || arguments.volume.is_some()
        || arguments.reporting.record.is_some()
    {
        return Err(input(
            "--usb-device, --volume and --record are for one board: give one --port".to_string(),
        ));
    }
    refuse_unsuited(manifest, board_identifier)?;
    let targets = if arguments.replay.is_empty() {
        serial_targets(&arguments.port)?
    } else {
        arguments
            .replay
            .iter()
            .cloned()
            .map(Target::Replay)
            .collect()
    };
    let options = crate::device::flash_options(
        board_identifier,
        arguments.erase_all,
        arguments.no_verify,
        arguments.baud_rate,
    );
    let json = arguments.reporting.json;
    let results: Vec<(String, Result<FlashReport, Failure>)> = std::thread::scope(|scope| {
        let threads: Vec<_> = targets
            .iter()
            .map(|target| {
                let label = target.label();
                let operation = BoardOperation {
                    manifest,
                    source: FileSource {
                        directory: source.directory.clone(),
                        scratch: source.scratch.clone(),
                    },
                    options: &options,
                    reporter: Reporter::for_port(progress, &label),
                };
                let port = label.clone();
                let thread = scope.spawn(move || {
                    let result = flash_target(target, operation);
                    announce(&port, &result, progress, json);
                    result
                });
                (label, thread)
            })
            .collect();
        threads
            .into_iter()
            .map(|(label, thread)| {
                let result = thread.join().unwrap_or_else(|_| {
                    let result = Err(input(
                        "the flash of this board stopped unexpectedly".to_string(),
                    ));
                    announce(&label, &result, progress, json);
                    result
                });
                (label, result)
            })
            .collect()
    });
    let code = results
        .iter()
        .filter_map(|(_, result)| result.as_ref().err())
        .map(Failure::code)
        .max();
    let output = if json {
        json_document(&results)
    } else {
        summary(&results)
    };
    match code {
        None => Ok(output),
        Some(code) => Err(Failure::Boards { output, code }),
    }
}

/// The JSON document: `ok` when every board passed, and one entry for each board.
fn json_document(results: &[(String, Result<FlashReport, Failure>)]) -> String {
    let boards: Vec<Value> = results
        .iter()
        .map(|(port, result)| match result {
            Ok(report) => json!({"port": port, "ok": true, "report": output::flash_value(report)}),
            Err(failure) => json!({"port": port, "ok": false, "errors": failure.objects()}),
        })
        .collect();
    let ok = results.iter().all(|(_, result)| result.is_ok());
    output::render(&json!({"ok": ok, "boards": boards}))
}

/// Prints the result of the board on `port` when its session ends, so that it stays visible when
/// another session takes long or a signal stops the command. A closed output loses these lines
/// only: the summary, the document and the exit code follow.
fn announce(
    port: &str,
    result: &Result<FlashReport, Failure>,
    progress: ProgressFormat,
    json: bool,
) {
    let lines = matches!(progress, ProgressFormat::Json);
    if lines {
        let (stage, warnings, errors) = match result {
            Ok(report) => (
                "done",
                output::flash_value(report)["warnings"].take(),
                Vec::new(),
            ),
            Err(failure) => ("failed", json!([]), failure.objects()),
        };
        Reporter::for_port(progress, port)
            .json_line(json!({"stage": stage, "warnings": warnings, "errors": errors}));
    }
    match result {
        Ok(report) if !json => {
            if !lines {
                for warning in &report.warnings {
                    stderr_line(&format!("{port}: warning: {warning}"));
                }
            }
            let block = named(port, &flash_text(report));
            let _ = std::io::stdout().lock().write_all(block.as_bytes());
        }
        _ if lines => {}
        Ok(_) => stderr_line(&format!("{port}: done")),
        Err(failure) => {
            for message in failure.messages() {
                stderr_line(&format!("{port}: error: {message}"));
            }
        }
    }
}

/// `text` with the port in front of each line.
fn named(port: &str, text: &str) -> String {
    text.lines()
        .map(|line| format!("{port}: {line}\n"))
        .collect()
}

/// The sentences after the last session: each port in order, then the count.
fn summary(results: &[(String, Result<FlashReport, Failure>)]) -> String {
    let mut text = String::new();
    for (port, result) in results {
        let outcome = if result.is_ok() { "passed" } else { "failed" };
        text.push_str(&format!("{port}: {outcome}\n"));
    }
    let passed = results.iter().filter(|(_, result)| result.is_ok()).count();
    text.push_str(&format!("{passed} of {} boards flashed\n", results.len()));
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_port_given_twice_is_refused() {
        let ports = |paths: &[&str]| {
            let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
            serial_targets(&paths).map_err(|failure| failure.human())
        };
        for twice in [
            ["/dev/a", "/dev/a"],
            ["/dev/cu.usbmodem1", "/dev/tty.usbmodem1"],
        ] {
            let error = ports(&twice).unwrap_err();
            assert!(error.contains("given twice"), "{error}");
        }
        assert_eq!(
            ports(&["/dev/a", "/dev/b"]).map(|targets| targets.len()),
            Ok(2)
        );
    }

    #[test]
    fn every_line_of_a_block_names_its_port() {
        assert_eq!(
            named("COM3", "flashed x\n  0x0  a\n"),
            "COM3: flashed x\nCOM3:   0x0  a\n"
        );
    }

    #[test]
    fn a_board_that_leaves_the_bus_fails() {
        let filter = DeviceFilter {
            vendor: 0x303a,
            product: None,
            serial_number: None,
        };
        let result = pollster::block_on(NoReopen.open(&filter, 115_200, Duration::ZERO));
        let error = result.err().expect("no port is opened").to_string();
        assert!(error.contains("flash it alone"), "{error}");
    }

    #[test]
    fn boards_that_change_their_identity_are_refused() {
        let manifest = |protocol: &str, reset: &str| {
            Manifest::parse(&format!(
                "[[board]]\nidentifier = \"x\"\nprotocol = \"{protocol}\"\nchip = \"c\"\n{reset}\n[[board.image]]\noffset = 0\npath = \"a.bin\"\n"
            ))
            .unwrap()
        };
        for (protocol, reset, accepted) in [
            ("espressif", "", true),
            ("stk500v1", "", true),
            ("samba", "", false),
            ("samba", "reset = \"none\"", true),
            ("avr109", "reset = \"touch-1200\"", false),
            ("uf2", "", false),
            ("dfu", "", false),
            ("picoboot", "", false),
            ("flip", "", false),
        ] {
            let manifest = manifest(protocol, reset);
            assert_eq!(
                refuse_unsuited(&manifest, None).is_ok(),
                accepted,
                "{protocol} {reset}"
            );
        }
    }

    #[test]
    fn a_missing_path_is_compared_as_it_is_written() {
        assert_eq!(canonical("/nowhere/x"), Path::new("/nowhere/x"));
    }
}
