//! Reading the flash of a board over transcripts: recorded from the bootloaders simavr emulates
//! (STK500v1 and STK500v2) and from the SAMD21 and Nano 33 BLE bootloaders of the SAM-BA
//! emulator, written for AVR109, which has no emulator.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use nanoflash::backend::{
    BackendOptions, Progress, ProgressEvent, ReadSink, Region, Stage, deliver_chunk,
};
use nanoflash::flash::{ReadHooks, ReadOptions, ReadRange, ReadReport, read};
use nanoflash::manifest::{Manifest, Protocol};
use nanoflash::testing::{MemorySource, ReplayProvider, Transcript, replay};
use nanoflash::{Error, ErrorClass};
use pollster::block_on;

fn path(relative: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(relative)
}

fn text(relative: &str) -> String {
    std::fs::read_to_string(path(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

fn bytes(relative: &str) -> Vec<u8> {
    std::fs::read(path(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

/// The transcript `tests/transcripts/<group>/<name>.transcript`.
fn transcript(group: &str, name: &str) -> String {
    text(&format!("transcripts/{group}/{name}.transcript"))
}

/// The bytes the read of `tests/transcripts/<group>/recorded/<name>.transcript` must give.
fn expected(group: &str, name: &str) -> Vec<u8> {
    bytes(&format!("transcripts/{group}/recorded/{name}.bin"))
}

/// What the sink received, in order.
#[derive(Default)]
struct Chunks(Vec<(u64, Vec<u8>)>);

impl ReadSink for Chunks {
    fn write(&mut self, offset: u64, chunk: &[u8]) -> Result<(), String> {
        self.0.push((offset, chunk.to_vec()));
        Ok(())
    }
}

impl Chunks {
    /// The bytes of every chunk, after checking that the chunks follow one another from `start`.
    fn contiguous_from(&self, start: u64) -> Vec<u8> {
        let mut next = start;
        let mut all = Vec::new();
        for (offset, chunk) in &self.0 {
            assert_eq!(*offset, next, "a chunk does not follow the one before");
            next += u64::try_from(chunk.len()).unwrap();
            all.extend_from_slice(chunk);
        }
        all
    }

    fn sizes(&self) -> Vec<usize> {
        self.0.iter().map(|(_, chunk)| chunk.len()).collect()
    }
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

impl Recorder {
    fn stages(&self) -> Vec<Stage> {
        let mut stages: Vec<Stage> = Vec::new();
        for event in &self.events {
            if stages.last() != Some(&event.stage) {
                stages.push(event.stage);
            }
        }
        stages
    }
}

struct Outcome {
    result: Result<ReadReport, Error>,
    chunks: Chunks,
    recorder: Recorder,
    provider: ReplayProvider,
}

fn run_with(
    manifest: &Manifest,
    transcript: &str,
    source: &mut MemorySource,
    sink: &mut dyn ReadSink,
    options: &ReadOptions,
) -> (Result<ReadReport, Error>, Recorder, ReplayProvider) {
    let (port, mut provider) = replay(Transcript::parse(transcript).unwrap());
    let mut recorder = Recorder::default();
    let result = block_on(read(
        manifest,
        port,
        &mut provider,
        ReadHooks {
            source,
            progress: &mut recorder,
            sink,
        },
        options,
    ));
    (result, recorder, provider)
}

fn options(range: ReadRange, baud_rate: Option<u32>) -> ReadOptions {
    // The reads of the Espressif transcripts go through the ROM loader, also with the feature
    // `espressif-stub`.
    options_with_stub(range, baud_rate, false)
}

fn options_with_stub(range: ReadRange, baud_rate: Option<u32>, stub: bool) -> ReadOptions {
    ReadOptions {
        board_identifier: None,
        range,
        backend: BackendOptions {
            baud_rate,
            no_stub: !stub,
            ..BackendOptions::default()
        },
    }
}

fn run(
    manifest: &Manifest,
    transcript: &str,
    source: &mut MemorySource,
    options: &ReadOptions,
) -> Outcome {
    let mut chunks = Chunks::default();
    let (result, recorder, provider) = run_with(manifest, transcript, source, &mut chunks, options);
    Outcome {
        result,
        chunks,
        recorder,
        provider,
    }
}

/// A board that no reset sequence touches and no USB identity names, as the emulators have it.
fn emulated_board(protocol: &str, chip: &str, layout: Option<&str>) -> Manifest {
    let mut text = format!(
        "[[board]]\nidentifier = \"emulated\"\nprotocol = \"{protocol}\"\nchip = \"{chip}\"\nreset = \"none\"\n"
    );
    if let Some(layout) = layout {
        writeln!(text, "layout = \"{layout}\"").unwrap();
    }
    Manifest::from_toml(&text).unwrap()
}

fn fixture_board(name: &str) -> Manifest {
    Manifest::from_toml(&text(&format!("boards/{name}.toml"))).unwrap()
}

fn layouts() -> MemorySource {
    let mut files = BTreeMap::new();
    files.insert("uno.toml".to_string(), bytes("layouts/uno.toml"));
    MemorySource { files }
}

/// Checks a successful read of `region` that gave `bytes`, and that the transcript was used up.
fn assert_read(outcome: Outcome, region: Region, bytes: &[u8]) -> Vec<usize> {
    let report = outcome.result.unwrap();
    assert_eq!((report.offset, report.size), (region.offset, region.size));
    assert_eq!(outcome.chunks.contiguous_from(region.offset), bytes);
    assert_eq!(
        outcome.recorder.stages(),
        [Stage::Connecting, Stage::Reading, Stage::Resetting]
    );
    let reading: Vec<&ProgressEvent> = outcome
        .recorder
        .events
        .iter()
        .filter(|event| event.stage == Stage::Reading)
        .collect();
    assert_eq!(reading.first().map(|event| event.done), Some(0));
    let last = reading.last().unwrap();
    assert_eq!(
        (last.offset, last.done, last.total),
        (region.offset, region.size, region.size)
    );
    assert!(
        reading.windows(2).all(|pair| pair[0].done <= pair[1].done),
        "progress went back"
    );
    assert!(
        outcome.recorder.messages.is_empty(),
        "{:?}",
        outcome.recorder.messages
    );
    outcome.provider.finish().unwrap();
    outcome.chunks.sizes()
}

/// The recorded reads of simavr's bootloaders: a range that is not on a page boundary and crosses
/// the start of the bootloader. The chunks are the parts of the pages inside the range.
#[test]
fn reads_a_range_from_the_stk500_bootloaders_of_simavr() {
    let optiboot = Region {
        offset: 0x7d40,
        size: 0x100,
    };
    let atmegaboot = Region {
        offset: 0x7740,
        size: 0x100,
    };
    let mega = Region {
        offset: 0x3_df40,
        size: 0x200,
    };
    let cases = [
        (
            "simavr-optiboot-read",
            "stk500v1",
            "atmega328p",
            None,
            optiboot,
        ),
        (
            "simavr-atmegaboot-read",
            "stk500v1",
            "atmega328p",
            Some(57_600),
            atmegaboot,
        ),
        ("simavr-mega2560-read", "stk500v2", "atmega2560", None, mega),
    ];
    for (name, protocol, chip, baud_rate, region) in cases {
        let outcome = run(
            &emulated_board(protocol, chip, None),
            &transcript("avr", &format!("recorded/{name}")),
            &mut MemorySource::default(),
            &options(ReadRange::Region(region), baud_rate),
        );
        let sizes = assert_read(outcome, region, &expected("avr", name));
        match name {
            // The 128-byte pages 0x7d00, 0x7d80 and 0x7e00, cut at both ends of the range.
            "simavr-optiboot-read" => assert_eq!(sizes, [0x40, 0x80, 0x40]),
            "simavr-atmegaboot-read" => assert_eq!(sizes, [0x40, 0x80, 0x40]),
            // The 256-byte pages 0x3de00, 0x3df00 and 0x3e000.
            _ => assert_eq!(sizes, [0xc0, 0x100, 0x40]),
        }
    }
}

#[test]
fn reads_a_partition_placed_by_the_layout() {
    // The bootloader partition of the layout of the Uno holds Optiboot.
    let name = "simavr-optiboot-read-partition";
    let outcome = run(
        &emulated_board("stk500v1", "atmega328p", Some("uno.toml")),
        &transcript("avr", &format!("recorded/{name}")),
        &mut layouts(),
        &options(ReadRange::Partition("bootloader".into()), None),
    );
    let report = outcome.result.as_ref().unwrap();
    assert_eq!(report.partition.as_deref(), Some("bootloader"));
    assert_eq!(report.board, "emulated");
    assert_eq!(report.chip.chip, "atmega328p");
    let region = Region {
        offset: 0x7e00,
        size: 0x200,
    };
    assert_eq!(
        assert_read(outcome, region, &expected("avr", name)),
        [0x80; 4]
    );
}

#[test]
fn a_partition_that_the_layout_lacks_is_refused_before_the_device_is_touched() {
    // The transcript is empty: any byte sent to the device would diverge from it.
    let manifest = emulated_board("stk500v1", "atmega328p", Some("uno.toml"));
    let outcome = run(
        &manifest,
        "",
        &mut layouts(),
        &options(ReadRange::Partition("data".into()), None),
    );
    let error = outcome.result.unwrap_err();
    assert_eq!(
        error,
        Error::ReadPartition {
            board: "emulated".into(),
            partition: "data".into(),
            known: vec!["application".into(), "bootloader".into()],
        }
    );
    assert_eq!(error.class(), ErrorClass::Input);
    assert!(outcome.chunks.0.is_empty());
    outcome.provider.finish().unwrap();

    let manifest = emulated_board("stk500v1", "atmega328p", None);
    let outcome = run(
        &manifest,
        "",
        &mut MemorySource::default(),
        &options(ReadRange::Partition("application".into()), None),
    );
    assert_eq!(
        outcome.result.unwrap_err(),
        Error::ReadPartition {
            board: "emulated".into(),
            partition: "application".into(),
            known: Vec::new(),
        }
    );
}

/// The lines that read `0x40..0xc0` from a Leonardo's Caterina bootloader: the pages at 0x0 and
/// 0x80, `A` to address a page by its word address and `g` to read it, then `E` to leave. Flash
/// byte `i` is `i ^ 0x5a`.
fn caterina_session() -> (String, Vec<u8>) {
    let flash: Vec<u8> = (0..0x100_u32)
        .map(|i| u8::try_from(i & 0xff).unwrap() ^ 0x5a)
        .collect();
    let mut lines = String::new();
    for page in [0_usize, 0x80] {
        let word = page / 2;
        writeln!(
            lines,
            "> \"A\" {:02x} {:02x}\n< \"\\r\"",
            word >> 8,
            word & 0xff
        )
        .unwrap();
        let hexadecimal: Vec<String> = flash[page..page + 0x80]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        writeln!(lines, "> \"g\" 00 80 \"F\"\n< {}", hexadecimal.join(" ")).unwrap();
    }
    lines.push_str("> \"E\"\n< \"\\r\"\n");
    (lines, flash[0x40..0xc0].to_vec())
}

#[test]
fn reads_a_range_from_caterina() {
    let (lines, expected) = caterina_session();
    let region = Region {
        offset: 0x40,
        size: 0x80,
    };
    let outcome = run(
        &fixture_board("leonardo"),
        &(transcript("avr", "connect-leonardo") + &lines),
        &mut MemorySource::default(),
        &options(ReadRange::Region(region), None),
    );
    assert_eq!(assert_read(outcome, region, &expected), [0x40, 0x40]);
}

#[test]
fn a_range_past_the_end_of_the_flash_is_refused_and_the_board_is_reset() {
    // The Uno has 0x8000 bytes of flash. Only the connection and the reset are in the transcript.
    let text = transcript("avr", "connect-uno") + "> 51 20\n< 14 10\n";
    for (offset, size, end) in [(0x7f80, 0x100, 0x8080), (0x8000, 1, 0x8001)] {
        let outcome = run(
            &fixture_board("uno"),
            &text,
            &mut MemorySource::default(),
            &options(ReadRange::Region(Region { offset, size }), None),
        );
        let error = outcome.result.unwrap_err();
        assert_eq!(
            error,
            Error::ReadOutsideFlash {
                start: offset,
                end,
                flash_size: 0x8000
            }
        );
        assert_eq!(error.class(), ErrorClass::Input);
        assert!(outcome.chunks.0.is_empty());
        outcome.provider.finish().unwrap();
    }
    // A size that overflows 64 bits is an out-of-range value, not a panic.
    let outcome = run(
        &fixture_board("uno"),
        &text,
        &mut MemorySource::default(),
        &options(
            ReadRange::Region(Region {
                offset: 1,
                size: u64::MAX,
            }),
            None,
        ),
    );
    assert_eq!(
        outcome.result.unwrap_err(),
        Error::OutOfRange {
            what: "read size".into(),
            value: u64::MAX
        }
    );
    outcome.provider.finish().unwrap();
}

#[test]
fn a_sink_that_fails_stops_the_read_and_the_board_is_reset() {
    // The recording up to the second page, then the reset.
    let recorded = transcript("avr", "recorded/simavr-optiboot-read");
    let second_page = recorded.match_indices("> 55").nth(1).unwrap().0;
    let text = recorded[..second_page].to_string() + "> 51 20\n< 14 10\n";
    let mut calls = 0;
    let mut sink = |_offset: u64, _chunk: &[u8]| -> Result<(), String> {
        calls += 1;
        Err("no space left on device".into())
    };
    let (result, _, provider) = run_with(
        &emulated_board("stk500v1", "atmega328p", None),
        &text,
        &mut MemorySource::default(),
        &mut sink,
        &options(
            ReadRange::Region(Region {
                offset: 0x7d40,
                size: 0x100,
            }),
            None,
        ),
    );
    let error = result.unwrap_err();
    assert_eq!(
        error,
        Error::ReadOutput {
            offset: 0x7d40,
            message: "no space left on device".into()
        }
    );
    assert_eq!(error.class(), ErrorClass::Input);
    assert_eq!(calls, 1);
    provider.finish().unwrap();
}

#[test]
fn deliver_chunk_names_the_offset() {
    let mut sink = |_offset: u64, _chunk: &[u8]| -> Result<(), String> { Err("full".into()) };
    assert_eq!(
        deliver_chunk(&mut sink, 0x80, &[1, 2]),
        Err(Error::ReadOutput {
            offset: 0x80,
            message: "full".into()
        })
    );
    let mut accepting = |_offset: u64, _chunk: &[u8]| -> Result<(), String> { Ok(()) };
    assert_eq!(deliver_chunk(&mut accepting, 0, &[]), Ok(()));
}

fn samd21() -> Manifest {
    emulated_board("samba", "samd21g18a", None)
}

const SAMD21_RANGE: Region = Region {
    offset: 0x1fc0,
    size: 0x100,
};

#[test]
fn reads_the_samd21_bootloader_and_application_with_checks() {
    let name = "emulator-samd21-read";
    let outcome = run(
        &samd21(),
        &transcript("samba", &format!("recorded/{name}")),
        &mut MemorySource::default(),
        &options(ReadRange::Region(SAMD21_RANGE), None),
    );
    // The range crosses the end of the bootloader (0x2000). One block of at most 4 KiB, which
    // came in four replies of 63 bytes and one of 4, checked against one CRC-16.
    assert_eq!(
        assert_read(outcome, SAMD21_RANGE, &expected("samba", name)),
        [0x100]
    );
    let recorded = transcript("samba", &format!("recorded/{name}"));
    let reads = recorded
        .lines()
        .filter(|line| line.starts_with("> 52"))
        .count();
    assert_eq!(reads, 5);
}

/// The recording of the SAMD21 up to the first `R` command, with or without that command (it has
/// no reply), then the reset the backend sends.
fn samd21_until_the_first_read(with_command: bool) -> String {
    let recorded = transcript("samba", "recorded/emulator-samd21-read");
    let first = recorded.find("> 52").unwrap();
    let end = if with_command {
        first + recorded[first..].find('\n').unwrap() + 1
    } else {
        first
    };
    let reset = recorded.rfind("> 57").unwrap();
    recorded[..end].to_string() + &recorded[reset..]
}

#[test]
fn a_samd21_read_that_the_checksum_contradicts_is_stopped_before_the_sink() {
    // The Z reply of the recording names the CRC-16 5f32; the bootloader now says 5f33.
    let recorded = transcript("samba", "recorded/emulator-samd21-read");
    let changed = recorded.replace("35 46 33 32 23", "35 46 33 33 23");
    assert_ne!(changed, recorded);
    let outcome = run(
        &samd21(),
        &changed,
        &mut MemorySource::default(),
        &options(ReadRange::Region(SAMD21_RANGE), None),
    );
    let error = outcome.result.unwrap_err();
    assert_eq!(
        error,
        Error::ReadChecksumMismatch {
            offset: 0x1fc0,
            size: 0x100,
            read: "5f32".into(),
            computed: "5f33".into(),
            checksum: "CRC-16",
        }
    );
    assert_eq!(error.class(), ErrorClass::Verification);
    assert!(
        outcome.chunks.0.is_empty(),
        "bytes that failed the check were delivered"
    );
    // The board is reset all the same.
    outcome.provider.finish().unwrap();
}

#[test]
fn a_samd21_that_stops_answering_a_read_names_the_command() {
    let outcome = run(
        &samd21(),
        &samd21_until_the_first_read(true),
        &mut MemorySource::default(),
        &options(ReadRange::Region(SAMD21_RANGE), None),
    );
    assert_eq!(
        outcome.result.unwrap_err(),
        Error::NoResponse { command: "R" }
    );
    assert!(outcome.chunks.0.is_empty());
    outcome.provider.finish().unwrap();
}

#[test]
fn a_samd21_range_past_the_end_of_the_flash_is_refused() {
    let outcome = run(
        &samd21(),
        &samd21_until_the_first_read(false),
        &mut MemorySource::default(),
        &options(
            ReadRange::Region(Region {
                offset: 0x3_ffc0,
                size: 0x100,
            }),
            None,
        ),
    );
    assert_eq!(
        outcome.result.unwrap_err(),
        Error::ReadOutsideFlash {
            start: 0x3_ffc0,
            end: 0x4_00c0,
            flash_size: 0x4_0000
        }
    );
    outcome.provider.finish().unwrap();
}

#[test]
fn the_nano_33_ble_bootloader_has_no_read_command() {
    // Two boards, so that the manifest cannot tell the chip before the connection: the board
    // connects, the bootloader says it is an nRF52840, and the backend refuses. The recording
    // holds the connection and the reset only, which a read must leave alone.
    let manifest = Manifest::from_toml(
        "[[board]]\nidentifier = \"nano\"\nprotocol = \"samba\"\nchip = \"nrf52840\"\nreset = \"none\"\n\
         [[board]]\nidentifier = \"mkr\"\nprotocol = \"samba\"\nchip = \"samd21g18a\"\nreset = \"none\"\n",
    )
    .unwrap();
    // The whole flash by default: the chip reports 1 MiB.
    let outcome = run(
        &manifest,
        &transcript("samba", "recorded/emulator-nano33ble-read"),
        &mut MemorySource::default(),
        &options(
            ReadRange::Region(Region {
                offset: 0,
                size: 0x10_0000,
            }),
            None,
        ),
    );
    let error = outcome.result.unwrap_err();
    assert_eq!(
        error,
        Error::ReadNotSupported {
            protocol: Protocol::Samba,
            chip: Some("nrf52840".into()),
            secure_download_mode: false,
            partition: None,
            range: Some((0, 0x10_0000)),
        }
    );
    assert_eq!(error.class(), ErrorClass::Input);
    let message = error.to_string();
    assert!(message.contains("0x0..0x100000"), "{message}");
    assert!(message.contains("nrf52840"), "{message}");
    assert!(outcome.chunks.0.is_empty());
    outcome.provider.finish().unwrap();
}

/// The recorded reads of the ROM loaders that Espressif's QEMU emulates (`READ_FLASH_SLOW`,
/// checked with `SPI_FLASH_MD5`): the application image that `flash` wrote, which is the content
/// of `tests/images/application.bin`.
#[test]
fn reads_the_application_from_the_rom_loaders_of_qemu() {
    let region = Region {
        offset: 0x1_0000,
        size: 0x2000,
    };
    for (name, chip, baud_rate) in [
        ("read-esp32c3-qemu", "esp32-c3", 460_800),
        ("read-esp32-qemu", "esp32", 115_200),
    ] {
        let outcome = run(
            &emulated_board("espressif", chip, None),
            &transcript("espressif", name),
            &mut MemorySource::default(),
            &options(ReadRange::Region(region), Some(baud_rate)),
        );
        let report_chip = outcome.result.as_ref().unwrap().chip.chip.clone();
        assert_eq!(report_chip, chip);
        // One chunk of 64 KiB at most: the whole range is checked with one `SPI_FLASH_MD5`.
        assert_eq!(
            assert_read(outcome, region, &bytes("images/application.bin")),
            [0x2000],
            "{name}"
        );
    }
}

/// The recorded reads of the flasher stub of the ESP32-C3 in QEMU, which is the default: the
/// application image, then a range that starts and ends inside a word (8210 bytes from 0x7ff5
/// end at 0xa007; nanoflash asks the stub for whole words and gives the sink only the bytes
/// asked for). The stub reads in frames of 4096 bytes and checks one command with one digest, so
/// the sink gets the range in one chunk. The board has no reset, so the reset into the
/// application fails with a warning.
#[cfg(feature = "espressif-stub")]
#[test]
fn reads_through_the_flasher_stub_of_qemu() {
    for (name, region, expected_bytes) in [
        (
            "read-stub-esp32c3-qemu",
            Region {
                offset: 0x1_0000,
                size: 0x2000,
            },
            bytes("images/application.bin"),
        ),
        (
            "read-stub-unaligned-esp32c3-qemu",
            Region {
                offset: 0x7FF5,
                size: 0x2012,
            },
            // The ROM read of 8211 bytes at the same offset has the same bytes, plus the last.
            bytes("transcripts/espressif/read-unaligned-qemu.bin")[..0x2012].to_vec(),
        ),
    ] {
        let outcome = run(
            &emulated_board("espressif", "esp32-c3", None),
            &transcript("espressif", name),
            &mut MemorySource::default(),
            &options_with_stub(ReadRange::Region(region), Some(460_800), true),
        );
        let note = "the board did not leave its bootloader (the chip runs the flasher stub, which cannot restart the application): unplug the board and plug it in again, or press its reset button";
        assert_eq!(outcome.recorder.messages, [note], "{name}");
        let mut outcome = outcome;
        outcome.recorder.messages.clear();
        assert_eq!(
            assert_read(outcome, region, &expected_bytes),
            [region.size as usize],
            "{name}"
        );
    }
}

/// A range of 260 KiB takes two commands of the stub: 256 KiB, then the rest. The sink gets one
/// chunk for each command, after its digest matched.
#[cfg(feature = "espressif-stub")]
#[test]
fn reads_260_kib_in_two_commands_of_the_flasher_stub_of_qemu() {
    let text = transcript("espressif", "read-stub-large-esp32c3-qemu");
    assert_eq!(text.matches("> c0 00 d2 ").count(), 2);
    let region = Region {
        offset: 0,
        size: 0x4_1000,
    };
    let outcome = run(
        &emulated_board("espressif", "esp32-c3", None),
        &text,
        &mut MemorySource::default(),
        &options_with_stub(ReadRange::Region(region), Some(460_800), true),
    );
    let report = outcome.result.as_ref().unwrap();
    assert_eq!((report.offset, report.size), (0, 0x4_1000));
    let data = outcome.chunks.contiguous_from(0);
    assert_eq!(data.len(), 0x4_1000);
    // The flash command of the same session wrote the application image at 0x10000.
    assert_eq!(
        data[0x1_0000..0x1_2000],
        bytes("images/application.bin")[..]
    );
    assert_eq!(outcome.chunks.sizes(), [0x4_0000, 0x1000]);
    outcome.provider.finish().unwrap();
}

/// With `no_stub`, the transcript of the ROM loader still works, and the backend loads no stub:
/// the transcript has no `MEM_BEGIN`.
#[test]
fn a_read_with_no_stub_does_not_load_the_stub() {
    let text = transcript("espressif", "read-esp32c3-qemu");
    assert!(!text.contains("> c0 00 05 "), "the transcript loads a stub");
    let region = Region {
        offset: 0x1_0000,
        size: 0x2000,
    };
    let outcome = run(
        &emulated_board("espressif", "esp32-c3", None),
        &text,
        &mut MemorySource::default(),
        &options_with_stub(ReadRange::Region(region), Some(460_800), false),
    );
    assert_read(outcome, region, &bytes("images/application.bin"));
}

/// A range that starts and ends inside a word, and crosses the partition table: the ROM loader
/// reads whole words, and the sink gets only the bytes asked for.
#[test]
fn reads_a_range_that_starts_and_ends_inside_a_word() {
    let region = Region {
        offset: 0x7FF5,
        size: 0x2013,
    };
    let outcome = run(
        &emulated_board("espressif", "esp32-c3", None),
        &transcript("espressif", "read-unaligned-esp32c3-qemu"),
        &mut MemorySource::default(),
        &options(ReadRange::Region(region), Some(460_800)),
    );
    let sizes = assert_read(
        outcome,
        region,
        &bytes("transcripts/espressif/read-unaligned-qemu.bin"),
    );
    assert_eq!(sizes, [0x2013]);
}

/// The ESP32-S3 of `connect-secure-download`, over USB-Serial-JTAG, with or without a layout.
fn secure_download_board(layout: Option<&str>) -> Manifest {
    let mut text = String::from(
        "[[board]]\nidentifier = \"esp32-s3-devkitc\"\nprotocol = \"espressif\"\nchip = \"esp32-s3\"\nreset = \"espressif-usb-serial-jtag\"\napplication-devices = [{ vendor = 0x303a, product = 0x1001 }]\nbootloader-devices = [{ vendor = 0x303a, product = 0x1001 }]\n",
    );
    if let Some(layout) = layout {
        writeln!(text, "layout = \"{layout}\"").unwrap();
    }
    Manifest::from_toml(&text).unwrap()
}

/// A chip in secure download mode reports no flash size. A board without a layout would then be
/// refused for the unknown flash size, and a layout would be asked for before the refusal that
/// no layout changes: the refusal of the mode comes first, for every kind of range.
#[test]
fn a_chip_in_secure_download_mode_is_refused_before_the_flash_size_is_needed() {
    let region = Region {
        offset: 0x1000,
        size: 0x2000,
    };
    let mut files = BTreeMap::new();
    files.insert(
        "esp32-s3-8mb.toml".to_string(),
        bytes("layouts/esp32-s3-8mb.toml"),
    );
    // The range of the read, the layout of the board, and the partition and range that the error
    // names. A partition needs a layout to be found before the connection.
    let cases = [
        (ReadRange::Flash, None, None, None),
        (
            ReadRange::Region(region),
            None,
            None,
            Some((0x1000, 0x3000)),
        ),
        (
            ReadRange::Partition("nvs".into()),
            Some("esp32-s3-8mb.toml"),
            Some("nvs"),
            Some((0x9000, 0xF000)),
        ),
    ];
    for (range, layout, partition, span) in cases {
        let outcome = run(
            &secure_download_board(layout),
            &transcript("espressif", "connect-secure-download"),
            &mut MemorySource {
                files: files.clone(),
            },
            &options(range.clone(), None),
        );
        let error = outcome.result.unwrap_err();
        assert_eq!(
            error,
            Error::ReadNotSupported {
                protocol: Protocol::Espressif,
                chip: Some("esp32-s3".into()),
                secure_download_mode: true,
                partition: partition.map(Into::into),
                range: span,
            },
            "{range:?}"
        );
        assert_eq!(error.class(), ErrorClass::Input);
        assert!(
            error.to_string().contains("secure download mode"),
            "{error}"
        );
        assert!(outcome.chunks.0.is_empty());
        assert!(
            outcome
                .recorder
                .events
                .iter()
                .all(|event| event.stage != Stage::Reading),
            "{:?}",
            outcome.recorder.events
        );
    }
}

/// A read that the boards of the manifest already refuse never touches the device: the
/// transcript is empty, so any byte sent to the device would diverge from it.
#[test]
fn a_read_that_the_protocol_refuses_is_refused_before_connecting() {
    let cases = [
        (
            emulated_board("samba", "nrf52840", None),
            Error::ReadNotSupported {
                protocol: Protocol::Samba,
                chip: Some("nrf52840".into()),
                secure_download_mode: false,
                partition: None,
                range: None,
            },
        ),
        // The chip is written as a manifest may write it.
        (
            emulated_board("samba", "NRF52840", None),
            Error::ReadNotSupported {
                protocol: Protocol::Samba,
                chip: Some("nrf52840".into()),
                secure_download_mode: false,
                partition: None,
                range: None,
            },
        ),
    ];
    for (manifest, expected) in cases {
        for range in [ReadRange::Flash, ReadRange::Partition("application".into())] {
            // A partition read names the partition; these boards have no layout to place it.
            let mut expected = expected.clone();
            if let (ReadRange::Partition(name), Error::ReadNotSupported { partition, .. }) =
                (&range, &mut expected)
            {
                *partition = Some(name.clone());
            }
            let outcome = run(
                &manifest,
                "",
                &mut MemorySource::default(),
                &options(range, None),
            );
            assert_eq!(outcome.result.unwrap_err(), expected);
            assert!(outcome.recorder.events.is_empty());
            outcome.provider.finish().unwrap();
        }
    }
    // The range is in the error when the caller gave one.
    let outcome = run(
        &emulated_board("samba", "nrf52840", None),
        "",
        &mut MemorySource::default(),
        &options(
            ReadRange::Region(Region {
                offset: 0x1000,
                size: 0x2000,
            }),
            None,
        ),
    );
    assert_eq!(
        outcome.result.unwrap_err().to_string(),
        "the samba protocol cannot read the flash at 0x1000..0x3000: the bootloader of the nrf52840 has no command that reads the flash, it only computes a CRC-16 of it: read it with a debug probe"
    );
    outcome.provider.finish().unwrap();
}

/// A partition read that the board refuses before connecting names the partition, and its
/// addresses when the layout places it at fixed addresses. A partition that the layout lacks is
/// still refused for the protocol first: the board cannot read anything.
#[test]
fn a_refused_partition_read_names_the_partition() {
    let manifest = emulated_board("samba", "nrf52840", Some("uno.toml"));
    for (name, range) in [("bootloader", Some((0x7E00, 0x8000))), ("missing", None)] {
        let outcome = run(
            &manifest,
            "",
            &mut layouts(),
            &options(ReadRange::Partition(name.into()), None),
        );
        let error = outcome.result.unwrap_err();
        assert_eq!(
            error,
            Error::ReadNotSupported {
                protocol: Protocol::Samba,
                chip: Some("nrf52840".into()),
                secure_download_mode: false,
                partition: Some(name.into()),
                range,
            }
        );
        assert!(error.to_string().contains(name), "{error}");
        assert!(outcome.recorder.events.is_empty());
        outcome.provider.finish().unwrap();
    }
}

/// A board that does not leave its bootloader after a complete read is a warning, and the bytes
/// are kept.
#[test]
fn a_reset_that_fails_after_a_complete_read_is_a_warning() {
    let recorded = transcript("samba", "recorded/emulator-samd21-read");
    // Without its last line, the reset that the backend sends diverges from the transcript.
    let reset = recorded.trim_end().rfind('\n').unwrap() + 1;
    assert!(recorded[reset..].starts_with("> 57"));
    let outcome = run(
        &samd21(),
        &recorded[..reset],
        &mut MemorySource::default(),
        &options(ReadRange::Region(SAMD21_RANGE), None),
    );
    let report = outcome.result.as_ref().unwrap();
    assert_eq!(
        outcome.chunks.contiguous_from(SAMD21_RANGE.offset),
        expected("samba", "emulator-samd21-read")
    );
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    let nanoflash::flash::Warning::ResetFailed { message } = &report.warnings[0] else {
        panic!("{:?}", report.warnings);
    };
    assert!(
        message.contains("resetting into the application"),
        "{message}"
    );
    let text = report.warnings[0].to_string();
    assert!(text.contains("press its reset button"), "{text}");
    assert_eq!(outcome.recorder.messages, [text]);
    assert_eq!(
        outcome.recorder.stages(),
        [Stage::Connecting, Stage::Reading, Stage::Resetting]
    );
}

/// A read that fails keeps its own error when the reset fails too.
#[test]
fn a_reset_that_fails_after_a_failed_read_keeps_the_error_of_the_read() {
    let recorded = transcript("samba", "recorded/emulator-samd21-read");
    let changed = recorded.replace("35 46 33 32 23", "35 46 33 33 23");
    let reset = changed.trim_end().rfind('\n').unwrap() + 1;
    let outcome = run(
        &samd21(),
        &changed[..reset],
        &mut MemorySource::default(),
        &options(ReadRange::Region(SAMD21_RANGE), None),
    );
    assert!(matches!(
        outcome.result.unwrap_err(),
        Error::ReadChecksumMismatch { .. }
    ));
    assert_eq!(outcome.recorder.messages.len(), 1);
    assert!(outcome.recorder.messages[0].contains("press the board's reset button"));
}
