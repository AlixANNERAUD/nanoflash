//! PICOBOOT sessions of an RP2040 and an RP2350 in BOOTSEL mode, as transcripts, replayed through
//! `flash_usb`, `read_usb` and `detect_usb`.
//!
//! The transcripts come from the PICOBOOT simulator of `nanoflash-testing`, recorded through
//! `record_usb`. They were NOT recorded on a board: the simulator and the engine agree on them,
//! and nothing tells that a real device answers the same. The test
//! `the_transcripts_are_what_the_simulator_records` records them again and compares the text.
//! Set `NANOFLASH_UPDATE_TRANSCRIPTS=1` to write the files again after a change of the engine or
//! of the simulator.

use std::collections::BTreeMap;
use std::path::PathBuf;

use nanoflash::backend::{BackendOptions, ReadSink, Region};
use nanoflash::flash::{
    FlashOptions, FlashReport, Hooks, ReadHooks, ReadOptions, ReadRange, ReadReport, detect_usb,
    flash_usb, read_usb,
};
use nanoflash::manifest::Manifest;
use nanoflash::testing::{
    MemorySource, PicobootConfiguration, PicobootFault, PicobootSimulator, UsbTranscript,
    record_usb, replay_usb,
};
use nanoflash::transport::UsbDevice;
use nanoflash::{Error, ErrorClass};
use pollster::block_on;

const HEADER: &str = "# A session of the boot ROM of an RP2350 or an RP2040 in BOOTSEL mode (PICOBOOT). Made from the\n# PICOBOOT simulator of nanoflash-testing. Not recorded on hardware: the simulator and the\n# engine agree on it, and nothing tells that a real device answers the same.\n";

const MANIFEST: &str = r#"
[[board]]
identifier = "pico-2"
protocol = "picoboot"
chip = "rp2350"
layout = "layout.toml"
bootloader-devices = [{ vendor = 0x2e8a, product = 0x000f }]
[[board.image]]
partition = "application"
path = "application.bin"
"#;

/// The layout and the image are files that the tests of the browser package can read too, so
/// that both replay the same sessions.
const LAYOUT: &str = include_str!("layouts/rp2350-picoboot.toml");
const LAYOUT_RP2040: &str = include_str!("layouts/rp2040-picoboot.toml");

/// An image of 300 bytes: one sector to erase, two pages to write.
const IMAGE: &[u8] = include_bytes!("images/rp2350-application.bin");

/// `WRITE`, as `bCmdId`.
const WRITE: u8 = 0x05;

/// The manifest and the files of the board whose boot ROM has the USB product `product`.
fn board(product: u16) -> (Manifest, MemorySource) {
    let (manifest, layout) = if product == 0x0003 {
        let manifest = MANIFEST
            .replace("pico-2", "pico")
            .replace("rp2350", "rp2040")
            .replace("0x000f", "0x0003");
        (manifest, LAYOUT_RP2040)
    } else {
        (MANIFEST.to_string(), LAYOUT)
    };
    let mut files = BTreeMap::new();
    files.insert("layout.toml".to_string(), layout.as_bytes().to_vec());
    files.insert("application.bin".to_string(), IMAGE.to_vec());
    let manifest = Manifest::from_toml(&manifest).unwrap();
    (manifest, MemorySource { files })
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
    Read,
}

enum Outcome {
    Detected(Box<Result<nanoflash::backend::ChipInformation, Error>>),
    Flashed(Box<Result<FlashReport, Error>>),
    Read(Box<Result<ReadReport, Error>>, Vec<u8>),
}

async fn run<P: nanoflash::transport::UsbProvider>(
    session: Session,
    device: P::Device,
    provider: &mut P,
) -> Outcome {
    let (manifest, mut source) = board(device.identity().product);
    match session {
        Session::Detect => Outcome::Detected(Box::new(
            detect_usb(device, provider, &BackendOptions::default(), &mut ()).await,
        )),
        Session::Flash => Outcome::Flashed(Box::new(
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
                    range: ReadRange::Region(Region {
                        offset: 0,
                        size: 0x200,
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
fn record(session: Session, configuration: PicobootConfiguration) -> (Outcome, String) {
    let simulator = PicobootSimulator::new(configuration);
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
        .join("tests/transcripts/picoboot")
        .join(name)
}

fn text(name: &str) -> String {
    std::fs::read_to_string(path(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// The sessions: the file, what it does and the device.
fn sessions() -> Vec<(&'static str, Session, PicobootConfiguration)> {
    let device = PicobootConfiguration::rp2350;
    vec![
        ("rp2350-detect.txt", Session::Detect, device()),
        ("rp2350-flash.txt", Session::Flash, device()),
        ("rp2350-read.txt", Session::Read, device()),
        (
            "rp2350-write-refused.txt",
            Session::Flash,
            device().with_fault(PicobootFault::Fail {
                command: WRITE,
                status: 10,
            }),
        ),
        (
            "rp2350-reboot-leaves.txt",
            Session::Flash,
            device().with_fault(PicobootFault::LeaveBeforeAcknowledgement),
        ),
        (
            "rp2040-detect.txt",
            Session::Detect,
            PicobootConfiguration::rp2040(),
        ),
        (
            "rp2040-flash.txt",
            Session::Flash,
            PicobootConfiguration::rp2040(),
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
    }
}

#[test]
fn detects_an_rp2350_from_the_transcript() {
    let Outcome::Detected(chip) = replay(Session::Detect, "rp2350-detect.txt") else {
        unreachable!()
    };
    let chip = chip.unwrap();
    assert_eq!(chip.chip, "rp2350");
    // The boot ROM does not tell the size of the flash.
    assert_eq!(chip.flash_size, None);
    let usb = chip.usb.clone().unwrap();
    assert_eq!((usb.vendor, usb.product), (0x2e8a, 0x000f));
}

#[test]
fn detects_and_flashes_an_rp2040_from_the_transcripts() {
    let Outcome::Detected(chip) = replay(Session::Detect, "rp2040-detect.txt") else {
        unreachable!()
    };
    let chip = chip.unwrap();
    assert_eq!(chip.chip, "rp2040");
    assert_eq!(chip.flash_size, None);
    assert_eq!(chip.writable_to, Some(16 * 1024 * 1024));
    let Outcome::Flashed(result) = replay(Session::Flash, "rp2040-flash.txt") else {
        unreachable!()
    };
    let report = result.unwrap();
    assert!(report.verified);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
}

#[test]
fn flashes_verifies_and_reboots_from_the_transcript() {
    let Outcome::Flashed(result) = replay(Session::Flash, "rp2350-flash.txt") else {
        unreachable!()
    };
    let report = result.unwrap();
    assert!(report.verified);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.images[0].size, 300);
    // The transcript holds the bytes of the image, so that a replay checks them.
    assert!(text("rp2350-flash.txt").contains("03 0a 11 18 1f 26 2d 34"));
}

#[test]
fn reads_the_flash_from_the_transcript() {
    let Outcome::Read(result, bytes) = replay(Session::Read, "rp2350-read.txt") else {
        unreachable!()
    };
    let report = result.unwrap();
    assert_eq!(report.size, 0x200);
    assert_eq!(bytes.len(), 0x200);
    assert!(bytes.iter().all(|byte| *byte == 0xff));
}

#[test]
fn a_refused_write_names_the_status_from_the_transcript() {
    let Outcome::Flashed(result) = replay(Session::Flash, "rp2350-write-refused.txt") else {
        unreachable!()
    };
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device, "{error}");
    let message = error.to_string();
    assert!(
        message.contains("WRITE") && message.contains("NOT_PERMITTED"),
        "{message}"
    );
    assert!(text("rp2350-write-refused.txt").contains("! stall"));
}

#[test]
fn a_device_that_leaves_before_the_end_of_the_reboot_is_flashed_from_the_transcript() {
    let Outcome::Flashed(result) = replay(Session::Flash, "rp2350-reboot-leaves.txt") else {
        unreachable!()
    };
    let report = result.unwrap();
    assert!(report.verified);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
}
