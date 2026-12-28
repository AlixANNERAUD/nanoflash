//! Sessions of the serial bootloader of an STM32 through `flash`, `read` and `detect`: on the
//! simulator of `nanoflash-testing`, then from transcripts.
//!
//! The transcripts come from the simulator. They were NOT recorded on a board: the simulator and
//! the engine agree on them, and nothing tells that a real chip answers the same. The test
//! `the_transcripts_are_what_the_simulator_records` records them again and compares the text.
//! Set `NANOFLASH_UPDATE_TRANSCRIPTS=1` to write the files again after a change of the engine or
//! of the simulator.

use std::collections::BTreeMap;
use std::path::PathBuf;

use nanoflash::backend::{ChipInformation, ProgressEvent};
use nanoflash::flash::{
    FlashOptions, FlashReport, Hooks, ReadHooks, ReadOptions, ReadRange, ReadReport, Warning,
    detect, flash, read,
};
use nanoflash::manifest::{Manifest, Protocol};
use nanoflash::testing::{
    MemorySource, Stm32SerialConfiguration, Stm32SerialFault, Stm32SerialOperation,
    Stm32SerialSimulator, Transcript, record, replay,
};
use nanoflash::transport::PortProvider;
use nanoflash::{Error, ErrorClass};
use pollster::block_on;

const HEADER: &str = "# A session of the serial bootloader in the ROM of an STM32 (AN3155). Made from the simulator of\n# nanoflash-testing. Not recorded on hardware: the simulator and the engine agree on it, and\n# nothing tells that a real chip answers the same.\n";

/// The manifest, the layout and the image are files that the tests of the browser package read
/// too, so that both replay the same sessions.
const MANIFEST: &str = include_str!("boards/stm32f103-serial.json");
const LAYOUT: &str = include_str!("layouts/stm32f103-serial.toml");
const IMAGE: &[u8] = include_bytes!("images/stm32f411-application.bin");

/// The offset of the partition `storage`, and its size.
const STORAGE: usize = 0xf000;

#[derive(Default)]
struct Messages(Vec<String>);

impl nanoflash::backend::Progress for Messages {
    fn report(&mut self, _event: ProgressEvent) {}
    fn message(&mut self, text: &str) {
        self.0.push(text.into());
    }
}

/// A board of the tests: its manifest and its layout.
struct Files {
    manifest: String,
    layout: String,
}

impl Default for Files {
    fn default() -> Self {
        Files {
            manifest: MANIFEST.into(),
            layout: LAYOUT.into(),
        }
    }
}

impl Files {
    fn manifest(&self) -> Manifest {
        Manifest::from_json(&self.manifest).unwrap()
    }

    fn source(&self) -> MemorySource {
        let mut files = BTreeMap::new();
        files.insert(
            "../layouts/stm32f103-serial.toml".to_string(),
            self.layout.as_bytes().to_vec(),
        );
        files.insert(
            "../images/stm32f411-application.bin".to_string(),
            IMAGE.to_vec(),
        );
        MemorySource { files }
    }

    async fn flash<P: PortProvider>(
        &self,
        port: P::Port,
        provider: &mut P,
        options: &FlashOptions,
        messages: &mut Messages,
    ) -> Result<FlashReport, Error> {
        let hooks = Hooks {
            source: &mut self.source(),
            verifier: &mut (),
            progress: messages,
        };
        flash(&self.manifest(), port, provider, hooks, options).await
    }

    async fn read<P: PortProvider>(
        &self,
        port: P::Port,
        provider: &mut P,
        partition: &str,
    ) -> (Result<ReadReport, Error>, Vec<u8>) {
        let mut bytes = Vec::new();
        let mut sink = |_offset: u64, chunk: &[u8]| {
            bytes.extend_from_slice(chunk);
            Ok(())
        };
        let hooks = ReadHooks {
            source: &mut self.source(),
            progress: &mut (),
            sink: &mut sink,
        };
        let options = ReadOptions {
            board_identifier: None,
            range: ReadRange::Partition(partition.into()),
            backend: Default::default(),
        };
        let report = read(&self.manifest(), port, provider, hooks, &options).await;
        (report, bytes)
    }
}

/// Flashes a simulator with the board of `files`.
fn flash_simulator(
    simulator: &Stm32SerialSimulator,
    files: &Files,
    options: &FlashOptions,
) -> (Result<FlashReport, Error>, String) {
    let mut messages = Messages::default();
    let mut provider = simulator.provider();
    let result = block_on(files.flash(simulator.port(), &mut provider, options, &mut messages));
    (result, messages.0.join("\n"))
}

#[test]
fn flash_keeps_the_other_partition_and_starts_the_application() {
    let simulator = Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103());
    assert!(simulator.load_flash(STORAGE, &[0x42; 0x1000]));
    let (result, _) = flash_simulator(&simulator, &Files::default(), &FlashOptions::default());
    let report = result.unwrap();
    assert_eq!(
        (report.board.as_str(), report.verified),
        ("blue-pill", true)
    );
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert!(simulator.application_runs());
    let flash = simulator.flash();
    assert_eq!(&flash[..IMAGE.len()], IMAGE);
    assert_eq!(&flash[STORAGE..STORAGE + 0x1000], &[0x42; 0x1000]);
}

#[test]
fn erase_all_erases_the_whole_flash() {
    let simulator = Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103());
    assert!(simulator.load_flash(0x1_f000, &[0x42; 0x1000]));
    let options = FlashOptions {
        erase_all: true,
        ..FlashOptions::default()
    };
    let (result, _) = flash_simulator(&simulator, &Files::default(), &options);
    result.unwrap();
    let flash = simulator.flash();
    assert_eq!(&flash[..IMAGE.len()], IMAGE);
    assert!(flash[IMAGE.len()..].iter().all(|byte| *byte == 0xff));
}

#[test]
fn a_board_with_another_chip_is_not_flashed() {
    let simulator = Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f411());
    let (result, _) = flash_simulator(&simulator, &Files::default(), &FlashOptions::default());
    let error = result.unwrap_err();
    assert!(matches!(error, Error::WrongChip { .. }), "{error}");
    let changed = simulator.operations().into_iter().any(|operation| {
        matches!(
            operation,
            Stm32SerialOperation::Erase(_) | Stm32SerialOperation::Write { .. }
        )
    });
    assert!(!changed);
}

#[test]
fn a_layout_at_another_base_address_is_refused_before_the_connection() {
    let files = Files {
        layout: LAYOUT.replace("0x0800_0000", "0"),
        ..Files::default()
    };
    let simulator = Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103());
    let (result, _) = flash_simulator(&simulator, &files, &FlashOptions::default());
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    assert!(
        error.to_string().contains("base-address = 0x8000000"),
        "{error}"
    );
    let mut provider = simulator.provider();
    let (result, _) = block_on(files.read(simulator.port(), &mut provider, "storage"));
    assert_eq!(result.unwrap_err(), error);
    assert!(simulator.operations().is_empty());
}

#[test]
fn a_partition_in_the_last_page_of_an_image_is_refused() {
    // The image ends in the first page of 1 KiB, and `storage` starts in the same page.
    let files = Files {
        layout: LAYOUT
            .replace("\"1 KiB\"", "512")
            .replace("\"60 KiB\"", "512"),
        ..Files::default()
    };
    let simulator = Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103());
    let (result, _) = flash_simulator(&simulator, &files, &FlashOptions::default());
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    assert!(
        error.to_string().contains("the partition \"storage\""),
        "{error}"
    );
}

#[test]
fn a_failed_write_keeps_the_board_in_its_bootloader() {
    let fault = Stm32SerialFault::Refuse(0x31);
    let simulator =
        Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103().with_fault(fault));
    let (result, messages) =
        flash_simulator(&simulator, &Files::default(), &FlashOptions::default());
    assert_eq!(result.unwrap_err().class(), ErrorClass::Device);
    assert!(
        messages.contains("the board stays in its bootloader"),
        "{messages}"
    );
    assert!(!simulator.application_runs());
}

#[test]
fn a_start_that_fails_after_a_good_flash_is_a_warning() {
    let fault = Stm32SerialFault::Refuse(0x21);
    let simulator =
        Stm32SerialSimulator::new(Stm32SerialConfiguration::stm32f103().with_fault(fault));
    let (result, _) = flash_simulator(&simulator, &Files::default(), &FlashOptions::default());
    let warnings = result.unwrap().warnings;
    assert!(
        matches!(warnings.as_slice(), [Warning::ResetFailed { .. }]),
        "{warnings:?}"
    );
}

/// What a session does: the same function runs over the simulator and over a transcript.
#[derive(Clone, Copy)]
enum Session {
    Detect,
    Flash,
    Read,
}

#[derive(Debug)]
enum Outcome {
    Detected(Result<ChipInformation, Error>),
    Flashed(Box<Result<FlashReport, Error>>),
    Read(Result<ReadReport, Error>, Vec<u8>),
}

async fn run<P: PortProvider>(session: Session, port: P::Port, provider: &mut P) -> Outcome {
    let files = Files::default();
    match session {
        Session::Detect => {
            Outcome::Detected(detect(port, provider, Some(Protocol::Stm32Serial), &mut ()).await)
        }
        Session::Flash => {
            let mut messages = Messages::default();
            let options = FlashOptions::default();
            let report = files.flash(port, provider, &options, &mut messages).await;
            Outcome::Flashed(Box::new(report))
        }
        Session::Read => {
            let (report, bytes) = files.read(port, provider, "storage").await;
            Outcome::Read(report, bytes)
        }
    }
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/transcripts/stm32-serial")
        .join(name)
}

fn text(name: &str) -> String {
    std::fs::read_to_string(path(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// Replays `session` over the committed transcript `name`.
fn replayed(session: Session, name: &str) -> Outcome {
    let (port, mut provider) = replay(Transcript::parse(&text(name)).unwrap());
    let outcome = block_on(run(session, port, &mut provider));
    provider
        .finish()
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    outcome
}

/// The sessions: the file, what it does and the chip.
fn sessions() -> [(&'static str, Session, Stm32SerialConfiguration); 5] {
    let chip = Stm32SerialConfiguration::stm32f103;
    [
        ("stm32f103-detect.txt", Session::Detect, chip()),
        (
            "stm32f411-detect.txt",
            Session::Detect,
            Stm32SerialConfiguration::stm32f411(),
        ),
        ("stm32f103-flash.txt", Session::Flash, chip()),
        ("stm32f103-read.txt", Session::Read, chip()),
        (
            "stm32f103-read-protected.txt",
            Session::Flash,
            chip().with_read_protection(),
        ),
    ]
}

#[test]
fn the_transcripts_are_what_the_simulator_records() {
    for (name, session, configuration) in sessions() {
        let simulator = Stm32SerialSimulator::new(configuration);
        let (port, mut provider) = record(simulator.port(), simulator.provider());
        block_on(run(session, port, &mut provider));
        let recorded = format!("{HEADER}{}", provider.transcript());
        if std::env::var_os("NANOFLASH_UPDATE_TRANSCRIPTS").is_some() {
            std::fs::write(path(name), &recorded).unwrap();
        }
        assert_eq!(
            text(name),
            recorded,
            "{name} is not what the simulator records: NANOFLASH_UPDATE_TRANSCRIPTS=1 writes it"
        );
    }
}

#[test]
fn detects_from_the_transcripts() {
    for (name, expected, size) in [
        ("stm32f103-detect.txt", "stm32f103", 128),
        ("stm32f411-detect.txt", "stm32f411", 512),
    ] {
        let Outcome::Detected(Ok(chip)) = replayed(Session::Detect, name) else {
            panic!("{name}")
        };
        assert_eq!(
            (chip.chip.as_str(), chip.flash_size),
            (expected, Some(size * 1024))
        );
    }
}

#[test]
fn flashes_from_the_transcript() {
    let Outcome::Flashed(report) = replayed(Session::Flash, "stm32f103-flash.txt") else {
        unreachable!()
    };
    let report = report.unwrap();
    assert!(report.verified && report.warnings.is_empty(), "{report:?}");
}

#[test]
fn reads_from_the_transcript() {
    // The flash is empty, so the application cannot start: the bytes are still given.
    let Outcome::Read(report, bytes) = replayed(Session::Read, "stm32f103-read.txt") else {
        unreachable!()
    };
    let warnings = report.unwrap().warnings;
    assert!(
        matches!(warnings.as_slice(), [Warning::ResetFailed { .. }]),
        "{warnings:?}"
    );
    assert_eq!(bytes, [0xff; 0x1000]);
}

#[test]
fn a_read_protected_chip_is_refused_from_the_transcript() {
    let Outcome::Flashed(report) = replayed(Session::Flash, "stm32f103-read-protected.txt") else {
        unreachable!()
    };
    let error = report.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert!(error.to_string().contains("read protection"), "{error}");
}
