//! Transcript tests of `flash` with an expected partition table.
//!
//! A replayed transcript accepts exactly the bytes that it lists, in their order. A test whose
//! transcript has no erase and no write command before the comparison, and none after a refusal,
//! fails when the library sends one.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use md5::{Digest, Md5};
use nanoflash::backend::{Progress, ProgressEvent};
use nanoflash::espressif::{EspressifBackend, EspressifOptions};
use nanoflash::flash::{ExpectedPartitionTable, FlashOptions, FlashReport, Hooks, flash};
use nanoflash::layout::Layout;
use nanoflash::manifest::{Manifest, ResetSequence};
use nanoflash::table::espressif;
use nanoflash::testing::{MemorySource, Transcript, replay};
use nanoflash::{Error, ErrorClass};
use pollster::block_on;

const OFFSET: u64 = 0x8000;

/// A session in which the library sends nothing: the port of the board only, with its USB
/// identity, which chooses the board.
const NOT_CONNECTED: &str = "! identity 303a:1001\n";

fn fixture(relative: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(relative);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn transcript(name: &str) -> String {
    String::from_utf8(fixture(&format!("transcripts/espressif/{name}.transcript"))).unwrap()
}

/// The table of the 8 MiB layout of the fixtures: the one `flash-esp32s3-usb` writes at 0x8000.
fn table() -> Vec<u8> {
    let layout = String::from_utf8(fixture("layouts/esp32-s3-8mb.toml")).unwrap();
    let resolved = Layout::from_toml(&layout).unwrap().resolve().unwrap();
    espressif::write(&resolved).unwrap()
}

/// [`table`] without its padding: the partition rows and the row of the MD5 entry.
fn bare_table() -> Vec<u8> {
    let mut bytes = table();
    let last = bytes.iter().rposition(|&byte| byte != 0xFF).unwrap();
    bytes.truncate((last + 1).next_multiple_of(32));
    bytes
}

fn expected() -> FlashOptions {
    FlashOptions {
        expect_partition_table: Some(ExpectedPartitionTable {
            offset: OFFSET,
            bytes: table(),
        }),
        ..FlashOptions::default()
    }
}

/// A board that writes only its application, by offset and without a layout, so that nanoflash
/// generates no table.
const APPLICATION_ONLY: &str = r#"
[[board]]
identifier = "esp32-s3-devkitc"
protocol = "espressif"
chip = "esp32-s3"
reset = "espressif-usb-serial-jtag"
application-devices = [{ vendor = 0x303a, product = 0x1001 }]

[[board.image]]
offset = 0x20000
path = "../images/application.bin"
"#;

fn source() -> MemorySource {
    let mut files = BTreeMap::new();
    for path in [
        "../layouts/esp32-s3-8mb.toml",
        "../layouts/esp32-s3-detect.toml",
        "../images/bootloader.bin",
        "../images/application.bin",
    ] {
        files.insert(path.to_string(), fixture(&path[3..]));
    }
    MemorySource { files }
}

#[derive(Default)]
struct Recorder {
    changing: u32,
    /// The offsets of the progress events.
    offsets: Vec<u64>,
}

impl Progress for Recorder {
    fn report(&mut self, event: ProgressEvent) {
        self.offsets.push(event.offset);
    }

    fn flash_changing(&mut self) {
        self.changing += 1;
    }
}

/// Flashes `manifest` over a replay of `text`, and checks that the whole transcript was used.
fn run(
    manifest: &str,
    text: &str,
    options: &FlashOptions,
) -> (Result<FlashReport, Error>, Recorder) {
    let manifest = Manifest::from_toml(manifest).unwrap();
    let (port, mut provider) = replay(Transcript::parse(text).unwrap());
    let mut source = source();
    let mut recorder = Recorder::default();
    let result = block_on(flash(
        &manifest,
        port,
        &mut provider,
        Hooks {
            source: &mut source,
            verifier: &mut (),
            progress: &mut recorder,
        },
        options,
    ));
    provider
        .finish()
        .unwrap_or_else(|error| panic!("{error}, after {result:?}"));
    (result, recorder)
}

fn hexadecimal(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A line of a transcript that carries `packet` as a SLIP frame.
fn frame_line(direction: char, packet: &[u8]) -> String {
    let mut line = format!("{direction} c0");
    for &byte in packet {
        match byte {
            0xC0 => line.push_str(" db dc"),
            0xDB => line.push_str(" db dd"),
            _ => write!(line, " {byte:02x}").unwrap(),
        }
    }
    line.push_str(" c0\n");
    line
}

/// The `SPI_FLASH_MD5` command for the `size` bytes of the table, with its answer: the digest of
/// `flash`, the content of the chip.
fn md5_exchange(size: u32, flash: &[u8]) -> String {
    let mut answer = vec![0x01, 0x13, 0x24, 0, 0, 0, 0, 0];
    answer.extend_from_slice(hexadecimal(&Md5::digest(flash)).as_bytes());
    answer.extend_from_slice(&[0; 4]);
    md5_request(size) + &frame_line('<', &answer)
}

fn md5_request(size: u32) -> String {
    let mut request = vec![0x00, 0x13, 0x10, 0x00, 0, 0, 0, 0];
    request.extend_from_slice(&u32::try_from(OFFSET).unwrap().to_le_bytes());
    request.extend_from_slice(&size.to_le_bytes());
    request.extend_from_slice(&[0; 8]);
    frame_line('>', &request)
}

/// The parts of `flash-esp32s3-usb`: its connection, what it sends for the bootloader (the first
/// image) and the application (the third one), and the reset into the application.
struct Parts {
    connection: String,
    write_bootloader: String,
    check_bootloader: String,
    write_application: String,
    check_application: String,
    reset: String,
}

fn parts() -> Parts {
    let text = transcript("flash-esp32s3-usb");
    let lines: Vec<&str> = text.lines().collect();
    let starting = |prefix: &str| -> Vec<usize> {
        (0..lines.len())
            .filter(|&index| lines[index].starts_with(prefix))
            .collect()
    };
    let begins = starting("> c0 00 10 ");
    let digests = starting("> c0 00 13 ");
    let join = |from: usize, to: usize| -> String {
        lines[from..to]
            .iter()
            .map(|line| format!("{line}\n"))
            .collect()
    };
    Parts {
        connection: join(0, begins[0]),
        // FLASH_DEFL_BEGIN, its answer, FLASH_DEFL_DATA, its answer.
        write_bootloader: join(begins[0], begins[0] + 4),
        check_bootloader: join(digests[0], digests[0] + 2),
        write_application: join(begins[2], begins[2] + 4),
        check_application: join(digests[2], digests[2] + 2),
        reset: join(digests[2] + 2, lines.len()),
    }
}

/// The session of a flash that the comparison refuses: the connection, `exchange`, the reset.
fn refused(exchange: &str) -> String {
    let parts = parts();
    parts.connection + exchange + &parts.reset
}

fn assert_nothing_written(recorder: &Recorder) {
    assert_eq!(recorder.changing, 0);
}

#[test]
fn the_expected_table_is_compared_before_the_first_write() {
    let table = table();
    let size = u32::try_from(table.len()).unwrap();
    let parts = parts();
    let text = parts.connection
        + &md5_exchange(size, &table)
        + &parts.write_application
        + &parts.check_application
        + &parts.reset;
    let (result, recorder) = run(APPLICATION_ONLY, &text, &expected());
    let report = result.unwrap();
    assert!(report.verified);
    assert_eq!(report.images.len(), 1);
    assert_eq!(recorder.changing, 1);
}

/// The refusal of a chip whose region holds `flash` instead of the table.
fn assert_wrong_table(flash: &[u8]) {
    let table = table();
    let size = u32::try_from(table.len()).unwrap();
    let (result, recorder) = run(
        APPLICATION_ONLY,
        &refused(&md5_exchange(size, flash)),
        &expected(),
    );
    let error = result.unwrap_err();
    assert_eq!(error, Error::WrongPartitionTable { offset: OFFSET });
    assert_eq!(error.class(), ErrorClass::Device);
    let message = error.to_string();
    assert!(
        message.contains("nothing was erased or written"),
        "{message}"
    );
    assert!(message.contains("0x8000"), "{message}");
    assert_nothing_written(&recorder);
}

#[test]
fn one_different_byte_in_the_middle_is_refused() {
    let mut flash = table();
    let middle = flash.len() / 2;
    flash[middle] ^= 1;
    assert_wrong_table(&flash);
}

#[test]
fn one_different_byte_at_the_end_is_refused() {
    let mut flash = table();
    let last = flash.len() - 1;
    flash[last] ^= 1;
    assert_wrong_table(&flash);
}

#[test]
fn an_erased_region_is_refused() {
    assert_wrong_table(&vec![0xFF; table().len()]);
}

/// Expects `given` on a chip that holds `flash`. The comparison has `length` bytes: a command for
/// another length does not match the transcript.
fn assert_longer_table_on_the_chip(given: Vec<u8>, flash: &[u8], length: usize) {
    let size = u32::try_from(length).unwrap();
    let (result, recorder) = run(
        APPLICATION_ONLY,
        &refused(&md5_exchange(size, &flash[..length])),
        &expecting(OFFSET, given),
    );
    assert_eq!(
        result.unwrap_err(),
        Error::WrongPartitionTable { offset: OFFSET }
    );
    assert_nothing_written(&recorder);
}

/// The bare table with one more partition row after `rows`, then the end.
fn with_one_more_partition(mut rows: Vec<u8>) -> Vec<u8> {
    let first = rows[..32].to_vec();
    rows.extend_from_slice(&first);
    rows.resize(0x1000, 0xFF);
    rows
}

/// A table without MD5 entry ends with a row of `0xFF`, which the chip must hold too.
#[test]
fn a_chip_with_one_more_partition_than_a_table_without_md5_entry_is_refused() {
    let mut rows = bare_table();
    rows.truncate(rows.len() - 32);
    let mut given = rows.clone();
    given.resize(rows.len() + 32, 0xFF);
    let length = given.len();
    assert_longer_table_on_the_chip(given, &with_one_more_partition(rows), length);
}

/// The bootloader takes a partition row after the MD5 entry: so the comparison has one row of
/// `0xFF` more than the given bytes, which end with the MD5 entry.
#[test]
fn a_chip_with_a_partition_after_the_md5_entry_is_refused() {
    let given = bare_table();
    let length = given.len() + 32;
    let flash = with_one_more_partition(given.clone());
    assert_longer_table_on_the_chip(given, &flash, length);
}

fn assert_unreadable(result: Result<FlashReport, Error>, recorder: &Recorder, reason: &str) {
    let error = result.unwrap_err();
    assert!(
        matches!(error, Error::PartitionTableUnreadable { .. }),
        "{error:?}"
    );
    assert_eq!(error.class(), ErrorClass::Device);
    let message = error.to_string();
    assert!(message.contains(reason), "{message}");
    assert!(
        message.contains("nothing was erased or written"),
        "{message}"
    );
    assert_nothing_written(recorder);
}

#[test]
fn an_error_of_the_loader_is_not_an_equal_table() {
    let size = u32::try_from(table().len()).unwrap();
    // Status 1, error 0x06: the ROM loader failed to act on the command.
    let failure = md5_request(size) + "< c0 01 13 04 00 00 00 00 00 01 06 00 00 c0\n";
    let (result, recorder) = run(APPLICATION_ONLY, &refused(&failure), &expected());
    assert_unreadable(result, &recorder, "SPI_FLASH_MD5");
}

#[test]
fn an_answer_that_is_no_digest_is_not_an_equal_table() {
    let size = u32::try_from(table().len()).unwrap();
    let failure = md5_request(size) + "< c0 01 13 04 00 00 00 00 00 00 00 00 00 c0\n";
    let (result, recorder) = run(APPLICATION_ONLY, &refused(&failure), &expected());
    assert_unreadable(result, &recorder, "32 hexadecimal digits");
}

#[test]
fn secure_download_mode_sends_no_comparison() {
    let text = transcript("connect-secure-download") + &parts().reset;
    let (result, recorder) = run(APPLICATION_ONLY, &text, &expected());
    assert_unreadable(result, &recorder, "secure download mode");
}

#[test]
fn flash_encryption_sends_no_comparison() {
    // The flash encryption counter of GET_SECURITY_INFO, after the four bytes of flags, is odd.
    let plain = "< c0 01 14 18 00 00 00 00 00 00 00 00 00 00 ";
    let encrypted = "< c0 01 14 18 00 00 00 00 00 00 00 00 00 01 ";
    let text = refused("");
    assert_eq!(text.matches(plain).count(), 1);
    let (result, recorder) = run(
        APPLICATION_ONLY,
        &text.replace(plain, encrypted),
        &expected(),
    );
    assert_unreadable(result, &recorder, "flash encryption");
}

#[test]
fn a_table_after_the_end_of_the_flash_is_not_read() {
    let mut options = expected();
    options.expect_partition_table.as_mut().unwrap().offset = 0x80_0000;
    let (result, recorder) = run(APPLICATION_ONLY, &refused(""), &options);
    assert_unreadable(result, &recorder, "not in the flash");
}

/// The ESP32 has no `GET_SECURITY_INFO`: its eFuse register tells whether flash encryption is on.
#[test]
fn an_esp32_reads_its_flash_encryption_counter() {
    let table = table();
    let size = u32::try_from(table.len()).unwrap();
    let mut read_register = vec![0x00, 0x0A, 0x04, 0x00, 0, 0, 0, 0];
    read_register.extend_from_slice(&0x3FF5_A000_u32.to_le_bytes());
    let register = |value: u32| {
        let mut answer = vec![0x01, 0x0A, 0x04, 0x00];
        answer.extend_from_slice(&value.to_le_bytes());
        answer.extend_from_slice(&[0; 4]);
        frame_line('>', &read_register) + &frame_line('<', &answer)
    };
    let compare = |exchange: String| {
        let text = transcript("connect-esp32-classic") + &exchange;
        let (port, mut provider) = replay(Transcript::parse(&text).unwrap());
        let result = {
            let mut backend = EspressifBackend::new(
                port,
                &mut provider,
                Some(ResetSequence::EspressifClassic),
                EspressifOptions::default(),
            )
            .unwrap();
            block_on(async {
                backend.identify(&mut ()).await?;
                backend.check_partition_table(OFFSET, &table, &mut ()).await
            })
        };
        provider.finish().unwrap();
        result
    };
    // One bit of the counter is set: encrypted, and no comparison.
    let error = compare(register(1 << 20)).unwrap_err();
    assert!(error.to_string().contains("flash encryption"), "{error}");
    // Two bits are set: not encrypted.
    compare(register(3 << 20) + &md5_exchange(size, &table)).unwrap();
}

/// A flash that the library refuses before it connects: the transcript is empty.
fn refused_before_connecting(manifest: &str, options: &FlashOptions) -> Error {
    let (result, recorder) = run(manifest, NOT_CONNECTED, options);
    assert_nothing_written(&recorder);
    let error = result.unwrap_err();
    assert_eq!(error.class(), ErrorClass::Input, "{error:?}");
    error
}

fn assert_table_written(error: &Error, what: &str) {
    match error {
        Error::InvalidExpectedPartitionTable { reason } => assert_eq!(
            reason,
            &format!("\"{what}\" writes or erases its sector: leave one of the two out")
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_image_or_an_erase_entry_in_the_table_sector_is_refused() {
    // The image starts in the sector before the table and ends in the sector of the table.
    let image = APPLICATION_ONLY.replace("offset = 0x20000", "offset = 0x7000");
    let error = refused_before_connecting(&image, &expected());
    assert_table_written(&error, "image at 0x7000");
    let entry = format!("{APPLICATION_ONLY}\n[[board.erase]]\noffset = 0x8000\nsize = 0x1000\n");
    let error = refused_before_connecting(&entry, &expected());
    assert_table_written(&error, "region at 0x8000");
}

#[test]
fn the_sectors_next_to_the_table_may_be_written() {
    let text = format!("{APPLICATION_ONLY}\n[[board.erase]]\noffset = 0x9000\nsize = 0x1000\n");
    let options = expected();
    // The comparison refuses this flash, so that the test needs no erase answer.
    let size = u32::try_from(table().len()).unwrap();
    let (result, _) = run(
        &text,
        &refused(&md5_exchange(size, b"something else")),
        &options,
    );
    assert!(matches!(result, Err(Error::WrongPartitionTable { .. })));
}

#[test]
fn erasing_the_whole_flash_writes_the_table() {
    let options = FlashOptions {
        erase_all: true,
        ..expected()
    };
    let error = refused_before_connecting(APPLICATION_ONLY, &options);
    assert_table_written(&error, "erase all");
}

#[test]
fn an_expected_table_that_is_none_is_refused() {
    let resized = |length: usize| {
        let mut bytes = table();
        bytes.resize(length, 0xFF);
        bytes
    };
    let part = |length: usize| table()[..length].to_vec();
    let rows = bare_table().len() - 32;
    let after_the_md5_entry = |bytes: &[u8]| [bare_table().as_slice(), bytes].concat();
    for (what, offset, bytes) in [
        ("no byte", OFFSET, Vec::new()),
        ("four bytes", OFFSET, vec![0xAA, 0x50, 0x01, 0x02]),
        ("cut after the first row", OFFSET, part(32)),
        ("cut before the MD5 entry", OFFSET, part(rows)),
        ("cut inside a row", OFFSET, part(48)),
        ("cut inside the MD5 entry", OFFSET, part(rows + 16)),
        (
            "a partition after the MD5 entry and no end row",
            OFFSET,
            after_the_md5_entry(&part(32)),
        ),
        (
            "a row of zeros after the MD5 entry",
            OFFSET,
            after_the_md5_entry(&[0; 32]),
        ),
        (
            "cut inside a row after the MD5 entry",
            OFFSET,
            after_the_md5_entry(&part(4)),
        ),
        ("a blank table", OFFSET, vec![0xFF; 0xC00]),
        ("no table", OFFSET, vec![0xAA; 0xC00]),
        ("no multiple of four", OFFSET, resized(0xC02)),
        ("more than a sector", OFFSET, resized(0x1004)),
        ("an offset inside a sector", 0x8100, table()),
    ] {
        let error = refused_before_connecting(APPLICATION_ONLY, &expecting(offset, bytes));
        assert!(
            matches!(error, Error::InvalidExpectedPartitionTable { .. }),
            "{what}: {error:?}"
        );
    }
}

#[test]
fn a_protocol_without_partition_tables_refuses_the_option() {
    let manifest = APPLICATION_ONLY
        .replace("protocol = \"espressif\"", "protocol = \"samba\"")
        .replace("chip = \"esp32-s3\"", "chip = \"nrf52840\"")
        .replace("reset = \"espressif-usb-serial-jtag\"", "");
    let error = refused_before_connecting(&manifest, &expected());
    assert_eq!(
        error,
        Error::InvalidExpectedPartitionTable {
            reason: "only an Espressif chip has a partition table".into(),
        }
    );
}

/// The board of `esp32-s3-usb`: its layout has a `partition-table` partition.
fn layout_board() -> String {
    String::from_utf8(fixture("boards/esp32-s3-usb.toml")).unwrap()
}

/// The same board with the `detect` layout, whose table follows the size of the flash.
fn detect_board() -> String {
    layout_board().replace("esp32-s3-8mb.toml", "esp32-s3-detect.toml")
}

fn expecting(offset: u64, bytes: Vec<u8>) -> FlashOptions {
    FlashOptions {
        expect_partition_table: Some(ExpectedPartitionTable { offset, bytes }),
        ..FlashOptions::default()
    }
}

/// Flashes `manifest` to a chip that holds `given`, the expected table, then `0xFF` bytes: the
/// bootloader and the application are written and checked, and no command writes or erases the
/// table.
fn assert_table_left_as_it_is(manifest: &str, given: Vec<u8>) -> FlashReport {
    let length = given.len().max(bare_table().len() + 32);
    let mut chip = given.clone();
    chip.resize(length, 0xFF);
    let parts = parts();
    let text = parts.connection
        + &md5_exchange(u32::try_from(length).unwrap(), &chip)
        + &parts.write_bootloader
        + &parts.write_application
        + &parts.check_bootloader
        + &parts.check_application
        + &parts.reset;
    let (result, recorder) = run(manifest, &text, &expecting(OFFSET, given));
    let report = result.unwrap();
    assert!(report.verified);
    let written: Vec<&str> = report
        .images
        .iter()
        .map(|image| image.label.as_str())
        .collect();
    assert_eq!(written, ["bootloader", "application"]);
    assert_eq!(recorder.changing, 1);
    assert!(!recorder.offsets.contains(&OFFSET));
    report
}

#[test]
fn the_generated_table_of_a_layout_is_not_written_when_the_chip_holds_it() {
    assert_table_left_as_it_is(&layout_board(), table());
}

#[test]
fn a_table_that_differs_only_in_its_padding_is_the_same() {
    // Without any padding: the entries and the row of the MD5 entry.
    assert_table_left_as_it_is(&layout_board(), bare_table());
    // Padded to the whole sector.
    let mut sector = table();
    sector.resize(0x1000, 0xFF);
    assert_table_left_as_it_is(&layout_board(), sector);
}

fn assert_other_table(error: Error) {
    assert_eq!(
        error,
        Error::InvalidExpectedPartitionTable {
            reason: "the partition table that the layout generates is not the expected one".into(),
        }
    );
}

#[test]
fn a_layout_with_another_table_is_refused_before_connecting() {
    // The size of the first partition differs, or the table is expected elsewhere.
    let mut other = table();
    other[8] ^= 1;
    for options in [expecting(OFFSET, other), expecting(0x9000, table())] {
        assert_other_table(refused_before_connecting(&layout_board(), &options));
    }
}

#[test]
fn a_layout_board_refuses_to_erase_the_table() {
    let erase_all = FlashOptions {
        erase_all: true,
        ..expected()
    };
    let error = refused_before_connecting(&layout_board(), &erase_all);
    assert_table_written(&error, "erase all");
    let entry = format!(
        "{}\n[[board.erase]]\npartition = \"partition-table\"\n",
        layout_board()
    );
    let error = refused_before_connecting(&entry, &expected());
    assert_table_written(&error, "partition-table");
}

#[test]
fn a_detect_layout_is_compared_once_the_flash_size_is_known() {
    let layout = String::from_utf8(fixture("layouts/esp32-s3-detect.toml")).unwrap();
    let layout = Layout::from_toml(&layout).unwrap();
    let of_the_chip = espressif::write(&layout.resolve_for(Some(0x80_0000)).unwrap()).unwrap();
    let of_the_minimum = espressif::write(&layout.resolve().unwrap()).unwrap();
    assert_ne!(of_the_chip, of_the_minimum);

    // The chip has 8 MiB: the table for that size is the one of the chip.
    let report = assert_table_left_as_it_is(&detect_board(), of_the_chip);
    assert!(!report.warnings.is_empty());

    // The table of the smallest flash is another one: refused after the connection.
    let (result, recorder) = run(
        &detect_board(),
        &refused(""),
        &expecting(OFFSET, of_the_minimum),
    );
    assert_other_table(result.unwrap_err());
    assert_nothing_written(&recorder);
}

/// With several boards, the table of the layout is only known to be wrong once the chip is known.
#[test]
fn another_table_than_the_one_of_the_board_that_answers_is_refused_after_the_connection() {
    let second = layout_board()
        .replace("esp32-s3-devkitc", "second")
        .replace("chip = \"esp32-s3\"", "chip = \"esp32-c3\"");
    let mut other = table();
    other[8] ^= 1;
    let (result, recorder) = run(
        &(layout_board() + &second),
        &refused(""),
        &expecting(OFFSET, other),
    );
    assert_other_table(result.unwrap_err());
    assert_nothing_written(&recorder);
}
