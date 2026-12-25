//! Tests of the flash, the read and the detection of an ATmega16U2 over FLIP on a simulated device.

use std::collections::BTreeMap;

use nanoflash::backend::{BackendOptions, ChipInformation, Progress, ProgressEvent, Stage};
use nanoflash::flash::{
    FlashOptions, FlashReport, Hooks, ReadHooks, ReadOptions, ReadRange, ReadReport, Warning,
    detect_usb, flash_usb, read_usb,
};
use nanoflash::manifest::{Manifest, Protocol};
use nanoflash::testing::{
    FlipConfiguration, FlipFault, FlipOperation, FlipSimulator, FlipTarget, MemorySource,
};
use nanoflash::transport::UsbIdentity;
use nanoflash::{Error, ErrorClass};
use pollster::block_on;

const LAYOUT: &str = include_str!("layouts/atmega16u2-flip.toml");

/// A board with an erase entry for the full application region, as a FLIP flash needs.
const MANIFEST: &str = r#"
[[board]]
identifier = "mega2560-usb-bridge"
protocol = "flip"
chip = "atmega16u2"
layout = "layout.toml"
reset = "none"
bootloader-devices = [{ vendor = 0x03eb, product = 0x2fef }]

[[board.erase]]
partition = "application"

[[board.image]]
partition = "application"
path = "application.bin"
"#;

/// A board that erases all it can with `--erase-all` instead of an erase entry.
const ERASE_ALL_MANIFEST: &str = r#"
[[board]]
identifier = "mega2560-usb-bridge"
protocol = "flip"
chip = "atmega16u2"
layout = "layout.toml"
reset = "none"
bootloader-devices = [{ vendor = 0x03eb, product = 0x2fef }]

[[board.image]]
partition = "application"
path = "application.bin"
"#;

/// A layout with another partition inside the 12 KiB application region that no image writes.
const SHARED_LAYOUT: &str = r#"
[flash]
size = "16 KiB"
alignment = "128 B"

[[partition]]
name = "application"
role = "firmware"
offset = 0
size = "8 KiB"

[[partition]]
name = "settings"
role = "storage"
size = "4 KiB"

[[partition]]
name = "bootloader"
role = "bootloader"
offset = 0x3000
size = "4 KiB"
"#;

const SHARED_MANIFEST: &str = r#"
[[board]]
identifier = "mega2560-usb-bridge"
protocol = "flip"
chip = "atmega16u2"
layout = "layout.toml"
reset = "none"
bootloader-devices = [{ vendor = 0x03eb, product = 0x2fef }]

[[board.erase]]
offset = 0
size = "12 KiB"

[[board.image]]
partition = "application"
path = "application.bin"
"#;

const SERIAL_BOARD: &str = r#"
[[board]]
identifier = "uno"
protocol = "stk500v1"
chip = "atmega328p"
[[board.image]]
offset = 0
path = "application.bin"
"#;

fn application() -> Vec<u8> {
    (0..300u32).map(|index| (index % 251) as u8).collect()
}

fn flash_content() -> Vec<u8> {
    (0..16 * 1024u32).map(|index| (index % 251) as u8).collect()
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

fn flash_on(
    simulator: &FlipSimulator,
    manifest: &str,
    layout: &str,
    options: &FlashOptions,
) -> (Result<FlashReport, Error>, Recorder) {
    let manifest = Manifest::from_toml(manifest).unwrap();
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
    (result, recorder)
}

fn flash(
    manifest: &str,
    layout: &str,
    configuration: FlipConfiguration,
    options: &FlashOptions,
) -> (Result<FlashReport, Error>, FlipSimulator, Recorder) {
    let simulator = FlipSimulator::new(configuration);
    let (result, recorder) = flash_on(&simulator, manifest, layout, options);
    (result, simulator, recorder)
}

fn chip_erases(simulator: &FlipSimulator) -> usize {
    simulator
        .operations()
        .iter()
        .filter(|operation| {
            matches!(
                operation,
                FlipOperation::Download { data, .. } if data.as_slice() == [0x04, 0x00, 0xff]
            )
        })
        .count()
}

/// Whether the device received a chip erase or a write frame.
fn erases_or_writes(simulator: &FlipSimulator) -> bool {
    simulator
        .operations()
        .iter()
        .any(|operation| match operation {
            FlipOperation::Download { data, .. } => {
                data.as_slice() == [0x04, 0x00, 0xff] || data.first() == Some(&0x01)
            }
            _ => false,
        })
}

#[test]
fn flashes_a_300_byte_image_and_preserves_the_bootloader() {
    let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2());
    assert!(simulator.load_flash(0, &vec![0xaa; 16 * 1024]));
    let bootloader = vec![0x5a; 4 * 1024];
    assert!(simulator.load_flash(12 * 1024, &bootloader));
    let (result, recorder) = flash_on(&simulator, MANIFEST, LAYOUT, &FlashOptions::default());
    let report = result.unwrap();
    assert_eq!(report.board, "mega2560-usb-bridge");
    assert_eq!(report.chip.chip, "atmega16u2");
    assert_eq!(report.chip.protocol, Protocol::Flip);
    assert_eq!(report.chip.flash_size, Some(16 * 1024));
    assert!(report.verified);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.images.len(), 1);
    assert_eq!(report.images[0].label, "application");
    assert_eq!(report.images[0].offset, 0);
    assert_eq!(report.images[0].size, 300);
    let flash = simulator.flash();
    assert_eq!(&flash[..300], application().as_slice());
    assert!(flash[300..12 * 1024].iter().all(|byte| *byte == 0xff));
    assert_eq!(&flash[12 * 1024..], bootloader.as_slice());
    assert_eq!(chip_erases(&simulator), 1);
    assert!(simulator.application_started());
    let stages: Vec<Stage> = recorder.events.iter().map(|event| event.stage).collect();
    assert_eq!(stages.first(), Some(&Stage::Connecting));
    assert!(stages.contains(&Stage::Erasing));
    assert!(stages.contains(&Stage::Writing));
    assert!(stages.contains(&Stage::Verifying));
    assert_eq!(stages.last(), Some(&Stage::Resetting));
}

#[test]
fn erase_all_stays_in_the_application_region() {
    let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2());
    assert!(simulator.load_flash(0, &vec![0xaa; 16 * 1024]));
    let bootloader = vec![0x5a; 4 * 1024];
    assert!(simulator.load_flash(12 * 1024, &bootloader));
    let (result, _) = flash_on(
        &simulator,
        ERASE_ALL_MANIFEST,
        LAYOUT,
        &FlashOptions {
            erase_all: true,
            ..FlashOptions::default()
        },
    );
    result.unwrap();
    let flash = simulator.flash();
    assert_eq!(&flash[..300], application().as_slice());
    assert!(flash[300..12 * 1024].iter().all(|byte| *byte == 0xff));
    assert_eq!(&flash[12 * 1024..], bootloader.as_slice());
    assert_eq!(chip_erases(&simulator), 1);
    assert!(simulator.application_started());
}

#[test]
fn refuses_a_layout_with_another_partition_in_the_application_region_before_erase() {
    let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2());
    assert!(simulator.load_flash(0, &[0xaa; 128]));
    assert!(simulator.load_flash(12 * 1024, &[0x5a; 16]));
    let (result, _) = flash_on(
        &simulator,
        SHARED_MANIFEST,
        SHARED_LAYOUT,
        &FlashOptions::default(),
    );
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    let message = error.to_string();
    assert!(message.contains("\"settings\""), "{message}");
    assert!(message.contains("0x2000..0x3000"), "{message}");
    assert!(message.contains("0x0..0x3000"), "{message}");
    assert!(!erases_or_writes(&simulator));
    assert_eq!(&simulator.flash()[..128], &[0xaa; 128]);
    assert_eq!(&simulator.flash()[12 * 1024..12 * 1024 + 16], &[0x5a; 16]);
    assert!(simulator.application_started());
}

#[test]
fn a_serial_board_is_refused() {
    let (result, simulator, _) = flash(
        &format!("{MANIFEST}{SERIAL_BOARD}"),
        LAYOUT,
        FlipConfiguration::atmega16u2(),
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
fn a_verification_mismatch_leaves_the_board_in_dfu_mode() {
    let (result, simulator, recorder) = flash(
        MANIFEST,
        LAYOUT,
        FlipConfiguration::atmega16u2().with_fault(FlipFault::Mismatch { offset: 3 }),
        &FlashOptions::default(),
    );
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Verification, "{error}");
    let message = error.to_string();
    assert!(message.contains("\"application\""), "{message}");
    assert!(message.contains("0x3"), "{message}");
    assert_eq!(&simulator.flash()[..300], application().as_slice());
    assert!(!simulator.application_started());
    assert!(simulator.is_on_bus());
    assert!(
        recorder
            .events
            .iter()
            .all(|event| event.stage != Stage::Resetting)
    );
    assert!(
        recorder
            .messages
            .iter()
            .any(|message| message.contains("stays in its bootloader"))
    );
}

#[test]
fn a_failed_write_leaves_the_board_in_dfu_mode() {
    let (result, simulator, recorder) = flash(
        MANIFEST,
        LAYOUT,
        FlipConfiguration::atmega16u2().with_fault(FlipFault::Fail {
            target: FlipTarget::Write,
            status: 0x03,
        }),
        &FlashOptions::default(),
    );
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device, "{error}");
    assert!(error.to_string().contains("errWRITE"), "{error}");
    assert!(!simulator.application_started());
    assert!(simulator.is_on_bus());
    assert!(
        recorder
            .events
            .iter()
            .all(|event| event.stage != Stage::Resetting)
    );
}

#[test]
fn a_failed_erase_leaves_the_board_in_dfu_mode() {
    let (result, simulator, recorder) = flash(
        MANIFEST,
        LAYOUT,
        FlipConfiguration::atmega16u2().with_fault(FlipFault::Fail {
            target: FlipTarget::Erase,
            status: 0x04,
        }),
        &FlashOptions::default(),
    );
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device, "{error}");
    assert!(error.to_string().contains("errERASE"), "{error}");
    assert!(!simulator.application_started());
    assert!(simulator.is_on_bus());
    assert!(
        recorder
            .events
            .iter()
            .all(|event| event.stage != Stage::Resetting)
    );
}

#[test]
fn a_failed_start_after_a_good_flash_is_a_warning() {
    let (result, simulator, recorder) = flash(
        MANIFEST,
        LAYOUT,
        FlipConfiguration::atmega16u2().with_fault(FlipFault::StartStalls),
        &FlashOptions::default(),
    );
    let report = result.unwrap();
    assert!(report.verified);
    assert_eq!(report.images.len(), 1);
    assert!(matches!(
        report.warnings.as_slice(),
        [Warning::ResetFailed { .. }]
    ));
    assert!(!simulator.application_started());
    assert!(simulator.is_on_bus());
    assert!(
        recorder
            .messages
            .iter()
            .any(|message| message.contains("did not leave its bootloader"))
    );
}

#[test]
fn reads_and_flashes_the_atmel_configuration() {
    let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2_atmel());
    assert!(simulator.load_flash(0, &vec![0xaa; 12 * 1024]));
    let bootloader = vec![0x5a; 4 * 1024];
    assert!(simulator.load_flash(12 * 1024, &bootloader));
    let (result, bytes) = read_on(
        &simulator,
        MANIFEST,
        LAYOUT,
        ReadRange::Partition("application".into()),
    );
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    let message = error.to_string();
    assert!(message.contains("read protection"), "{message}");
    assert!(bytes.1.is_empty());
    assert!(!erases_or_writes(&simulator));
    assert!(
        simulator.flash()[..12 * 1024]
            .iter()
            .all(|byte| *byte == 0xaa)
    );
    simulator.enter_dfu_mode();
    let (result, recorder) = flash_on(&simulator, MANIFEST, LAYOUT, &FlashOptions::default());
    let report = result.unwrap();
    assert!(report.verified);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(&simulator.flash()[..300], application().as_slice());
    assert!(
        simulator.flash()[300..12 * 1024]
            .iter()
            .all(|byte| *byte == 0xff)
    );
    assert_eq!(&simulator.flash()[12 * 1024..], bootloader.as_slice());
    assert!(simulator.application_started());
    assert!(
        recorder
            .events
            .iter()
            .any(|event| event.stage == Stage::Erasing)
    );
}

#[derive(Default)]
struct Bytes(Option<u64>, Vec<u8>);

impl nanoflash::backend::ReadSink for Bytes {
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

fn read_on(
    simulator: &FlipSimulator,
    manifest: &str,
    layout: &str,
    range: ReadRange,
) -> (Result<ReadReport, Error>, Bytes) {
    let manifest = Manifest::from_toml(manifest).unwrap();
    let mut provider = simulator.provider();
    let mut source = source(layout);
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
    (result, sink)
}

#[test]
fn reads_the_12_kib_application_partition() {
    let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2());
    let content = flash_content();
    assert!(simulator.load_flash(0, &content));
    let (result, bytes) = read_on(
        &simulator,
        MANIFEST,
        LAYOUT,
        ReadRange::Partition("application".into()),
    );
    let report = result.unwrap();
    assert_eq!(report.board, "mega2560-usb-bridge");
    assert_eq!(report.chip.chip, "atmega16u2");
    assert_eq!(report.partition.as_deref(), Some("application"));
    assert_eq!((report.offset, report.size), (0, 12 * 1024));
    assert_eq!(bytes.1.as_slice(), &content[..12 * 1024]);
    assert_eq!(simulator.flash(), content);
    assert!(!erases_or_writes(&simulator));
    assert!(simulator.application_started());
}

#[test]
fn reads_the_whole_flash_including_the_bootloader() {
    let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2());
    let content = flash_content();
    assert!(simulator.load_flash(0, &content));
    let (result, bytes) = read_on(&simulator, MANIFEST, LAYOUT, ReadRange::Flash);
    let report = result.unwrap();
    assert_eq!((report.offset, report.size), (0, 16 * 1024));
    assert_eq!(bytes.1, content);
    assert!(!erases_or_writes(&simulator));
    assert!(simulator.application_started());
}

#[test]
fn detects_an_atmega16u2_in_flip_dfu_mode() {
    let simulator = FlipSimulator::new(FlipConfiguration::atmega16u2());
    let mut provider = simulator.provider();
    let mut recorder = Recorder::default();
    let chip = block_on(detect_usb(
        simulator.device(),
        &mut provider,
        &BackendOptions::default(),
        &mut recorder,
    ))
    .unwrap();
    assert_eq!(
        chip,
        ChipInformation {
            protocol: Protocol::Flip,
            chip: "atmega16u2".into(),
            flash_size: Some(16 * 1024),
            secure_download_mode: false,
            usb: Some(UsbIdentity {
                vendor: 0x03eb,
                product: 0x2fef,
                serial_number: None,
            }),
            writable_from: None,
            writable_to: Some(12 * 1024),
            erases_to_end: false,
        }
    );
    assert!(!simulator.application_started());
    assert!(simulator.is_on_bus());
    assert!(!erases_or_writes(&simulator));
    assert_eq!(
        recorder
            .events
            .iter()
            .filter(|event| event.stage == Stage::Connecting)
            .count(),
        1
    );
}

#[test]
fn protocol_for_identity_routes_the_atmega16u2_to_flip() {
    let identity = |vendor, product| UsbIdentity {
        vendor,
        product,
        serial_number: None,
    };
    assert_eq!(
        nanoflash::flash::protocol_for_identity(&identity(0x03eb, 0x2fef)),
        Some(Protocol::Flip)
    );
    assert_eq!(
        nanoflash::flash::protocol_for_identity(&identity(0x03eb, 0x2fee)),
        None
    );
    assert_eq!(
        nanoflash::flash::protocol_for_identity(&identity(0x03eb, 0x2ff0)),
        None
    );
}
