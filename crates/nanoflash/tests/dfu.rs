//! Tests of the flash, the read and the detection of a DFU board over a simulated device.

use std::collections::BTreeMap;

use nanoflash::backend::{
    BackendOptions, ChipInformation, Progress, ProgressEvent, ReadSink, Stage,
};
use nanoflash::flash::{
    ExpectedPartitionTable, FlashOptions, FlashReport, Hooks, ReadHooks, ReadOptions, ReadRange,
    ReadReport, Warning, detect_usb, flash_usb, read_usb,
};
use nanoflash::manifest::Manifest;
use nanoflash::testing::{
    DfuConfiguration, DfuSimulator, Fault, MemorySource, Operation as DeviceOperation,
};
use nanoflash::transport::DeviceFilter;
use nanoflash::{Error, ErrorClass};
use pollster::block_on;

/// The layout of the WeAct Black Pill: two partitions on whole pages of the flash of 512 KiB.
const LAYOUT: &str = r#"
[flash]
size = "512 KiB"
base-address = 0x0800_0000

[[partition]]
name = "application"
role = "firmware"
offset = 0
size = "384 KiB"

[[partition]]
name = "storage"
role = "storage"
size = "128 KiB"
"#;

/// A layout in which the partition `storage` starts inside the page of 128 KiB that holds the end
/// of the partition `application`: the page 0x20000..0x40000 of the flash.
const SHARED_PAGE_LAYOUT: &str = r#"
[flash]
size = "512 KiB"
base-address = 0x0800_0000

[[partition]]
name = "bootloader"
role = "custom"
offset = 0
size = "128 KiB"

[[partition]]
name = "application"
role = "firmware"
size = "64 KiB"

[[partition]]
name = "storage"
role = "storage"
size = "320 KiB"
"#;

const MANIFEST: &str = r#"
[[board]]
identifier = "black-pill"
protocol = "dfu"
chip = "stm32f411"
layout = "layout.toml"
reset = "none"
bootloader-devices = [{ vendor = 0x0483, product = 0xdf11 }]
[[board.image]]
partition = "application"
path = "application.bin"

[[board]]
identifier = "other"
protocol = "dfu"
chip = "stm32f411"
layout = "layout.toml"
reset = "none"
bootloader-devices = [{ vendor = 0x1209, product = 0x0002 }]
[[board.image]]
partition = "application"
path = "application.bin"
"#;

/// A board with a serial protocol, which a USB device cannot take.
const SERIAL_BOARD: &str = r#"
[[board]]
identifier = "uno"
protocol = "stk500v1"
chip = "atmega328p"
[[board.image]]
offset = 0
path = "application.bin"
"#;

/// An image of 5000 bytes, so that it takes three blocks of 2048 bytes.
fn application() -> Vec<u8> {
    (0..5000u32).map(|index| (index % 251) as u8).collect()
}

fn source(layout: &str) -> MemorySource {
    let mut files = BTreeMap::new();
    files.insert("layout.toml".to_string(), layout.as_bytes().to_vec());
    files.insert("application.bin".to_string(), application());
    MemorySource { files }
}

#[derive(Default)]
struct Recorder {
    events: Vec<ProgressEvent>,
    messages: Vec<String>,
}

impl Progress for Recorder {
    fn report(&mut self, event: ProgressEvent) {
        self.events.push(event);
    }

    fn message(&mut self, text: &str) {
        self.messages.push(text.to_string());
    }
}

fn flash(
    manifest: &str,
    layout: &str,
    configuration: DfuConfiguration,
    options: &FlashOptions,
) -> (Result<FlashReport, Error>, DfuSimulator, Recorder) {
    let manifest = Manifest::from_toml(manifest).unwrap();
    let simulator = DfuSimulator::new(configuration);
    let mut provider = simulator.provider();
    let mut source = source(layout);
    let mut recorder = Recorder::default();
    let result = block_on(flash_usb(
        &manifest,
        simulator.device(),
        &mut provider,
        Hooks {
            source: &mut source,
            verifier: &mut (),
            progress: &mut recorder,
        },
        options,
    ));
    (result, simulator, recorder)
}

fn erases_or_writes(simulator: &DfuSimulator) -> bool {
    simulator.operations().iter().any(|operation| {
        matches!(
            operation,
            DeviceOperation::Erase(_)
                | DeviceOperation::MassErase
                | DeviceOperation::Write { .. }
                | DeviceOperation::ReadUnprotect
        )
    })
}

#[test]
fn flashes_a_dfuse_board_and_checks_it() {
    let (result, simulator, recorder) = flash(
        MANIFEST,
        LAYOUT,
        DfuConfiguration::stm32f411(),
        &FlashOptions::default(),
    );
    let report = result.unwrap();
    assert_eq!(report.board, "black-pill");
    assert_eq!(report.chip.chip, "stm32f411");
    assert_eq!(report.chip.flash_size, Some(0x8_0000));
    assert!(report.verified);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.images.len(), 1);
    assert_eq!(report.images[0].label, "application");
    assert_eq!(&simulator.flash()[..5000], application().as_slice());
    // The pages after the image keep the erased value.
    assert!(simulator.flash()[0x4000..].iter().all(|byte| *byte == 0xff));
    assert!(simulator.application_started());
    let stages: Vec<Stage> = recorder.events.iter().map(|event| event.stage).collect();
    assert_eq!(stages.first(), Some(&Stage::Connecting));
    assert!(stages.contains(&Stage::Erasing));
    assert!(stages.contains(&Stage::Writing));
    assert!(stages.contains(&Stage::Verifying));
    assert_eq!(stages.last(), Some(&Stage::Resetting));
}

#[test]
fn a_usb_board_refuses_an_expected_partition_table() {
    let (result, simulator, _) = flash(
        MANIFEST,
        LAYOUT,
        DfuConfiguration::stm32f411(),
        &FlashOptions {
            expect_partition_table: Some(ExpectedPartitionTable {
                offset: ExpectedPartitionTable::DEFAULT_OFFSET,
                bytes: vec![0; 32],
            }),
            ..FlashOptions::default()
        },
    );
    assert!(matches!(
        result,
        Err(Error::InvalidExpectedPartitionTable { .. })
    ));
    assert!(simulator.operations().is_empty());
}

#[test]
fn never_sends_the_commands_that_erase_everything() {
    let (result, simulator, _) = flash(
        MANIFEST,
        LAYOUT,
        DfuConfiguration::stm32f411(),
        &FlashOptions {
            erase_all: true,
            ..FlashOptions::default()
        },
    );
    result.unwrap();
    let operations = simulator.operations();
    assert!(!operations.contains(&DeviceOperation::MassErase));
    assert!(!operations.contains(&DeviceOperation::ReadUnprotect));
    // Every page of the flash is erased one by one: 4 + 1 + 3 pages.
    let pages = operations
        .iter()
        .filter(|operation| matches!(operation, DeviceOperation::Erase(_)))
        .count();
    assert_eq!(pages, 8);
}

#[test]
fn the_usb_identity_of_the_device_picks_the_board() {
    // The device shows 0483:df11: the board "black-pill" lists it, and "other" does not.
    let (result, _, _) = flash(
        MANIFEST,
        LAYOUT,
        DfuConfiguration::stm32f411(),
        &FlashOptions::default(),
    );
    assert_eq!(result.unwrap().board, "black-pill");
    // A board that lists no identity of the device, and no board asked for: no board matches.
    let (result, simulator, _) = flash(
        &MANIFEST.replace("0x0483", "0x0484"),
        LAYOUT,
        DfuConfiguration::stm32f411(),
        &FlashOptions::default(),
    );
    assert!(matches!(result, Err(Error::NoMatchingBoard { .. })));
    assert!(simulator.operations().is_empty());
}

#[test]
fn several_boards_for_one_device_ask_for_the_identifier() {
    let manifest = MANIFEST
        .replace("0x1209", "0x0483")
        .replace("0x0002", "0xdf11");
    let (result, simulator, _) = flash(
        &manifest,
        LAYOUT,
        DfuConfiguration::stm32f411(),
        &FlashOptions::default(),
    );
    match result {
        Err(Error::BoardRequired { boards }) => assert_eq!(boards, ["black-pill", "other"]),
        other => panic!("{other:?}"),
    }
    assert!(simulator.operations().is_empty());
    let (result, _, _) = flash(
        &manifest,
        LAYOUT,
        DfuConfiguration::stm32f411(),
        &FlashOptions {
            board_identifier: Some("other".into()),
            ..FlashOptions::default()
        },
    );
    assert_eq!(result.unwrap().board, "other");
}

#[test]
fn a_serial_board_is_refused() {
    let (result, simulator, _) = flash(
        &format!("{MANIFEST}{SERIAL_BOARD}"),
        LAYOUT,
        DfuConfiguration::stm32f411(),
        &FlashOptions {
            board_identifier: Some("uno".into()),
            ..FlashOptions::default()
        },
    );
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    let message = error.to_string();
    assert!(message.contains("\"uno\""), "{message}");
    assert!(message.contains("stk500v1"), "{message}");
    assert!(simulator.operations().is_empty());
}

#[test]
fn refuses_a_layout_in_which_a_partition_shares_a_page_before_the_first_erase() {
    let (result, simulator, _) = flash(
        MANIFEST,
        SHARED_PAGE_LAYOUT,
        DfuConfiguration::stm32f411(),
        &FlashOptions::default(),
    );
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    let message = error.to_string();
    assert!(message.contains("\"application\""), "{message}");
    assert!(message.contains("\"storage\""), "{message}");
    // The image ends at 0x21388, in the page 0x20000..0x40000, and the partition starts at
    // 0x30000: the message tells the addresses and where to move the partition.
    assert!(message.contains("0x21388"), "{message}");
    assert!(message.contains("0x20000..0x40000"), "{message}");
    assert!(message.contains("0x30000"), "{message}");
    assert!(message.contains("0x40000 or later"), "{message}");
    assert!(!erases_or_writes(&simulator), "{message}");
}

#[test]
fn erase_all_does_not_need_the_pages_to_hold_one_partition() {
    // `--erase-all` erases every page that the host can write: no partition is hurt by surprise.
    let (result, simulator, _) = flash(
        MANIFEST,
        SHARED_PAGE_LAYOUT,
        DfuConfiguration::stm32f411(),
        &FlashOptions {
            erase_all: true,
            ..FlashOptions::default()
        },
    );
    // The partition "bootloader" is not written, and the image starts on a page: the plan holds.
    result.unwrap();
    assert!(simulator.application_started());
}

#[test]
fn a_layout_without_the_base_address_of_the_flash_fails_before_the_first_erase() {
    let layout = LAYOUT.replace("base-address = 0x0800_0000\n", "");
    let (result, simulator, _) = flash(
        MANIFEST,
        &layout,
        DfuConfiguration::stm32f411(),
        &FlashOptions::default(),
    );
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input, "{error}");
    let message = error.to_string();
    assert!(message.contains("0x0"), "{message}");
    assert!(
        message.contains("Set \"base-address\" in the layout to 0x8000000"),
        "{message}"
    );
    assert!(!erases_or_writes(&simulator));
}

#[test]
fn a_device_that_cannot_upload_is_not_verified() {
    // DFU 1.1: it can download and it is manifestation tolerant, and it cannot upload.
    let manifest = r#"
[[board]]
identifier = "bare"
protocol = "dfu"
chip = "dfu"
bootloader-devices = [{ vendor = 0x1209, product = 0x0002 }]
[[board.image]]
offset = 0
path = "application.bin"
"#;
    let (result, simulator, _) = flash(
        manifest,
        LAYOUT,
        DfuConfiguration::dfu_1_1().with_attributes(0x05),
        &FlashOptions::default(),
    );
    let report = result.unwrap();
    assert!(!report.verified);
    assert_eq!(report.warnings, [Warning::NotVerifiedDfu]);
    assert_eq!(&simulator.flash()[..5000], application().as_slice());
    assert!(
        Warning::NotVerifiedDfu
            .to_string()
            .contains("was not verified")
    );
}

#[test]
fn a_host_that_cannot_reset_the_bus_gets_a_warning_after_a_good_flash() {
    // A DFU 1.1 device that waits for a bus reset after the download, as on Windows, where the
    // host cannot send one: the bytes are written, and the board stays in its bootloader.
    let manifest = r#"
[[board]]
identifier = "bare"
protocol = "dfu"
chip = "dfu"
bootloader-devices = [{ vendor = 0x1209, product = 0x0002 }]
[[board.image]]
offset = 0
path = "application.bin"
"#;
    let (result, simulator, recorder) = flash(
        manifest,
        LAYOUT,
        DfuConfiguration::dfu_1_1()
            .with_attributes(0x01)
            .without_reset(),
        &FlashOptions::default(),
    );
    let report = result.unwrap();
    assert!(!report.verified);
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| matches!(warning, Warning::ResetFailed { .. })),
        "{:?}",
        report.warnings
    );
    assert!(!simulator.application_started());
    assert!(
        recorder
            .messages
            .iter()
            .any(|message| message.contains("did not leave its bootloader")),
        "{:?}",
        recorder.messages
    );
}

#[test]
fn a_failure_resets_the_board_and_keeps_the_error() {
    let (result, simulator, _) = flash(
        MANIFEST,
        LAYOUT,
        DfuConfiguration::stm32f411().with_fault(Fault::Fail {
            target: nanoflash::testing::Target::Write,
            status: 0x03,
        }),
        &FlashOptions::default(),
    );
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device, "{error}");
    assert!(error.to_string().contains("errWRITE"), "{error}");
    assert!(error.to_string().contains("0x08000000"), "{error}");
    assert!(simulator.application_started());
}

/// What a sink received: the offset of the first chunk, and every byte.
#[derive(Default)]
struct Bytes(Option<u64>, Vec<u8>);

impl ReadSink for Bytes {
    fn write(&mut self, offset: u64, chunk: &[u8]) -> Result<(), String> {
        let start = *self.0.get_or_insert(offset);
        assert_eq!(
            offset,
            start + self.1.len() as u64,
            "chunks follow each other"
        );
        self.1.extend_from_slice(chunk);
        Ok(())
    }
}

fn read(
    range: ReadRange,
    configuration: DfuConfiguration,
) -> (Result<ReadReport, Error>, Bytes, DfuSimulator) {
    let manifest = Manifest::from_toml(MANIFEST).unwrap();
    let simulator = DfuSimulator::new(configuration);
    let mut provider = simulator.provider();
    let mut source = source(LAYOUT);
    let mut sink = Bytes::default();
    let result = block_on(read_usb(
        &manifest,
        simulator.device(),
        &mut provider,
        ReadHooks {
            source: &mut source,
            progress: &mut (),
            sink: &mut sink,
        },
        &ReadOptions {
            board_identifier: None,
            range,
            backend: BackendOptions::default(),
        },
    ));
    (result, sink, simulator)
}

#[test]
fn reads_the_flash_of_a_dfuse_board() {
    let (result, bytes, simulator) = read(ReadRange::Flash, DfuConfiguration::stm32f411());
    let report = result.unwrap();
    assert_eq!(report.board, "black-pill");
    assert_eq!((report.offset, report.size), (0, 0x8_0000));
    assert_eq!(bytes.1.len(), 0x8_0000);
    assert!(simulator.application_started());
    assert!(!erases_or_writes(&simulator));
}

#[test]
fn reads_a_partition_of_the_layout() {
    let (result, bytes, _) = read(
        ReadRange::Partition("storage".into()),
        DfuConfiguration::stm32f411(),
    );
    let report = result.unwrap();
    assert_eq!(report.partition.as_deref(), Some("storage"));
    assert_eq!((report.offset, report.size), (0x6_0000, 0x2_0000));
    assert_eq!(bytes.1.len(), 0x2_0000);
}

#[test]
fn a_read_protected_device_is_not_unprotected() {
    let (result, _, simulator) = read(
        ReadRange::Flash,
        DfuConfiguration::stm32f411().with_fault(Fault::ReadProtected),
    );
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device, "{error}");
    assert!(error.to_string().contains("read protection"), "{error}");
    assert!(
        !simulator
            .operations()
            .contains(&DeviceOperation::ReadUnprotect)
    );
    assert!(!simulator.operations().contains(&DeviceOperation::MassErase));
}

#[test]
fn a_partition_that_the_layout_lacks_is_refused_before_the_device_is_touched() {
    let (result, _, simulator) = read(
        ReadRange::Partition("missing".into()),
        DfuConfiguration::stm32f411(),
    );
    assert!(matches!(result, Err(Error::ReadPartition { .. })));
    assert!(simulator.operations().is_empty());
}

#[test]
fn detects_a_device_in_the_dfu_mode() {
    let simulator = DfuSimulator::new(DfuConfiguration::stm32f411());
    let mut provider = simulator.provider();
    let chip = block_on(detect_usb(
        simulator.device(),
        &mut provider,
        &BackendOptions::default(),
        &mut (),
    ))
    .unwrap();
    assert_eq!(chip.chip, "stm32");
    assert_eq!(chip.flash_size, Some(0x8_0000));
    let usb = chip.usb.unwrap();
    assert_eq!((usb.vendor, usb.product), (0x0483, 0xdf11));
    // The device was in the DFU mode already, as when the user held BOOT0: it stays there.
    assert!(!simulator.application_started());
    assert!(simulator.is_in_dfu_mode());
    assert!(!erases_or_writes(&simulator));
}

fn detect_application(
    configuration: DfuConfiguration,
) -> (Result<ChipInformation, Error>, DfuSimulator, Recorder) {
    detect_application_as(configuration, 0x0483, 0xdf11)
}

fn detect_application_as(
    configuration: DfuConfiguration,
    vendor: u16,
    product: u16,
) -> (Result<ChipInformation, Error>, DfuSimulator, Recorder) {
    let simulator = DfuSimulator::new(configuration.in_runtime_mode());
    let mut provider = simulator.provider();
    let mut recorder = Recorder::default();
    let options = BackendOptions {
        bootloader_devices: vec![DeviceFilter {
            vendor,
            product: Some(product),
            serial_number: None,
        }],
        ..BackendOptions::default()
    };
    let result = block_on(detect_usb(
        simulator.device(),
        &mut provider,
        &options,
        &mut recorder,
    ));
    (result, simulator, recorder)
}

#[test]
fn detects_an_application_and_resets_it_into_its_application_again() {
    let (result, simulator, recorder) = detect_application(DfuConfiguration::stm32f411());
    let chip = result.unwrap();
    assert_eq!(chip.flash_size, Some(0x8_0000));
    assert!(simulator.application_started());
    assert!(!erases_or_writes(&simulator));
    assert!(
        recorder
            .messages
            .iter()
            .all(|text| !text.contains("could not reset"))
    );
}

#[test]
fn a_dfu_1_1_device_that_detaches_itself_gets_the_bus_reset_after_a_detect() {
    // `bitWillDetach` and not manifestation tolerant: the device detaches by itself after a
    // download only. After a detect it waits for the bus reset.
    let (result, simulator, _) = detect_application_as(
        DfuConfiguration::dfu_1_1().with_attributes(0x0b),
        0x1209,
        0x0002,
    );
    assert_eq!(result.unwrap().chip, "dfu");
    assert!(simulator.operations().contains(&DeviceOperation::Reset));
}

#[test]
fn a_host_that_cannot_reset_the_bus_keeps_the_chip_and_asks_to_unplug_the_board() {
    let (result, _, recorder) = detect_application_as(
        DfuConfiguration::dfu_1_1()
            .with_attributes(0x0b)
            .without_reset(),
        0x1209,
        0x0002,
    );
    assert_eq!(result.unwrap().chip, "dfu");
    assert!(
        recorder
            .messages
            .iter()
            .any(|text| text.contains("unplug the board and plug it in again")),
        "{:?}",
        recorder.messages
    );
}

#[test]
fn a_failed_reset_after_a_detect_is_a_message_and_the_chip_is_kept() {
    let (result, simulator, recorder) =
        detect_application(DfuConfiguration::stm32f411().with_fault(Fault::Stall { request: 1 }));
    let chip = result.unwrap();
    assert_eq!(chip.chip, "stm32");
    assert!(!simulator.application_started());
    assert!(
        recorder
            .messages
            .iter()
            .any(|text| text.contains("could not reset into the application")),
        "{:?}",
        recorder.messages
    );
}

#[test]
fn detects_a_dfu_1_1_device_without_a_flash_size() {
    let simulator = DfuSimulator::new(DfuConfiguration::dfu_1_1());
    let mut provider = simulator.provider();
    let chip = block_on(detect_usb(
        simulator.device(),
        &mut provider,
        &BackendOptions::default(),
        &mut (),
    ))
    .unwrap();
    assert_eq!(chip.chip, "dfu");
    assert_eq!(chip.flash_size, None);
}

#[test]
fn the_system_bootloader_of_an_stm32_chip_speaks_dfu() {
    use nanoflash::flash::protocol_for_identity;
    use nanoflash::manifest::Protocol;
    use nanoflash::transport::UsbIdentity;
    let identity = |vendor, product| UsbIdentity {
        vendor,
        product,
        serial_number: None,
    };
    assert_eq!(
        protocol_for_identity(&identity(0x0483, 0xdf11)),
        Some(Protocol::Dfu)
    );
    assert_eq!(protocol_for_identity(&identity(0x0483, 0x5740)), None);
}
