//! `nanoflash flash` for several boards: each serial port has its own thread, its own checks and
//! its own result, so that the failure of one board does not stop the others.
//!
//! A reset makes some boards leave the bus and come back. A thread must then take its own board
//! again and never the board of another thread. Only a USB serial number that one port has proves
//! which board is behind a port: two boards can exchange their paths. `OwnPortProvider` thus opens
//! only the port with that serial number, and fails the board when it has none. A board whose reset
//! changes the USB identity cannot be told from its neighbours, so the command refuses it.

use crate::ProgressFormat;
use crate::arguments::FlashArguments;
use crate::device::{Connection, Operation, Reporter, connect, drive, flash_text, stderr_line};
use crate::output::{self, Failure};
use crate::source::FileSource;
use nanoflash::Error;
use nanoflash::flash::{FlashOptions, FlashReport, Hooks, flash};
use nanoflash::manifest::{Board, Manifest, Protocol, ResetSequence};
use nanoflash::native::{NativeSerialPort, PortInformation, list_ports};
use nanoflash::transport::{
    DeviceFilter, Duration, PortProvider, SerialPort, TransportError, UsbIdentity,
};
use serde_json::{Value, json};
use std::io::Write as _;
use std::path::PathBuf;
use std::time::Instant;

/// How often the provider looks for its port again.
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// The baud rate a port is opened at, as for one board.
const OPEN_BAUD_RATE: u32 = 115_200;

/// Whether `flash` is asked to flash several boards.
pub(crate) fn is_several(arguments: &FlashArguments) -> bool {
    arguments.all_ports || arguments.port.len() > 1 || arguments.replay.len() > 1
}

/// Where one board is.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    /// A serial port. `serial` is the USB serial number of its device when no other port has it.
    Port {
        path: String,
        serial: Option<String>,
    },
    /// A recorded session in place of a port.
    Replay(PathBuf),
}

impl Target {
    fn label(&self) -> String {
        match self {
            Target::Port { path, .. } => path.clone(),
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
        Protocol::Stm32Serial => None,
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

/// `ports` with one entry for each device: without the `/dev/tty.X` of macOS when `/dev/cu.X` is
/// there, because opening `tty` waits for a carrier.
fn one_name_each(ports: Vec<PortInformation>) -> Vec<PortInformation> {
    let callout: Vec<String> = ports
        .iter()
        .filter_map(|port| port.path.strip_prefix("/dev/cu."))
        .map(String::from)
        .collect();
    ports
        .into_iter()
        .filter(|port| {
            port.path
                .strip_prefix("/dev/tty.")
                .is_none_or(|name| !callout.iter().any(|other| other == name))
        })
        .collect()
}

/// The USB serial number of the port at `path`, when no other port of `ports` has it.
fn unique_serial(path: &str, ports: &[PortInformation]) -> Option<String> {
    let wanted = canonical(path);
    let serial = ports
        .iter()
        .find(|port| canonical(&port.path) == wanted)?
        .identity
        .as_ref()?
        .serial_number
        .clone()?;
    let count = ports
        .iter()
        .filter(|port| {
            port.identity
                .as_ref()
                .is_some_and(|identity| identity.serial_number.as_deref() == Some(&serial))
        })
        .count();
    (count == 1).then_some(serial)
}

/// The ports to flash: the ones asked for, else every port of `ports` that `filters` select.
fn serial_targets(
    asked: &[String],
    ports: &[PortInformation],
    filters: &[DeviceFilter],
) -> Result<Vec<Target>, Failure> {
    let paths: Vec<String> = if asked.is_empty() {
        if filters.is_empty() {
            return Err(input(
                "--all-ports needs the USB identities of the board: list \"application-devices\" or \"bootloader-devices\" in the manifest, or pass --port for each board"
                    .to_string(),
            ));
        }
        ports
            .iter()
            .filter(|port| {
                port.identity
                    .as_ref()
                    .is_some_and(|identity| filters.iter().any(|filter| filter.matches(identity)))
            })
            .map(|port| port.path.clone())
            .collect()
    } else {
        asked.to_vec()
    };
    if paths.is_empty() {
        return Err(input(
            "no serial port suits the board: plug the boards in, or pass --port for each"
                .to_string(),
        ));
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    for path in &paths {
        let port = canonical(path);
        if seen.contains(&port) {
            return Err(input(format!("the port {path} is given twice")));
        }
        seen.push(port);
    }
    Ok(paths
        .into_iter()
        .map(|path| Target::Port {
            serial: unique_serial(&path, ports),
            path,
        })
        .collect())
}

/// Fails when the port that was opened is not the board that was selected: its USB serial number
/// differs from `serial`. It closes the time between the list of ports and the open.
fn same_board(serial: Option<&str>, opened: Option<&UsbIdentity>) -> bool {
    serial.is_none_or(|serial| {
        opened.is_some_and(|identity| identity.serial_number.as_deref() == Some(serial))
    })
}

/// Opens only the port of one board.
struct OwnPortProvider {
    /// The USB serial number that only the port of this board had when the command started.
    serial: Option<String>,
}

impl OwnPortProvider {
    /// Whether `port` is the port of the board and `filter` selects it.
    fn owns(&self, port: &PortInformation, filter: &DeviceFilter) -> bool {
        self.serial.is_some()
            && port.identity.as_ref().is_some_and(|identity| {
                filter.matches(identity) && identity.serial_number == self.serial
            })
    }

    /// Waits for the port of the board among the ports of `list`, and opens it with `open`. The
    /// port must still be the board after the open: `identity` reads what was opened.
    fn wait_for<T>(
        &self,
        filter: &DeviceFilter,
        timeout: Duration,
        mut list: impl FnMut() -> Result<Vec<PortInformation>, TransportError>,
        mut open: impl FnMut(&str) -> Result<T, TransportError>,
        identity: impl Fn(&T) -> Option<UsbIdentity>,
    ) -> Result<T, TransportError> {
        if self.serial.is_none() {
            return Err(TransportError::Io {
                message: "the board left the bus and has no USB serial number of its own, so nanoflash cannot tell it from the other boards: flash it alone".to_string(),
            });
        }
        let deadline = Instant::now().checked_add(timeout);
        let mut failure = None;
        loop {
            match list().map(one_name_each) {
                Ok(ports) => {
                    let port = ports.iter().find(|port| self.owns(port, filter));
                    if port.is_none() {
                        // The error of a port that is gone is not the one to report.
                        failure = None;
                    }
                    match port.map(|port| open(&port.path)) {
                        Some(Ok(opened)) => {
                            if same_board(self.serial.as_deref(), identity(&opened).as_ref()) {
                                return Ok(opened);
                            }
                        }
                        // A port that is not there (yet) is not the error to report.
                        Some(Err(
                            TransportError::NotFound { .. } | TransportError::Disconnected,
                        ))
                        | None => {}
                        Some(Err(error)) => failure = Some(error),
                    }
                }
                Err(error) => failure = Some(error),
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err(failure.unwrap_or_else(|| TransportError::NotFound {
                    filter: filter.to_string(),
                }));
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

impl PortProvider for OwnPortProvider {
    type Port = NativeSerialPort;

    async fn open(
        &mut self,
        filter: &DeviceFilter,
        baud_rate: u32,
        timeout: Duration,
    ) -> Result<NativeSerialPort, TransportError> {
        self.wait_for(
            filter,
            timeout,
            list_ports,
            |path| NativeSerialPort::open(path, baud_rate),
            SerialPort::identity,
        )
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
        Target::Port { path, serial } => {
            let port = NativeSerialPort::open(path, OPEN_BAUD_RATE)
                .map_err(|error| Failure::Error(error.into()))?;
            if !same_board(serial.as_deref(), port.identity().as_ref()) {
                return Err(input(format!(
                    "another device took the port {path} after nanoflash selected it: nothing was written"
                )));
            }
            let provider = OwnPortProvider {
                serial: serial.clone(),
            };
            drive(operation, port, provider, None, |_| Ok(()))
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
    let list = || list_ports().map_err(|error| Failure::Error(error.into()));
    flash_boards(
        arguments,
        manifest,
        source,
        board_identifier,
        progress,
        list,
        &flash_target,
    )
}

/// How the session of one board runs.
type Session = dyn Fn(&Target, BoardOperation<'_>) -> Result<FlashReport, Failure> + Sync;

/// `flash_command` with the ports of `list` and the sessions of `session`.
fn flash_boards(
    arguments: &FlashArguments,
    manifest: &Manifest,
    source: &FileSource,
    board_identifier: Option<&str>,
    progress: ProgressFormat,
    list: impl Fn() -> Result<Vec<PortInformation>, Failure>,
    session: &Session,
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
        let ports = one_name_each(list()?);
        let filters = crate::device::board_filters(manifest, board_identifier);
        serial_targets(&arguments.port, &ports, &filters)?
    } else {
        arguments
            .replay
            .iter()
            .cloned()
            .map(Target::Replay)
            .collect()
    };
    if arguments.all_ports {
        let paths: Vec<String> = targets.iter().map(Target::label).collect();
        if matches!(progress, ProgressFormat::Json) {
            Reporter::new(progress).json_line(json!({"stage": "selected", "ports": paths}));
        } else {
            stderr_line(&format!(
                "selected {} port(s): {}",
                paths.len(),
                paths.join(", ")
            ));
        }
    }
    let mut options = crate::device::flash_options(
        board_identifier,
        arguments.erase_all,
        arguments.no_verify,
        arguments.baud_rate,
    );
    options.expect_partition_table = crate::device::expected_partition_table(arguments)?;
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
                    let result = session(target, operation);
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

    fn port(path: &str, vendor: u16, serial: Option<&str>) -> PortInformation {
        PortInformation {
            path: path.to_string(),
            identity: Some(UsbIdentity {
                vendor,
                product: 0x1001,
                serial_number: serial.map(String::from),
            }),
            product: None,
        }
    }

    fn filter(vendor: u16) -> DeviceFilter {
        DeviceFilter {
            vendor,
            product: None,
            serial_number: None,
        }
    }

    fn target(path: &str, serial: Option<&str>) -> Target {
        Target::Port {
            path: path.to_string(),
            serial: serial.map(String::from),
        }
    }

    fn targets(
        asked: &[&str],
        ports: &[PortInformation],
        filters: &[DeviceFilter],
    ) -> Result<Vec<Target>, String> {
        let asked: Vec<String> = asked.iter().map(|path| path.to_string()).collect();
        serial_targets(&asked, ports, filters).map_err(|failure| failure.human())
    }

    #[test]
    fn all_ports_takes_the_ports_that_suit_the_board() {
        let ports = [
            port("/dev/a", 0x303a, Some("1")),
            port("/dev/b", 0x0403, Some("2")),
            port("/dev/c", 0x303a, Some("3")),
        ];
        assert_eq!(
            targets(&[], &ports, &[filter(0x303a)]),
            Ok(vec![
                target("/dev/a", Some("1")),
                target("/dev/c", Some("3"))
            ])
        );
        let error = targets(&[], &ports, &[filter(0x2341)]).unwrap_err();
        assert!(error.contains("no serial port suits"), "{error}");
        let error = targets(&[], &ports, &[]).unwrap_err();
        assert!(error.contains("--all-ports needs"), "{error}");
    }

    #[test]
    fn a_port_given_twice_is_refused() {
        let error = targets(&["/dev/a", "/dev/a"], &[], &[]).unwrap_err();
        assert!(error.contains("given twice"), "{error}");
    }

    #[test]
    fn a_serial_number_that_two_ports_share_is_not_used() {
        let ports = [
            port("/dev/a", 0x10c4, Some("0001")),
            port("/dev/b", 0x10c4, Some("0001")),
        ];
        assert_eq!(
            targets(&["/dev/a", "/dev/b"], &ports, &[]),
            Ok(vec![target("/dev/a", None), target("/dev/b", None)])
        );
    }

    fn provider(serial: Option<&str>) -> OwnPortProvider {
        OwnPortProvider {
            serial: serial.map(String::from),
        }
    }

    /// Runs `wait_for` over the lists of `polls`, the last one for ever. An open gives the path
    /// and the identity that the list had for it.
    fn waited(
        provider: &OwnPortProvider,
        polls: &[Vec<PortInformation>],
        timeout: Duration,
    ) -> Result<String, TransportError> {
        let poll = std::cell::Cell::new(0_usize);
        let last = || polls[poll.get().saturating_sub(1).min(polls.len() - 1)].clone();
        provider
            .wait_for(
                &filter(0x303a),
                timeout,
                || {
                    poll.set(poll.get() + 1);
                    Ok(last())
                },
                |path| {
                    let found = last().into_iter().find(|port| port.path == path);
                    Ok((path.to_string(), found.and_then(|port| port.identity)))
                },
                |(_, identity)| identity.clone(),
            )
            .map(|(path, _)| path)
    }

    #[test]
    fn a_board_that_returns_under_a_new_path_is_taken() {
        let other = port("/dev/a", 0x303a, Some("2"));
        let polls = [
            vec![other.clone()],
            vec![other, port("/dev/z", 0x303a, Some("1"))],
        ];
        let own = provider(Some("1"));
        assert_eq!(
            waited(&own, &polls, Duration::from_secs(5)),
            Ok("/dev/z".to_string())
        );
    }

    #[test]
    fn two_boards_that_exchange_their_paths_are_both_found() {
        let polls = [vec![
            port("/dev/a", 0x303a, Some("2")),
            port("/dev/b", 0x303a, Some("1")),
        ]];
        for (serial, path) in [("1", "/dev/b"), ("2", "/dev/a")] {
            assert_eq!(
                waited(&provider(Some(serial)), &polls, Duration::ZERO),
                Ok(path.to_string())
            );
        }
    }

    #[test]
    fn exchanged_boards_without_serial_numbers_are_an_error() {
        // The other board came back on the path of this one.
        let polls = [vec![port("/dev/a", 0x303a, None)]];
        let error = waited(&provider(None), &polls, Duration::ZERO).unwrap_err();
        assert!(
            error.to_string().contains("no USB serial number"),
            "{error}"
        );
    }

    #[test]
    fn a_port_that_is_another_board_once_open_is_not_taken() {
        let result = provider(Some("1")).wait_for(
            &filter(0x303a),
            Duration::ZERO,
            || Ok(vec![port("/dev/a", 0x303a, Some("1"))]),
            |_| Ok(()),
            |()| None,
        );
        assert!(matches!(result, Err(TransportError::NotFound { .. })));
    }

    #[test]
    fn the_two_names_of_a_port_on_macos_are_one() {
        let ports = vec![
            port("/dev/cu.usbmodem1", 0x303a, Some("1")),
            port("/dev/tty.usbmodem1", 0x303a, Some("1")),
            port("/dev/tty.alone", 0x303a, Some("2")),
        ];
        let paths: Vec<String> = one_name_each(ports.clone())
            .into_iter()
            .map(|port| port.path)
            .collect();
        assert_eq!(paths, ["/dev/cu.usbmodem1", "/dev/tty.alone"]);
        let both = ["/dev/cu.usbmodem1", "/dev/tty.usbmodem1"];
        let error = targets(&both, &ports, &[]).unwrap_err();
        assert!(error.contains("given twice"), "{error}");
        assert_eq!(
            targets(&["/dev/tty.usbmodem1"], &one_name_each(ports), &[]),
            Ok(vec![target("/dev/tty.usbmodem1", Some("1"))])
        );
    }

    #[test]
    fn all_ports_flashes_each_fake_port_once() {
        let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nanoflash/tests");
        let (manifest, source) =
            crate::source::load_manifest(&tests.join("boards/esp32-s3-usb.toml"))
                .expect("the manifest loads");
        let arguments = FlashArguments {
            board: None,
            port: Vec::new(),
            all_ports: true,
            volume: None,
            usb_device: None,
            board_identifier: None,
            erase_all: false,
            no_verify: false,
            expect_partition_table: None,
            partition_table_offset: None,
            baud_rate: None,
            reporting: crate::arguments::Reporting {
                progress: None,
                json: true,
                record: None,
            },
            replay: Vec::new(),
        };
        let list = || {
            Ok(vec![
                port("/dev/cu.one", 0x303a, Some("1")),
                port("/dev/tty.one", 0x303a, Some("1")),
                port("/dev/cu.two", 0x303a, Some("2")),
                port("/dev/cu.bridge", 0x0403, Some("3")),
            ])
        };
        // The first port answers as the board; the second one does not answer.
        let session = move |target: &Target, operation: BoardOperation<'_>| {
            let transcript = match target.label().as_str() {
                "/dev/cu.one" => "flash-esp32s3-usb.transcript",
                "/dev/cu.two" => "flash-no-sync.transcript",
                other => panic!("unexpected port {other}"),
            };
            let replay = tests.join("transcripts/espressif").join(transcript);
            flash_target(&Target::Replay(replay), operation)
        };
        let failure = flash_boards(
            &arguments,
            &manifest,
            &source,
            None,
            ProgressFormat::Quiet,
            list,
            &session,
        )
        .unwrap_err();
        let Failure::Boards { output, code } = failure else {
            panic!("unexpected {failure:?}");
        };
        assert_eq!(code, 2);
        let document: Value = serde_json::from_str(&output).expect("a JSON document");
        assert_eq!(document["boards"].as_array().unwrap().len(), 2);
        assert_eq!(document["boards"][0]["port"], "/dev/cu.one");
        assert_eq!(document["boards"][0]["ok"], true);
        assert_eq!(document["boards"][1]["port"], "/dev/cu.two");
        assert_eq!(document["boards"][1]["errors"][0]["kind"], "no-sync");
    }

    #[test]
    fn every_line_of_a_block_names_its_port() {
        assert_eq!(
            named("COM3", "flashed x\n  0x0  a\n"),
            "COM3: flashed x\nCOM3:   0x0  a\n"
        );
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
            ("stm32-serial", "", true),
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
