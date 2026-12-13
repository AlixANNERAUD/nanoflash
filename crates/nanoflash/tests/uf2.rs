//! Tests of the flash of a UF2 board over a drive in memory.

use std::collections::BTreeMap;
use std::time::Duration;

use nanoflash::Error;
use nanoflash::backend::{Progress, ProgressEvent, Stage};
use nanoflash::error::ErrorClass;
use nanoflash::flash::{Hooks, UF2_FILE_NAME, Uf2Options, Warning, flash_uf2};
use nanoflash::manifest::Manifest;
use nanoflash::testing::{FakeVolume, FakeVolumeProvider, MemorySource};
use nanoflash::uf2::decode;
use pollster::block_on;

const PICO_INFORMATION: &str = "UF2 Bootloader v3.0\nModel: Raspberry Pi RP2\nBoard-ID: RPI-RP2\n";
const FEATHER_INFORMATION: &str = "UF2 Bootloader 0.9.0 lib/nrfx\nModel: Adafruit Feather nRF52840 Express\nBoard-ID: nRF52840-Feather-revD\n";

const MANIFEST: &str = r#"
[[board]]
identifier = "pico"
protocol = "uf2"
chip = "rp2040"
[[board.image]]
offset = 0x1000
path = "application.bin"
[[board.erase]]
offset = 0x8000
size = 0x1000

[[board]]
identifier = "feather"
protocol = "uf2"
chip = "nrf52840"
[[board.image]]
offset = 0x26000
path = "application.bin"
"#;

fn source() -> MemorySource {
    let mut files = BTreeMap::new();
    files.insert("application.bin".to_string(), vec![0x42; 300]);
    MemorySource { files }
}

#[derive(Default)]
struct Recorder {
    events: Vec<ProgressEvent>,
}

impl Progress for Recorder {
    fn report(&mut self, event: ProgressEvent) {
        self.events.push(event);
    }
}

fn run(
    volume: &FakeVolume,
    options: &Uf2Options,
    recorder: &mut Recorder,
) -> Result<nanoflash::flash::FlashReport, Error> {
    let manifest = Manifest::from_toml(MANIFEST).unwrap();
    let mut provider = FakeVolumeProvider::new(vec![volume.clone()]);
    let mut source = source();
    block_on(flash_uf2(
        &manifest,
        &mut provider,
        Hooks {
            source: &mut source,
            verifier: &mut (),
            progress: recorder,
        },
        options,
    ))
}

#[test]
fn flashes_the_board_the_drive_names() {
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION);
    let mut recorder = Recorder::default();
    let report = run(&volume, &Uf2Options::default(), &mut recorder).unwrap();
    assert_eq!(report.board, "pico");
    assert!(!report.verified);
    assert_eq!(report.warnings, [Warning::NotVerifiedUf2]);
    assert_eq!(report.images.len(), 1);
    assert!(volume.is_gone());

    let file = volume.file(UF2_FILE_NAME).unwrap();
    let decoded = decode(&file, Some(0xe48b_ff56)).unwrap();
    assert_eq!(decoded.segments.len(), 2);
    assert_eq!(decoded.segments[0].address, 0x1000_1000);
    assert_eq!(decoded.segments[0].data[..300], [0x42; 300]);
    // The erase entry is blocks of 0xFF.
    assert_eq!(decoded.segments[1].address, 0x1000_8000);
    assert!(decoded.segments[1].data.iter().all(|byte| *byte == 0xFF));

    let stages: Vec<Stage> = recorder.events.iter().map(|event| event.stage).collect();
    assert_eq!(stages.first(), Some(&Stage::Connecting));
    assert!(stages.contains(&Stage::Writing));
    assert_eq!(stages.last(), Some(&Stage::Resetting));
    let last = recorder
        .events
        .iter()
        .rfind(|event| event.stage == Stage::Writing)
        .unwrap();
    assert_eq!(last.done, last.total);
}

#[test]
fn the_board_follows_the_chip_of_the_drive() {
    let volume = FakeVolume::new("FTHR840BOOT", FEATHER_INFORMATION);
    let report = run(&volume, &Uf2Options::default(), &mut Recorder::default()).unwrap();
    assert_eq!(report.board, "feather");
    let decoded = decode(&volume.file(UF2_FILE_NAME).unwrap(), Some(0xada5_2840)).unwrap();
    assert_eq!(decoded.segments[0].address, 0x26000);
}

#[test]
fn a_board_of_another_chip_is_refused_before_anything_is_written() {
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION);
    let options = Uf2Options {
        board_identifier: Some("feather".into()),
        ..Uf2Options::default()
    };
    let error = run(&volume, &options, &mut Recorder::default()).unwrap_err();
    assert!(matches!(error, Error::WrongChip { .. }), "{error}");
    assert!(volume.file(UF2_FILE_NAME).is_none());
}

#[test]
fn erase_all_is_refused() {
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION);
    let options = Uf2Options {
        erase_all: true,
        ..Uf2Options::default()
    };
    let error = run(&volume, &options, &mut Recorder::default()).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input);
    assert!(error.to_string().contains("no erase command"), "{error}");
    assert!(volume.file(UF2_FILE_NAME).is_none());
}

#[test]
fn an_error_after_the_drive_left_counts_as_accepted_with_a_warning() {
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION).fails_when_it_leaves();
    let report = run(&volume, &Uf2Options::default(), &mut Recorder::default()).unwrap();
    assert!(matches!(
        report.warnings.as_slice(),
        [
            Warning::Uf2WriteEndedWithError { .. },
            Warning::NotVerifiedUf2
        ]
    ));
}

#[test]
fn a_drive_that_left_before_the_write_is_a_failure() {
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION).leaves_before_the_write();
    let error = run(&volume, &Uf2Options::default(), &mut Recorder::default()).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert_eq!(volume.file("NANOFLASH.UF2"), None);
}

#[test]
fn a_drive_that_left_during_the_write_is_a_failure() {
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION).leaves_during_the_write();
    let error = run(&volume, &Uf2Options::default(), &mut Recorder::default()).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert_eq!(volume.file("NANOFLASH.UF2"), None);
}

#[test]
fn a_flush_error_while_the_drive_stays_fails() {
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION).flush_fails_and_it_stays();
    let options = Uf2Options {
        restart_timeout: Duration::from_secs(1),
        ..Uf2Options::default()
    };
    let error = run(&volume, &options, &mut Recorder::default()).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert!(error.to_string().contains("input/output error"), "{error}");
    assert!(!volume.is_gone());
}

#[test]
fn an_error_while_the_drive_is_there_fails() {
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION)
        .stays()
        .fails_with("no space left on the drive");
    let error = run(&volume, &Uf2Options::default(), &mut Recorder::default()).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert!(error.to_string().contains("no space left"), "{error}");
}

#[test]
fn a_drive_that_stays_is_a_failure_after_the_wait() {
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION).stays();
    let options = Uf2Options {
        restart_timeout: Duration::from_secs(1),
        ..Uf2Options::default()
    };
    let error = run(&volume, &options, &mut Recorder::default()).unwrap_err();
    assert_eq!(error.class(), ErrorClass::Device);
    assert!(error.to_string().contains("still there"), "{error}");
    assert_eq!(volume.slept(), Duration::from_secs(1));
}

#[test]
fn a_misplaced_image_writes_nothing() {
    let manifest = Manifest::from_toml(&MANIFEST.replace("0x1000", "0x1001")).unwrap();
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION);
    let mut provider = FakeVolumeProvider::new(vec![volume.clone()]);
    let mut source = source();
    let error = block_on(flash_uf2(
        &manifest,
        &mut provider,
        Hooks {
            source: &mut source,
            verifier: &mut (),
            progress: &mut (),
        },
        &Uf2Options::default(),
    ))
    .unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input, "{error}");
    assert!(volume.file(UF2_FILE_NAME).is_none());
    assert!(!volume.is_gone());
}

fn example(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/uf2-boards")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn the_example_boards_are_valid() {
    for (name, boards) in [
        ("esp32-s3-tinyuf2.toml", 2),
        ("raspberry-pi-pico.toml", 1),
        ("adafruit-feather-nrf52840.toml", 1),
    ] {
        let manifest = Manifest::from_toml(&example(name)).unwrap();
        assert_eq!(manifest.boards.len(), boards, "{name}");
    }
    let manifest = Manifest::from_toml(&example("esp32-s3-tinyuf2.toml")).unwrap();
    assert_eq!(
        manifest.boards[1].protocol,
        nanoflash::manifest::Protocol::Uf2
    );
    assert_eq!(manifest.boards[1].chip, "esp32-s3");
}

/// The table that nanoflash writes for the layout of the example is the partition table of the
/// TinyUF2 release `0.36.0` for the ESP32-S3-DevKitC-1 with 8 MiB of flash
/// (`ports/espressif/partitions-8MB.csv`): the same names, offsets and sizes.
#[test]
fn the_tinyuf2_layout_has_the_partitions_of_the_release() {
    let layout = nanoflash::layout::Layout::from_toml(&example("esp32-s3-tinyuf2.layout.toml"))
        .unwrap()
        .resolve()
        .unwrap();
    let table = nanoflash::table::espressif::write(&layout).unwrap();
    let parsed = esp_idf_part::PartitionTable::try_from_bytes(table).unwrap();
    let found: Vec<(String, u32, u32)> = parsed
        .partitions()
        .iter()
        .map(|partition| (partition.name(), partition.offset(), partition.size()))
        .collect();
    let expected: Vec<(String, u32, u32)> = [
        ("nvs", 0x9000, 20 * 1024),
        ("otadata", 0xe000, 8 * 1024),
        ("ota_0", 0x10000, 2048 * 1024),
        ("ota_1", 0x210000, 2048 * 1024),
        ("uf2", 0x410000, 256 * 1024),
        ("ffat", 0x450000, 3776 * 1024),
    ]
    .iter()
    .map(|(name, offset, size)| (name.to_string(), *offset, *size))
    .collect();
    assert_eq!(found, expected);
}

fn build(manifest: &str, files: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, Error> {
    let manifest = Manifest::from_toml(manifest).unwrap();
    let mut source = MemorySource {
        files: files
            .iter()
            .map(|(name, bytes)| (name.to_string(), bytes.clone()))
            .collect(),
    };
    block_on(nanoflash::flash::image_build_uf2(
        &manifest,
        None,
        &mut source,
        &mut (),
        None,
    ))
}

fn samd51(offset: &str, extra: &str) -> String {
    format!(
        "[[board]]\nidentifier = \"samd51\"\nprotocol = \"uf2\"\nchip = \"samd51\"\n[[board.image]]\noffset = {offset}\npath = \"a.bin\"\n{extra}"
    )
}

#[test]
fn the_samd51_erases_blocks_of_8_kib_so_a_segment_starts_on_one() {
    let files = [("a.bin", vec![1u8; 256])];
    // 0x5000 is a multiple of 4 KiB, but the bootloader erases 0x4000 to 0x6000.
    let error = build(&samd51("0x5000", ""), &files).unwrap_err();
    let text = error.to_string();
    assert!(
        matches!(
            error,
            Error::MisalignedImage {
                required: 0x2000,
                ..
            }
        ),
        "{text}"
    );
    assert!(text.contains("0x5000"), "{text}");
    assert!(build(&samd51("0x4000", ""), &files).is_ok());
    let erase = "[[board.erase]]\noffset = 0x8000\nsize = 0x1000\n";
    let error = build(&samd51("0x4000", erase), &files).unwrap_err();
    assert!(
        matches!(
            error,
            Error::MisalignedErase {
                required: 0x2000,
                ..
            }
        ),
        "{error}"
    );
}

const TINYUF2_LAYOUT: &str =
    include_str!("../../../examples/uf2-boards/esp32-s3-tinyuf2.layout.toml");

fn tinyuf2_board(partition: &str) -> String {
    format!(
        "[[board]]\nidentifier = \"s3\"\nprotocol = \"uf2\"\nchip = \"esp32-s3\"\nlayout = \"layout.toml\"\n[[board.image]]\npartition = \"{partition}\"\npath = \"a.bin\"\n"
    )
}

#[test]
fn an_espressif_image_must_go_to_the_partition_ota_0() {
    let files = [
        ("layout.toml", TINYUF2_LAYOUT.as_bytes().to_vec()),
        ("a.bin", vec![1u8; 256]),
    ];
    let file = build(&tinyuf2_board("ota_0"), &files).unwrap();
    assert_eq!(decode(&file, None).unwrap().segments[0].address, 0);
    for partition in ["uf2", "bootloader"] {
        let error = build(&tinyuf2_board(partition), &files).unwrap_err();
        let text = error.to_string();
        assert_eq!(error.class(), ErrorClass::Input, "{text}");
        assert!(
            text.contains("\"ota_0\"") && text.contains("0x10000") && text.contains("0x210000"),
            "{text}"
        );
    }
}

#[test]
fn the_gaps_of_a_uf2_image_are_not_written() {
    use nanoflash::uf2::{Segment, encode};
    // A file with two parts and a gap between them, for the SAMD21 (family 0x68ed2b88).
    let input = encode(
        &[
            Segment {
                address: 0x2000,
                data: &[0x11; 256],
            },
            Segment {
                address: 0x8000,
                data: &[0x22; 256],
            },
        ],
        0x68ed_2b88,
    )
    .unwrap();
    let manifest = "[[board]]\nidentifier = \"samd21\"\nprotocol = \"uf2\"\nchip = \"samd21\"\n[[board.image]]\noffset = 0x2000\npath = \"a.uf2\"\n";
    let output = build(manifest, &[("a.uf2", input)]).unwrap();
    let decoded = decode(&output, Some(0x68ed_2b88)).unwrap();
    let parts: Vec<(u64, usize)> = decoded
        .segments
        .iter()
        .map(|segment| (segment.address, segment.data.len()))
        .collect();
    // The SAMD21 bootloader erases one row of 256 bytes for each block and keeps the rest: the
    // parts are not padded.
    assert_eq!(parts, [(0x2000, 0x100), (0x8000, 0x100)]);
}

#[test]
fn a_layout_without_the_base_address_of_the_family_is_refused() {
    let layout = "[flash]\nsize = \"2 MiB\"\nalignment = \"4 KiB\"\n[[partition]]\nname = \"application\"\nrole = \"firmware\"\noffset = 0x1000\nsize = \"remaining\"\n";
    let manifest = "[[board]]\nidentifier = \"pico\"\nprotocol = \"uf2\"\nchip = \"rp2040\"\nlayout = \"layout.toml\"\n[[board.image]]\npartition = \"application\"\npath = \"a.bin\"\n";
    let files = [
        ("layout.toml", layout.as_bytes().to_vec()),
        ("a.bin", vec![1u8; 256]),
    ];
    let error = build(manifest, &files).unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("0x10000000") && text.contains("base-address"),
        "{text}"
    );
    let with_base = layout.replace("alignment", "base-address = 0x10000000\nalignment");
    let files = [
        ("layout.toml", with_base.as_bytes().to_vec()),
        ("a.bin", vec![1u8; 256]),
    ];
    let file = build(manifest, &files).unwrap();
    assert_eq!(
        decode(&file, None).unwrap().segments[0].address,
        0x1000_1000
    );
}

fn run_manifest(text: &str, volume: &FakeVolume) -> Result<nanoflash::flash::FlashReport, Error> {
    let manifest = Manifest::from_toml(text).unwrap();
    let mut provider = FakeVolumeProvider::new(vec![volume.clone()]);
    let mut source = source();
    block_on(flash_uf2(
        &manifest,
        &mut provider,
        Hooks {
            source: &mut source,
            verifier: &mut (),
            progress: &mut Recorder::default(),
        },
        &Uf2Options::default(),
    ))
}

#[test]
fn a_board_with_a_family_number_stays_a_candidate_for_a_known_chip() {
    let text = "[[board]]\nidentifier = \"pico2\"\nprotocol = \"uf2\"\nchip = \"uf2:0xe48bff56\"\n[[board.image]]\noffset = 0x1000\npath = \"application.bin\"\n";
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION);
    let report = run_manifest(text, &volume).unwrap();
    assert_eq!(report.board, "pico2");
    assert_eq!(report.chip.flash_size, None);
}

#[test]
fn no_matching_board_names_the_drive_and_its_board_identifier() {
    let text = "[[board]]\nidentifier = \"feather\"\nprotocol = \"uf2\"\nchip = \"nrf52840\"\n[[board.image]]\noffset = 0x26000\npath = \"application.bin\"\n";
    let volume = FakeVolume::new("RPI-RP2", PICO_INFORMATION);
    let error = run_manifest(text, &volume).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("RPI-RP2"), "{text}");
    assert!(text.contains("Board-ID RPI-RP2"), "{text}");
    assert!(volume.file(UF2_FILE_NAME).is_none());
}

const PICO_TWO_IMAGES: &str = "[[board]]\nidentifier = \"pico\"\nprotocol = \"uf2\"\nchip = \"rp2040\"\n[[board.image]]\noffset = 0x0\npath = \"a.bin\"\n[[board.image]]\noffset = 0x1000\npath = \"b.bin\"\n[[board.erase]]\noffset = 0x8000\nsize = 0x1000\n";

/// The RP2040 boot ROM decides whether to erase from the number of the block: a bitmap has one
/// bit for each group of 16 block numbers (`number * 256 / 4096`). On the first block of a group
/// it erases the sector of the address of that block. A file is right when each group of 16
/// consecutive block numbers targets exactly one sector, and no sector is in two groups. This
/// holds only when every segment ends on the erase unit.
#[test]
fn every_segment_ends_on_the_erase_unit_and_block_numbers_follow_the_sectors() {
    let files = [("a.bin", vec![1u8; 0x100]), ("b.bin", vec![2u8; 0x1100])];
    let file = build(PICO_TWO_IMAGES, &files).unwrap();
    let decoded = decode(&file, Some(0xe48b_ff56)).unwrap();
    assert!(!decoded.segments.is_empty());
    for segment in &decoded.segments {
        assert_eq!(segment.data.len() % 0x1000, 0, "{:#x}", segment.address);
        assert_eq!(segment.address % 0x1000, 0);
    }
    let word = |block: &[u8], at: usize| {
        u32::from_le_bytes([block[at], block[at + 1], block[at + 2], block[at + 3]])
    };
    // The sectors of every group of 16 block numbers, in the order of the file.
    let mut groups: Vec<(u32, Vec<u32>)> = Vec::new();
    for (index, block) in file.chunks(512).enumerate() {
        let number = word(block, 20);
        assert_eq!(number as usize, index);
        let sector = word(block, 12) & !0xFFF;
        let group = number / 16;
        match groups.last_mut() {
            Some((last, sectors)) if *last == group => sectors.push(sector),
            _ => groups.push((group, vec![sector])),
        }
    }
    // The last block of the file is in the segment of the erase entry at 0x1000_8000.
    assert_eq!(
        groups.last().map(|(_, sectors)| sectors[0]),
        Some(0x1000_8000)
    );
    let mut seen: Vec<u32> = Vec::new();
    for (group, sectors) in &groups {
        assert_eq!(sectors.len(), 16, "group {group}");
        assert!(
            sectors.iter().all(|sector| *sector == sectors[0]),
            "group {group} has the sectors {sectors:x?}"
        );
        assert!(
            !seen.contains(&sectors[0]),
            "sector {:#x} twice",
            sectors[0]
        );
        seen.push(sectors[0]);
    }
}

/// The Adafruit bootloader of the nRF52 reads a 4 KiB page, patches the block in and writes the
/// page back (`flash_nrf5x_write`), so the bytes that the file does not hold stay. The file must
/// not hold `0xFF` padding that would erase them.
#[test]
fn a_family_that_keeps_the_bytes_around_a_block_is_not_padded() {
    let manifest = "[[board]]\nidentifier = \"nrf\"\nprotocol = \"uf2\"\nchip = \"nrf52840\"\n[[board.image]]\noffset = 0x26000\npath = \"a.bin\"\n";
    let file = build(manifest, &[("a.bin", vec![5u8; 0x100])]).unwrap();
    let decoded = decode(&file, Some(0xada5_2840)).unwrap();
    assert_eq!(decoded.segments.len(), 1);
    assert_eq!(decoded.segments[0].address, 0x26000);
    assert_eq!(decoded.segments[0].data.len(), 0x100);
    // The same image on the RP2040 is padded to its sector.
    let pico = manifest.replace("nrf52840", "rp2040");
    let file = build(&pico, &[("a.bin", vec![5u8; 0x100])]).unwrap();
    let decoded = decode(&file, Some(0xe48b_ff56)).unwrap();
    assert_eq!(decoded.segments[0].data.len(), 0x1000);
}

#[test]
fn an_image_that_ends_inside_a_unit_is_padded_to_the_end_of_the_unit() {
    let manifest = "[[board]]\nidentifier = \"pico\"\nprotocol = \"uf2\"\nchip = \"rp2040\"\n[[board.image]]\noffset = 0x0\npath = \"a.bin\"\n[[board.image]]\noffset = 0x2000\npath = \"b.bin\"\n";
    let file = build(
        manifest,
        &[("a.bin", vec![1u8; 0x1100]), ("b.bin", vec![2u8; 0x100])],
    )
    .unwrap();
    let decoded = decode(&file, None).unwrap();
    // 0x1100 bytes are padded to 0x2000, where the second image starts: the blocks follow each
    // other, so the decoder reports one segment, and it ends on the 4 KiB unit.
    let parts: Vec<(u64, usize)> = decoded
        .segments
        .iter()
        .map(|segment| (segment.address - 0x1000_0000, segment.data.len()))
        .collect();
    assert_eq!(parts, [(0, 0x3000)]);
}

#[test]
fn a_segment_whose_last_unit_reaches_another_partition_is_refused() {
    // Partitions that do not end on the 4 KiB erase unit.
    let layout = "[flash]\nsize = \"2 MiB\"\nalignment = 256\nbase-address = 0x10000000\n[[partition]]\nname = \"application\"\nrole = \"firmware\"\noffset = 0x1000\nsize = 0x1100\n[[partition]]\nname = \"settings\"\nrole = \"storage\"\nfilesystem = \"fat\"\nsize = \"remaining\"\n";
    let manifest = "[[board]]\nidentifier = \"pico\"\nprotocol = \"uf2\"\nchip = \"rp2040\"\nlayout = \"layout.toml\"\n[[board.image]]\npartition = \"application\"\npath = \"a.bin\"\n";
    let build_size = |size: usize| {
        build(
            manifest,
            &[
                ("layout.toml", layout.as_bytes().to_vec()),
                ("a.bin", vec![1u8; size]),
            ],
        )
    };
    let error = build_size(0x1100).unwrap_err();
    let text = error.to_string();
    assert_eq!(error.class(), ErrorClass::Input, "{text}");
    assert!(
        text.contains("\"application\"")
            && text.contains("\"settings\"")
            && text.contains("0x2100")
            && text.contains("0x3000"),
        "{text}"
    );
    // An image that ends on the unit is fine.
    assert!(build_size(0x1000).is_ok());
}

const SMALL_PARTITIONS: &str = "[flash]\nsize = \"2 MiB\"\nalignment = 256\nbase-address = 0x10000000\n[[partition]]\nname = \"application\"\nrole = \"firmware\"\noffset = 0x1000\nsize = 0x100\n[[partition]]\nname = \"settings\"\nrole = \"storage\"\nfilesystem = \"fat\"\nsize = 0x100\n[[partition]]\nname = \"data\"\nrole = \"storage\"\nfilesystem = \"fat\"\nsize = \"remaining\"\n";

const SMALL_PARTITIONS_MANIFEST: &str = "[[board]]\nidentifier = \"pico\"\nprotocol = \"uf2\"\nchip = \"rp2040\"\nlayout = \"layout.toml\"\n[[board.image]]\npartition = \"application\"\npath = \"a.bin\"\n[[board.image]]\npartition = \"data\"\npath = \"b.bin\"\n";

/// Two images cannot share an erase unit: the protocol refuses an image that does not start on
/// 4 KiB, so a partition of 0x100 bytes between two images cannot end up in the padding.
#[test]
fn images_that_would_share_an_erase_unit_are_refused_before_the_padding() {
    let files = |manifest: &str, layout: &str| {
        build(
            manifest,
            &[
                ("layout.toml", layout.as_bytes().to_vec()),
                ("a.bin", vec![1u8; 0x100]),
                ("b.bin", vec![2u8; 0x100]),
            ],
        )
    };
    let error = files(SMALL_PARTITIONS_MANIFEST, SMALL_PARTITIONS).unwrap_err();
    assert!(
        matches!(
            error,
            Error::MisalignedImage {
                offset: 0x1200,
                required: 0x1000,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn an_erase_entry_inside_the_padding_of_a_segment_is_refused() {
    // An image of 0x80 bytes at 0x1000 is padded to 0x2000. An erase entry at 0x1100 starts
    // inside that padding, and its units are not aligned.
    let manifest = "[[board]]\nidentifier = \"pico\"\nprotocol = \"uf2\"\nchip = \"rp2040\"\n[[board.image]]\noffset = 0x1000\npath = \"a.bin\"\n[[board.erase]]\noffset = 0x1100\nsize = 0x1000\n";
    let error = build(manifest, &[("a.bin", vec![1u8; 0x80])]).unwrap_err();
    assert!(
        matches!(error, Error::MisalignedErase { offset: 0x1100, .. }),
        "{error}"
    );
}

/// Every family writes the last block of a segment whole, and the bytes of the file after the
/// data are `0xFF`. A partition that starts inside that block is therefore refused, also for a
/// family that is not padded to the erase unit.
#[test]
fn the_tail_of_the_last_block_must_not_reach_another_partition() {
    let layout = |base: &str| {
        format!(
            "[flash]\nsize = \"2 MiB\"\nalignment = 128\n{base}[[partition]]\nname = \"application\"\nrole = \"firmware\"\noffset = 0x26000\nsize = 0x180\n[[partition]]\nname = \"settings\"\nrole = \"storage\"\nfilesystem = \"fat\"\nsize = \"remaining\"\n"
        )
    };
    let manifest = |chip: &str| {
        format!(
            "[[board]]\nidentifier = \"board\"\nprotocol = \"uf2\"\nchip = \"{chip}\"\nlayout = \"layout.toml\"\n[[board.image]]\npartition = \"application\"\npath = \"a.bin\"\n"
        )
    };
    let try_build = |chip: &str, layout: String, size: usize| {
        build(
            &manifest(chip),
            &[
                ("layout.toml", layout.into_bytes()),
                ("a.bin", vec![1u8; size]),
            ],
        )
    };
    // 300 bytes end at 0x2612c, the block ends at 0x26200, and `settings` starts at 0x26180.
    let error = try_build("nrf52840", layout(""), 300).unwrap_err();
    let text = error.to_string();
    assert_eq!(error.class(), ErrorClass::Input, "{text}");
    assert!(
        text.contains("block")
            && text.contains("\"application\"")
            && text.contains("\"settings\"")
            && text.contains("0x26180")
            && text.contains("0x26200"),
        "{text}"
    );
    let error = try_build("rp2040", layout("base-address = 0x10000000\n"), 300).unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("erase unit")
            && text.contains("\"application\"")
            && text.contains("\"settings\""),
        "{text}"
    );
    // An image that ends on the block is fine. One that fills its partition (0x180 bytes) is
    // refused: its block ends at 0x26200, after the start of `settings`.
    assert!(try_build("nrf52840", layout(""), 256).is_ok());
    assert!(try_build("nrf52840", layout(""), 0x180).is_err());
    // The text names what happens to the bytes of `settings` on each family.
    let text = try_build("nrf52840", layout(""), 300)
        .unwrap_err()
        .to_string();
    assert!(text.contains("overwritten with 0xFF"), "{text}");
    // The units of the SAMD51 line up with the flash only on a base address that is a multiple
    // of 8 KiB.
    let text = try_build("samd51", layout("base-address = 0x1000\n"), 256)
        .unwrap_err()
        .to_string();
    assert!(
        text.contains("0x1000") && text.contains("not a multiple of 0x2000"),
        "{text}"
    );
}

/// The bootloader of the nRF52 writes the blocks that the file holds and nothing else, so a file
/// with blocks far apart is fine: its segments start on the block, not on the 4 KiB unit.
#[test]
fn a_sparse_uf2_file_is_accepted_for_a_family_that_is_not_padded() {
    use nanoflash::uf2::{Segment, encode};
    let input = encode(
        &[
            Segment {
                address: 0x26000,
                data: &[0x11; 256],
            },
            Segment {
                address: 0x26400,
                data: &[0x22; 256],
            },
        ],
        0xada5_2840,
    )
    .unwrap();
    let manifest = "[[board]]\nidentifier = \"nrf\"\nprotocol = \"uf2\"\nchip = \"nrf52840\"\n[[board.image]]\noffset = 0x26000\npath = \"a.uf2\"\n";
    let output = build(manifest, &[("a.uf2", input)]).unwrap();
    let decoded = decode(&output, Some(0xada5_2840)).unwrap();
    let parts: Vec<(u64, usize)> = decoded
        .segments
        .iter()
        .map(|segment| (segment.address, segment.data.len()))
        .collect();
    assert_eq!(parts, [(0x26000, 0x100), (0x26400, 0x100)]);
}

#[test]
fn a_family_given_as_a_number_takes_one_segment() {
    let one = "[[board]]\nidentifier = \"other\"\nprotocol = \"uf2\"\nchip = \"uf2:0x12345678\"\n[[board.image]]\noffset = 0x0\npath = \"a.bin\"\n";
    let files = [("a.bin", vec![1u8; 0x100]), ("b.bin", vec![2u8; 0x100])];
    assert!(build(one, &files).is_ok());
    let two = format!("{one}[[board.image]]\noffset = 0x4000\npath = \"b.bin\"\n");
    let error = build(&two, &files).unwrap_err();
    let text = error.to_string();
    assert_eq!(error.class(), ErrorClass::Input, "{text}");
    assert!(
        text.contains("2 segments") && text.contains("0x0 to 0x100") && text.contains("0x4000"),
        "{text}"
    );
    // Two images that touch end to end are one run of blocks, so one segment.
    let files = [("a.bin", vec![1u8; 0x1000]), ("b.bin", vec![2u8; 0x100])];
    let touching = format!("{one}[[board.image]]\noffset = 0x1000\npath = \"b.bin\"\n");
    let output = build(&touching, &files).unwrap();
    let decoded = decode(&output, Some(0x1234_5678)).unwrap();
    assert_eq!(decoded.segments.len(), 1);
    assert_eq!(decoded.segments[0].address, 0);
    assert_eq!(decoded.segments[0].data.len(), 0x1100);
}
