//! The commands for a board with the protocol `dfu`, `picoboot` or `flip`: its device is a USB
//! device, not a serial port, so it is found by its USB identity, and a session is a USB
//! transcript.

use crate::arguments::DetectArguments;
use crate::device::{Reporter, progress_format};
use crate::output::Failure;
use crate::source::FileSource;
use crate::{ProgressFormat, ProtocolArgument};
use nanoflash::Error;
use nanoflash::backend::{BackendOptions, ChipInformation};
use nanoflash::flash::{
    ExpectedPartitionTable, FlashOptions, FlashReport, Hooks, detect_picoboot, detect_usb,
    flash_usb,
};
use nanoflash::manifest::{Manifest, Protocol};
use nanoflash::native_usb::{NativeUsbProvider, UsbDeviceInformation, list_devices};
use nanoflash::testing::{UsbTranscript, record_usb, replay_usb};
use nanoflash::transport::{DeviceFilter, TransportError, UsbFilter, UsbIdentity, UsbProvider};
use std::fs;
use std::path::Path;
use std::time::Duration;

/// How long the command waits for the device that it listed to open.
const OPEN_TIMEOUT: Duration = Duration::from_secs(1);

/// What to do once a USB device is open.
pub(crate) trait UsbOperation {
    type Output;

    async fn run<U: UsbProvider>(
        self,
        device: U::Device,
        provider: &mut U,
    ) -> Result<Self::Output, Error>;
}

/// Where the USB session comes from and goes to.
pub(crate) struct UsbConnection<'a> {
    /// The device to open, as VENDOR:PRODUCT or VENDOR:PRODUCT:SERIAL, else the only suitable one.
    pub device: Option<&'a str>,
    /// A USB transcript to replay instead of using a device.
    pub replay: Option<&'a Path>,
    /// A file to write the transcript of the session to.
    pub record: Option<&'a Path>,
    /// The USB identities that suit the board, when no device is given.
    pub filters: Vec<DeviceFilter>,
}

fn input(message: String) -> Failure {
    Failure::Input(message)
}

/// Whether the device of a board with the protocol `protocol` is a USB device, not a serial port.
pub(crate) fn is_usb_protocol(protocol: Protocol) -> bool {
    matches!(
        protocol,
        Protocol::Dfu | Protocol::Picoboot | Protocol::Flip
    )
}

/// Whether the device of every board that the command may use is a USB device.
pub(crate) fn is_usb_flash(manifest: &Manifest, board_identifier: Option<&str>) -> bool {
    let mut boards = candidates(manifest, board_identifier).peekable();
    boards.peek().is_some() && boards.all(|board| is_usb_protocol(board.protocol))
}

/// The boards of `manifest` that `board_identifier` allows.
fn candidates<'m>(
    manifest: &'m Manifest,
    board_identifier: Option<&'m str>,
) -> impl Iterator<Item = &'m nanoflash::manifest::Board> {
    manifest.boards.iter().filter(move |board| {
        board_identifier.is_none_or(|identifier| board.identifier == identifier)
    })
}

/// Refuses a manifest that has a board with a USB device among other candidate boards: the command
/// cannot tell whether the device is a USB device or a serial port. The user chooses.
pub(crate) fn refuse_mixed(
    manifest: &Manifest,
    board_identifier: Option<&str>,
) -> Result<(), Failure> {
    let boards: Vec<_> = candidates(manifest, board_identifier).collect();
    let usb = boards
        .iter()
        .filter(|board| is_usb_protocol(board.protocol))
        .count();
    if usb == 0 || usb == boards.len() {
        return Ok(());
    }
    let names: Vec<String> = boards
        .iter()
        .map(|board| format!("\"{}\" ({})", board.identifier, board.protocol))
        .collect();
    Err(input(format!(
        "the manifest has a board with the protocol dfu, picoboot or flip and other boards, and a USB device is not a serial port: pass --board-identifier with one of {}",
        names.join(", ")
    )))
}

/// Refuses a mixed manifest when the command cannot tell from its arguments which kind of device
/// the user means: a USB device (`--usb-device`, or a USB transcript) or no device at all. With
/// `--port`, or a serial transcript, the user means a serial port and the other protocols.
pub(crate) fn refuse_mixed_unless_serial(
    manifest: &Manifest,
    board_identifier: Option<&str>,
    port: Option<&str>,
    usb_device: Option<&str>,
    replay: Option<&Path>,
) -> Result<(), Failure> {
    let replay_kind = replay.and_then(replay_is_usb);
    let serial = port.is_some() || replay_kind == Some(false);
    if usb_device.is_some() || !serial {
        refuse_mixed(manifest, board_identifier)?;
    }
    Ok(())
}

/// Whether `text` is a USB transcript: its first line that sends something is a transfer, a
/// selection or a reset, and not the bytes of a serial session.
fn is_usb_transcript(text: &str) -> bool {
    text.lines()
        .find_map(|line| line.strip_prefix("> "))
        .and_then(|rest| rest.split_whitespace().next())
        .is_some_and(|word| {
            matches!(
                word,
                "in" | "out" | "select" | "reset" | "bulk-in" | "bulk-out" | "clear-halt"
            )
        })
}

/// What the file `replay` holds, when it can be read: `Some(true)` for a USB transcript and
/// `Some(false)` for a serial one. A file that cannot be read gives `None`, and the replay says
/// why it cannot.
pub(crate) fn replay_is_usb(replay: &Path) -> Option<bool> {
    fs::read_to_string(replay)
        .ok()
        .map(|text| is_usb_transcript(&text))
}

/// Refuses a replay of the wrong kind: a USB transcript for a serial board, or a serial
/// transcript for a USB device.
pub(crate) fn check_replay(replay: Option<&Path>, usb: bool) -> Result<(), Failure> {
    match (replay.and_then(replay_is_usb), usb) {
        (Some(true), false) => Err(input(format!(
            "{} is a USB transcript: use it with a board whose protocol is dfu, picoboot or flip, or with `detect --protocol dfu`, `detect --protocol picoboot` or `detect --protocol flip`",
            replay.map_or_else(String::new, |path| path.display().to_string())
        ))),
        (Some(false), true) => Err(input(format!(
            "{} is a serial transcript, and a board with the protocol dfu, picoboot or flip has a USB device: replay a USB transcript",
            replay.map_or_else(String::new, |path| path.display().to_string())
        ))),
        _ => Ok(()),
    }
}

/// Refuses `command` for a board whose device is a USB device: nanoflash cannot watch the
/// application of such a board, because the device is not a serial port.
pub(crate) fn refuse_for_usb(
    manifest: &Manifest,
    board_identifier: Option<&str>,
    command: &str,
) -> Result<(), Failure> {
    if is_usb_flash(manifest, board_identifier) {
        return Err(input(format!(
            "`{command}` does not work with a board whose protocol is dfu, picoboot or flip: its device is a USB device that has no serial port in the bootloader, so nanoflash cannot watch the application; use `nanoflash flash`"
        )));
    }
    Ok(())
}

/// Reads a USB device as VENDOR:PRODUCT or VENDOR:PRODUCT:SERIAL: the numbers in hexadecimal.
pub(crate) fn parse_usb_device(text: &str) -> Result<DeviceFilter, Failure> {
    let bad = || {
        input(format!(
            "bad --usb-device \"{text}\": write VENDOR:PRODUCT or VENDOR:PRODUCT:SERIAL, the numbers in hexadecimal, such as 0483:df11"
        ))
    };
    // One optional prefix `0x` or `0X`, then 1 to 4 hexadecimal digits: no sign, no second prefix.
    let number = |part: &str| {
        let digits = part
            .strip_prefix("0x")
            .or_else(|| part.strip_prefix("0X"))
            .unwrap_or(part);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(bad());
        }
        u16::from_str_radix(digits, 16).map_err(|_| bad())
    };
    let mut parts = text.splitn(3, ':');
    let (Some(vendor), Some(product)) = (parts.next(), parts.next()) else {
        return Err(bad());
    };
    let serial_number = match parts.next() {
        Some("") => return Err(bad()),
        serial => serial.map(String::from),
    };
    Ok(DeviceFilter {
        vendor: number(vendor)?,
        product: Some(number(product)?),
        serial_number,
    })
}

/// The USB devices for a message, one per line.
fn describe(devices: &[UsbDeviceInformation]) -> String {
    if devices.is_empty() {
        return "none".to_string();
    }
    let mut text = String::new();
    for device in devices {
        let identity = &device.identity;
        text.push_str(&format!(
            "\n  {:04x}:{:04x}",
            identity.vendor, identity.product
        ));
        if let Some(serial) = &identity.serial_number {
            text.push_str(&format!(":{serial}"));
        }
        if let Some(product) = &device.product {
            text.push_str(&format!("  {product}"));
        }
        text.push_str(&format!(
            "  (bus {}, address {})",
            device.bus, device.address
        ));
    }
    text
}

/// The device to open among `devices`: the one asked for, else the only one that `filters` select.
fn select_device(
    asked: Option<&str>,
    devices: &[UsbDeviceInformation],
    filters: &[DeviceFilter],
) -> Result<UsbIdentity, Failure> {
    let wanted = match asked {
        Some(text) => vec![parse_usb_device(text)?],
        None => filters.to_vec(),
    };
    let matching: Vec<&UsbDeviceInformation> = devices
        .iter()
        .filter(|device| wanted.iter().any(|filter| filter.matches(&device.identity)))
        .collect();
    match matching.as_slice() {
        [device] => Ok(device.identity.clone()),
        [] => {
            let names: Vec<String> = wanted.iter().map(ToString::to_string).collect();
            Err(input(format!(
                "no USB device matches {}: put the board in its bootloader (DFU: hold BOOT0 while you reset the board; PICOBOOT: hold BOOTSEL while you plug the board in; FLIP: short the RESET pad of the ATmega16U2 to GND, connect USB, and release), or pass --usb-device. USB devices found: {}",
                if names.is_empty() {
                    "the board".to_string()
                } else {
                    names.join(" or ")
                },
                describe(devices)
            )))
        }
        several => {
            let found: Vec<UsbDeviceInformation> =
                several.iter().map(|device| (*device).clone()).collect();
            Err(input(format!(
                "several USB devices match: unplug the others, or pass --usb-device with the serial number, such as VENDOR:PRODUCT:SERIAL, when the serial numbers differ. Candidates: {}",
                describe(&found)
            )))
        }
    }
}

fn transcript_error(path: &Path, error: impl std::fmt::Display) -> Failure {
    input(format!("{}: {error}", path.display()))
}

/// Runs `operation` over a device and its provider, recording the session when asked, and, for a
/// replay, checking that the whole transcript was used.
fn drive<U: UsbProvider, O: UsbOperation>(
    operation: O,
    device: U::Device,
    provider: U,
    record_to: Option<&Path>,
    finish: impl Fn(&U) -> Result<(), TransportError>,
) -> Result<O::Output, Failure> {
    let (outcome, session) = match record_to {
        None => {
            let mut provider = provider;
            let outcome = pollster::block_on(operation.run(device, &mut provider));
            (outcome, finish(&provider))
        }
        Some(destination) => {
            let (device, mut provider) = record_usb(device, provider);
            let outcome = pollster::block_on(operation.run(device, &mut provider));
            let written = fs::write(destination, provider.transcript().to_string())
                .map_err(|error| input(format!("cannot write {}: {error}", destination.display())));
            let session = finish(provider.inner());
            // The transcript is written whether the command succeeded or not.
            if let Err(failure) = written {
                return outcome.map_err(Failure::Error).and(Err(failure));
            }
            (outcome, session)
        }
    };
    let value = outcome.map_err(Failure::Error)?;
    session.map_err(|error| Failure::Error(error.into()))?;
    Ok(value)
}

/// Opens the USB device and runs `operation`.
pub(crate) fn connect<O: UsbOperation>(
    connection: &UsbConnection<'_>,
    operation: O,
) -> Result<O::Output, Failure> {
    if let Some(file) = connection.replay {
        let text = fs::read_to_string(file)
            .map_err(|error| input(format!("cannot read {}: {error}", file.display())))?;
        let transcript =
            UsbTranscript::parse(&text).map_err(|error| transcript_error(file, error))?;
        let (device, provider) = replay_usb(transcript);
        return drive(operation, device, provider, connection.record, |provider| {
            provider.finish()
        });
    }
    let devices = list_devices().map_err(|error| Failure::Error(error.into()))?;
    let identity = select_device(connection.device, &devices, &connection.filters)?;
    let mut provider = NativeUsbProvider;
    let device = pollster::block_on(provider.open(
        &UsbFilter::new(DeviceFilter::exact(&identity)),
        OPEN_TIMEOUT,
    ))
    .map_err(|error| Failure::Error(error.into()))?;
    drive(operation, device, provider, connection.record, |_| Ok(()))
}

struct FlashOperation {
    manifest: Manifest,
    source: FileSource,
    options: FlashOptions,
    progress: ProgressFormat,
}

impl UsbOperation for FlashOperation {
    type Output = FlashReport;

    async fn run<U: UsbProvider>(
        mut self,
        device: U::Device,
        provider: &mut U,
    ) -> Result<FlashReport, Error> {
        let mut reporter = Reporter::new(self.progress);
        flash_usb(
            &self.manifest,
            device,
            provider,
            Hooks {
                source: &mut self.source,
                verifier: &mut (),
                progress: &mut reporter,
            },
            &self.options,
        )
        .await
    }
}

pub(crate) struct UsbFlashArguments<'a> {
    pub manifest: Manifest,
    pub source: FileSource,
    pub usb_device: Option<&'a str>,
    pub board_identifier: Option<&'a str>,
    pub erase_all: bool,
    pub no_verify: bool,
    pub expect_partition_table: Option<ExpectedPartitionTable>,
    pub progress: Option<ProgressFormat>,
    pub json: bool,
    pub record: Option<&'a Path>,
    pub replay: Option<&'a Path>,
}

/// The USB identities of the boards of `manifest` that `board_identifier` allows.
pub(crate) fn filters(manifest: &Manifest, board_identifier: Option<&str>) -> Vec<DeviceFilter> {
    crate::device::board_filters(manifest, board_identifier)
}

/// Flashes a board with a USB device and returns the sentences to print.
pub(crate) fn flash_command(arguments: UsbFlashArguments<'_>) -> Result<String, Failure> {
    let connection = UsbConnection {
        device: arguments.usb_device,
        replay: arguments.replay,
        record: arguments.record,
        filters: filters(&arguments.manifest, arguments.board_identifier),
    };
    let progress = progress_format(arguments.progress, arguments.json);
    let mut options = crate::device::flash_options(
        arguments.board_identifier,
        arguments.erase_all,
        arguments.no_verify,
        None,
    );
    // The library refuses it: no USB protocol has a partition table.
    options.expect_partition_table = arguments.expect_partition_table;
    let report = connect(
        &connection,
        FlashOperation {
            options,
            manifest: arguments.manifest,
            source: arguments.source,
            progress,
        },
    )?;
    Ok(crate::device::flash_output(&report, arguments.json))
}

struct DetectOperation {
    /// The protocol asked for, when the user passed one. PICOBOOT calls its own detect function;
    /// the USB identity tells the other protocols apart.
    protocol: Option<ProtocolArgument>,
    progress: ProgressFormat,
}

impl UsbOperation for DetectOperation {
    type Output = ChipInformation;

    async fn run<U: UsbProvider>(
        self,
        device: U::Device,
        provider: &mut U,
    ) -> Result<ChipInformation, Error> {
        let mut reporter = Reporter::new(self.progress);
        if self.protocol == Some(ProtocolArgument::Picoboot) {
            return detect_picoboot(device, &mut reporter).await;
        }
        detect_usb(device, provider, &BackendOptions::default(), &mut reporter).await
    }
}

/// The devices that `detect` looks for when it is not told: the system bootloader of an STM32, the
/// boot ROM of an RP2350 or an RP2040 for PICOBOOT, or the ATmega16U2 in FLIP mode for FLIP.
fn default_filters(protocol: Option<ProtocolArgument>) -> Vec<DeviceFilter> {
    let devices: &[(u16, u16)] = match protocol {
        Some(ProtocolArgument::Picoboot) => &[(0x2e8a, 0x000f), (0x2e8a, 0x0003)],
        Some(ProtocolArgument::Flip) => &[(0x03eb, 0x2fef)],
        _ => &[(0x0483, 0xdf11)],
    };
    devices
        .iter()
        .map(|&(vendor, product)| DeviceFilter {
            vendor,
            product: Some(product),
            serial_number: None,
        })
        .collect()
}

/// Tells what chip a USB device is.
pub(crate) fn detect_chip(arguments: &DetectArguments) -> Result<ChipInformation, Failure> {
    if arguments.port.is_some() {
        return Err(input(
            "a device of the protocol dfu, picoboot or flip has no serial port: use --usb-device"
                .to_string(),
        ));
    }
    let connection = UsbConnection {
        device: arguments.usb_device.as_deref(),
        replay: arguments.replay.as_deref(),
        record: arguments.reporting.record.as_deref(),
        filters: default_filters(arguments.protocol),
    };
    connect(
        &connection,
        DetectOperation {
            protocol: arguments.protocol,
            progress: progress_format(arguments.reporting.progress, arguments.reporting.json),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn information(vendor: u16, product: u16, serial: Option<&str>) -> UsbDeviceInformation {
        UsbDeviceInformation {
            identity: UsbIdentity {
                vendor,
                product,
                serial_number: serial.map(String::from),
            },
            product: Some("STM32 BOOTLOADER".to_string()),
            bus: "1".to_string(),
            address: 4,
        }
    }

    fn filter(vendor: u16, product: u16) -> DeviceFilter {
        DeviceFilter {
            vendor,
            product: Some(product),
            serial_number: None,
        }
    }

    #[test]
    fn reads_a_usb_device() {
        let device = parse_usb_device("0483:df11").unwrap();
        assert_eq!((device.vendor, device.product), (0x0483, Some(0xdf11)));
        assert_eq!(device.serial_number, None);
        let device = parse_usb_device("0x0483:0xDF11:377A35643238").unwrap();
        assert_eq!(device.vendor, 0x0483);
        assert_eq!(device.serial_number.as_deref(), Some("377A35643238"));
        let device = parse_usb_device("0X0483:0Xdf11").unwrap();
        assert_eq!((device.vendor, device.product), (0x0483, Some(0xdf11)));
        for text in [
            "",
            "0483",
            "0483:",
            "zzzz:df11",
            "10000:df11",
            "0483:df11x",
            "0483:df11:",
            "+483:df11",
            "0x0x483:df11",
            "0x:df11",
        ] {
            let failure = parse_usb_device(text).unwrap_err();
            assert!(failure.human().contains("VENDOR:PRODUCT"), "{text}");
        }
    }

    #[test]
    fn picks_the_only_device_that_suits_the_board() {
        let devices = [
            information(0x1d6b, 0x0002, None),
            information(0x0483, 0xdf11, Some("A")),
        ];
        let identity = select_device(None, &devices, &[filter(0x0483, 0xdf11)]).unwrap();
        assert_eq!(identity.serial_number.as_deref(), Some("A"));
    }

    #[test]
    fn no_device_lists_the_devices_found() {
        let devices = [information(0x1d6b, 0x0002, None)];
        let failure = select_device(None, &devices, &[filter(0x0483, 0xdf11)]).unwrap_err();
        let message = failure.human();
        assert!(message.contains("0483:df11"), "{message}");
        assert!(message.contains("1d6b:0002"), "{message}");
        assert!(message.contains("BOOT0"), "{message}");
        assert!(message.contains("BOOTSEL"), "{message}");
        assert!(message.contains("FLIP"), "{message}");
        let failure = select_device(None, &[], &[filter(0x0483, 0xdf11)]).unwrap_err();
        assert!(failure.human().contains("USB devices found: none"));
    }

    #[test]
    fn several_devices_ask_for_the_serial_number() {
        let devices = [
            information(0x0483, 0xdf11, Some("A")),
            information(0x0483, 0xdf11, Some("B")),
        ];
        let failure = select_device(None, &devices, &[filter(0x0483, 0xdf11)]).unwrap_err();
        let message = failure.human();
        assert!(message.contains("--usb-device"), "{message}");
        assert!(message.contains("0483:df11:A"), "{message}");
        assert!(message.contains("0483:df11:B"), "{message}");
        // The serial number tells them apart.
        let identity = select_device(Some("0483:df11:B"), &devices, &[]).unwrap();
        assert_eq!(identity.serial_number.as_deref(), Some("B"));
    }

    #[test]
    fn the_device_asked_for_replaces_the_filters_of_the_board() {
        let devices = [information(0x1209, 0x0002, None)];
        let identity = select_device(Some("1209:0002"), &devices, &[filter(0x0483, 0xdf11)]);
        assert_eq!(identity.unwrap().vendor, 0x1209);
    }

    #[test]
    fn a_flip_board_selects_only_its_bootloader_device() {
        let manifest = Manifest::parse(
            r#"[[board]]
identifier = "mega2560-usb-bridge"
protocol = "flip"
chip = "atmega16u2"
layout = "layout.toml"
reset = "none"
application-devices = [{ vendor = 0x2341, product = 0x0042 }]
bootloader-devices = [{ vendor = 0x03eb, product = 0x2fef }]
"#,
        )
        .unwrap();
        let filters = filters(&manifest, None);
        assert_eq!(filters.len(), 1);
        assert_eq!(
            (filters[0].vendor, filters[0].product),
            (0x03eb, Some(0x2fef))
        );

        let application = [information(0x2341, 0x0042, None)];
        let failure = select_device(None, &application, &filters).unwrap_err();
        let message = failure.human();
        assert!(message.contains("03eb:2fef"), "{message}");
        assert!(!message.contains("is not an ATmega16U2"), "{message}");
        assert!(
            message.contains("short the RESET pad of the ATmega16U2 to GND"),
            "{message}"
        );

        let both = [
            information(0x2341, 0x0042, None),
            information(0x03eb, 0x2fef, None),
        ];
        let identity = select_device(None, &both, &filters).unwrap();
        assert_eq!((identity.vendor, identity.product), (0x03eb, 0x2fef));
    }

    #[test]
    fn the_default_filters_follow_the_protocol() {
        let flip = default_filters(Some(ProtocolArgument::Flip));
        assert_eq!(flip.len(), 1);
        assert_eq!((flip[0].vendor, flip[0].product), (0x03eb, Some(0x2fef)));
        let picoboot = default_filters(Some(ProtocolArgument::Picoboot));
        assert_eq!(
            picoboot
                .iter()
                .map(|filter| (filter.vendor, filter.product))
                .collect::<Vec<_>>(),
            [(0x2e8a, Some(0x000f)), (0x2e8a, Some(0x0003))]
        );
        for protocol in [None, Some(ProtocolArgument::Dfu)] {
            let dfu = default_filters(protocol);
            assert_eq!(dfu.len(), 1);
            assert_eq!((dfu[0].vendor, dfu[0].product), (0x0483, Some(0xdf11)));
        }
    }
}
