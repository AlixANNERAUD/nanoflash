//! DFU sessions of an STM32F411 in the DFU mode, as transcripts, replayed through `flash_usb`,
//! `read_usb` and `detect_usb`.
//!
//! The transcripts come from the DFU simulator of `nanoflash-testing`, recorded through
//! `record_usb`. They were NOT recorded on a board: the simulator and the engine agree on them,
//! and nothing tells that a real device answers the same. The test
//! `the_transcripts_are_what_the_simulator_records` records them again and compares the text.
//! Set `NANOFLASH_UPDATE_TRANSCRIPTS=1` to write the files again after a change of the engine or
//! of the simulator.

use std::collections::BTreeMap;
use std::path::PathBuf;

use nanoflash::backend::{BackendOptions, ReadSink};
use nanoflash::flash::{
    FlashOptions, FlashReport, Hooks, ReadHooks, ReadOptions, ReadRange, ReadReport, detect_usb,
    flash_usb, read_usb,
};
use nanoflash::manifest::Manifest;
use nanoflash::testing::{
    DfuConfiguration, DfuSimulator, Fault, MemorySource, UsbTranscript, record_usb, replay_usb,
};
use nanoflash::{Error, ErrorClass};
use pollster::block_on;

const HEADER: &str = "# A session of the system bootloader of an STM32F411 (DfuSe). Made from the DFU simulator of\n# nanoflash-testing. Not recorded on hardware: the simulator and the engine agree on it, and\n# nothing tells that a real device answers the same.\n";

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
"#;

/// The layout and the image are files that the tests of the browser package read too
/// (`web/test/dfu.test.mjs`), so that both replay the same sessions.
const LAYOUT: &str = include_str!("layouts/stm32f411-dfu.toml");

/// An image of 300 bytes: one block of 2048 bytes.
const IMAGE: &[u8] = include_bytes!("images/stm32f411-application.bin");

fn source() -> MemorySource {
    let mut files = BTreeMap::new();
    files.insert("layout.toml".to_string(), LAYOUT.as_bytes().to_vec());
    files.insert("application.bin".to_string(), IMAGE.to_vec());
    MemorySource { files }
}

#[derive(Default)]
struct Bytes(Vec<u8>);

impl ReadSink for Bytes {
    fn write(&mut self, _offset: u64, chunk: &[u8]) -> Result<(), String> {
        self.0.extend_from_slice(chunk);
        Ok(())
    }
}

/// What a session does: the same function runs over the simulator and over a transcript.
#[derive(Clone, Copy)]
enum Session {
    Detect,
    Flash,
    /// A flash of a device that runs its application: the backend detaches it, and the provider
    /// opens the device again in the DFU mode.
    FlashDetached,
    Read,
}

enum Outcome {
    Detected(Box<nanoflash::backend::ChipInformation>),
    Flashed(Box<Result<FlashReport, Error>>),
    Read(Box<Result<ReadReport, Error>>, Vec<u8>),
}

async fn run<P: nanoflash::transport::UsbProvider>(
    session: Session,
    device: P::Device,
    provider: &mut P,
) -> Outcome {
    // The board without the reset `none` detaches an application. It lists the identity of the
    // application, so that the device is the board, and waits for the identity of the DFU mode
    // that `bootloader-devices` lists.
    let text = match session {
        Session::FlashDetached => MANIFEST.replace(
            "reset = \"none\"\n",
            "application-devices = [{ vendor = 0x0483, product = 0x5740 }]\n",
        ),
        _ => MANIFEST.to_string(),
    };
    let manifest = Manifest::from_toml(&text).unwrap();
    let mut source = source();
    match session {
        Session::Detect => Outcome::Detected(Box::new(
            detect_usb(device, provider, &BackendOptions::default(), &mut ())
                .await
                .unwrap(),
        )),
        Session::Flash | Session::FlashDetached => Outcome::Flashed(Box::new(
            flash_usb(
                &manifest,
                device,
                provider,
                Hooks {
                    source: &mut source,
                    verifier: &mut (),
                    progress: &mut (),
                },
                &FlashOptions::default(),
            )
            .await,
        )),
        Session::Read => {
            let mut sink = Bytes::default();
            let result = read_usb(
                &manifest,
                device,
                provider,
                ReadHooks {
                    source: &mut source,
                    progress: &mut (),
                    sink: &mut sink,
                },
                &ReadOptions {
                    board_identifier: None,
                    range: ReadRange::Region(nanoflash::backend::Region {
                        offset: 0,
                        size: 0x1000,
                    }),
                    backend: BackendOptions::default(),
                },
            )
            .await;
            Outcome::Read(Box::new(result), sink.0)
        }
    }
}

/// Records `session` against the simulator of `configuration`: the outcome and the text.
fn record(session: Session, configuration: DfuConfiguration) -> (Outcome, String) {
    let simulator = DfuSimulator::new(configuration);
    let (device, mut provider) = record_usb(simulator.device(), simulator.provider());
    let outcome = block_on(run(session, device, &mut provider));
    let text = format!("{HEADER}{}", provider.transcript());
    (outcome, text)
}

/// Replays `session` over the committed transcript `name`.
fn replay(session: Session, name: &str) -> Outcome {
    let transcript = UsbTranscript::parse(&text(name)).unwrap();
    let (device, mut provider) = replay_usb(transcript);
    let outcome = block_on(run(session, device, &mut provider));
    provider
        .finish()
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    outcome
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/transcripts/dfu")
        .join(name)
}

fn text(name: &str) -> String {
    std::fs::read_to_string(path(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// The sessions: the file, what it does and the device.
fn sessions() -> Vec<(&'static str, Session, DfuConfiguration)> {
    let device = DfuConfiguration::stm32f411;
    vec![
        ("stm32f411-detect.txt", Session::Detect, device()),
        ("stm32f411-flash.txt", Session::Flash, device()),
        (
            "stm32f411-detach-flash.txt",
            Session::FlashDetached,
            device().in_runtime_mode(),
        ),
        ("stm32f411-read.txt", Session::Read, device()),
        (
            "stm32f411-read-protected.txt",
            Session::Read,
            device().with_fault(Fault::ReadProtected),
        ),
        (
            "stm32f411-stall.txt",
            Session::Flash,
            device().with_fault(Fault::Stall { request: 1 }),
        ),
        (
            "stm32f411-busy.txt",
            Session::Flash,
            device().with_fault(Fault::PollTimeout(250)),
        ),
    ]
}

#[test]
fn the_transcripts_are_what_the_simulator_records() {
    for (name, session, configuration) in sessions() {
        let (_, recorded) = record(session, configuration);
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
fn every_transcript_says_that_it_was_not_recorded_on_hardware() {
    for (name, _, _) in sessions() {
        assert!(text(name).starts_with(HEADER), "{name}");
        assert!(text(name).contains("Not recorded on hardware"), "{name}");
    }
}

#[test]
fn detects_a_device_from_the_transcript() {
    let Outcome::Detected(chip) = replay(Session::Detect, "stm32f411-detect.txt") else {
        unreachable!()
    };
    assert_eq!(chip.chip, "stm32");
    assert_eq!(chip.flash_size, Some(0x8_0000));
    let usb = chip.usb.clone().unwrap();
    assert_eq!((usb.vendor, usb.product), (0x0483, 0xdf11));
}

#[test]
fn flashes_verifies_and_leaves_from_the_transcript() {
    let Outcome::Flashed(result) = replay(Session::Flash, "stm32f411-flash.txt") else {
        unreachable!()
    };
    let report = result.unwrap();
    assert!(report.verified);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.images[0].size, 300);
    // The transcript holds the bytes of the image, so that a replay checks them.
    assert!(text("stm32f411-flash.txt").contains("00 01 02 03 04 05 06 07 08 09 0a 0b"));
}

#[test]
fn reads_the_flash_from_the_transcript() {
    let Outcome::Read(result, bytes) = replay(Session::Read, "stm32f411-read.txt") else {
        unreachable!()
    };
    let report = result.unwrap();
    assert_eq!(report.size, 0x1000);
    assert_eq!(bytes.len(), 0x1000);
    assert!(bytes.iter().all(|byte| *byte == 0xff));
}

#[test]
fn a_read_protected_device_gives_an_explanation_from_the_transcript() {
    let Outcome::Read(result, bytes) = replay(Session::Read, "stm32f411-read-protected.txt") else {
        unreachable!()
    };
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert!(error.to_string().contains("read protection"), "{error}");
    assert!(bytes.is_empty());
    // The session never sends the read unprotect command (DFU_DNLOAD block 0, command 0x92).
    assert!(!text("stm32f411-read-protected.txt").contains("21 92"));
}

#[test]
fn a_stall_fails_the_flash_and_the_board_is_left_from_the_transcript() {
    let Outcome::Flashed(result) = replay(Session::Flash, "stm32f411-stall.txt") else {
        unreachable!()
    };
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device, "{error}");
    assert!(error.to_string().contains("stall"), "{error}");
    assert!(text("stm32f411-stall.txt").contains("! stall"));
}

#[test]
fn a_busy_device_is_waited_for_as_the_transcript_says() {
    let Outcome::Flashed(result) = replay(Session::Flash, "stm32f411-busy.txt") else {
        unreachable!()
    };
    assert!(result.unwrap().verified);
    assert!(text("stm32f411-busy.txt").contains("! sleep 250"));
}

#[test]
fn an_application_is_detached_and_flashed_from_the_transcript() {
    let Outcome::Flashed(result) = replay(Session::FlashDetached, "stm32f411-detach-flash.txt")
    else {
        unreachable!()
    };
    let report = result.unwrap();
    assert!(report.verified);
    // The device that the session opens first is the application. The provider then opens the
    // device of the DFU mode.
    let transcript = text("stm32f411-detach-flash.txt");
    assert!(transcript.contains("! identity 0483:5740 377A35643238"));
    assert!(transcript.contains("! reopen 0483:df11 377A35643238 class=fe/01/02"));
}
